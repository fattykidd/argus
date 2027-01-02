//! The containers helper, and how the agent asks it for things.
//!
//! Whoever can talk to Docker can take over the whole PC. So the agent, which talks to the
//! network, can't. This helper can, but it isn't on the network: it only listens on a file that
//! the agent's user may open, and it does nothing but start, stop, restart or update the
//! containers in the settings. Only it can read the login of WUD, which does the updating.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper::Method;
use hyper::body::Bytes;
use serde::Serialize;
use tokio::net::UnixListener;
use tracing::{info, warn};

use crate::docker::{ContainerAction, Docker, Found};
use crate::http;
use crate::wud::{Known, Wud};

pub const SOCKET: &str = "/run/briareos/containers.sock";
/// WUD looks for updates a few times a week, so there is no need to ask it every second.
const ASK_WUD_AFTER: Duration = Duration::from_secs(60);

/// The containers that may be controlled, and how.
pub type Allowed = BTreeMap<String, Vec<ContainerAction>>;

/// What the Remote gets to know about a container.
#[derive(Debug, Serialize)]
struct Container {
    name: String,
    /// Docker's own word, or "missing" if there is no such container now.
    state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    up_for: Option<String>,
    unhealthy: bool,
    /// What is being done to it right now.
    #[serde(skip_serializing_if = "Option::is_none")]
    busy: Option<ContainerAction>,
    actions: Vec<ContainerAction>,
    /// Whether there is an update. Left out if it may not be updated, or if WUD doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    has_update: Option<bool>,
    /// Whether an update is being looked for.
    is_checking: bool,
}

struct Helper {
    allowed: Allowed,
    docker: Docker,
    wud: Option<Wud>,
    busy: Mutex<HashMap<String, ContainerAction>>,
    updates: Mutex<Updates>,
}

/// What WUD said last, and when that was.
#[derive(Default)]
struct Updates {
    known: HashMap<String, Known>,
    asked: Option<Instant>,
    is_checking: bool,
}

/// Run the helper. systemd makes the folder of the socket, open to the agent only.
pub async fn serve(socket: &Path, allowed: Allowed, docker: Docker, wud: Option<Wud>) -> Result<()> {
    if socket.exists() {
        std::fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    let helper = Arc::new(Helper {
        allowed,
        docker,
        wud,
        busy: Mutex::default(),
        updates: Mutex::default(),
    });
    let app = Router::new()
        .route("/containers", get(list))
        .route("/containers/{name}/{action}", post(act))
        .route("/check", post(check))
        .with_state(helper);
    info!("ready");
    axum::serve(listener, app).await?;
    Ok(())
}

/// Ask the helper for the containers. Passed on as it is.
pub async fn ask_list(socket: &Path) -> Result<Bytes> {
    match http::send_to_file(socket, Method::GET, "/containers").await? {
        (StatusCode::OK, body) => Ok(body),
        (code, _) => bail!("the containers helper answered {code}"),
    }
}

/// Ask the helper to look for updates. It answers before that is done.
pub async fn ask_to_check(socket: &Path) -> Result<()> {
    match http::send_to_file(socket, Method::POST, "/check").await?.0 {
        StatusCode::ACCEPTED => Ok(()),
        code => bail!("the containers helper answered {code}"),
    }
}

pub fn may_update(allowed: &Allowed) -> bool {
    allowed
        .values()
        .any(|actions| actions.contains(&ContainerAction::Update))
}

/// Ask the helper to start, stop, restart or update a container. It answers before that is done.
pub async fn ask_for(socket: &Path, name: &str, action: ContainerAction) -> Result<()> {
    let path = format!("/containers/{name}/{}", action.name());
    match http::send_to_file(socket, Method::POST, &path).await?.0 {
        StatusCode::ACCEPTED => Ok(()),
        StatusCode::CONFLICT => bail!("{name} is still busy"),
        code => bail!("the containers helper answered {code}"),
    }
}

impl Helper {
    fn busy(&self) -> MutexGuard<'_, HashMap<String, ContainerAction>> {
        self.busy.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn updates(&self) -> MutexGuard<'_, Updates> {
        self.updates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Bring what WUD knows up to date, unless that was done a moment ago.
    async fn ask_wud(&self) {
        let Some(wud) = self.wud.as_ref().filter(|_| may_update(&self.allowed)) else {
            return;
        };
        let asked = self.updates().asked;
        if asked.is_some_and(|asked| asked.elapsed() < ASK_WUD_AFTER) {
            return;
        }
        let known = wud.known().await.unwrap_or_else(|error| {
            warn!("can't ask WUD about updates: {error:#}");
            HashMap::new()
        });
        let mut updates = self.updates();
        updates.known = known;
        updates.asked = Some(Instant::now());
    }

    async fn carry_out(&self, name: &str, action: ContainerAction) -> Result<()> {
        if action != ContainerAction::Update {
            return self.docker.carry_out(name, action).await;
        }
        let result = self.wud.as_ref().context("WUD isn't set up")?.update(name).await;
        self.updates().asked = None;
        result
    }

    /// Look for updates of the containers that may be updated.
    async fn look_for_updates(&self, wud: &Wud) -> Result<()> {
        for (name, known) in wud.known().await? {
            let may_update = self
                .allowed
                .get(&name)
                .is_some_and(|actions| actions.contains(&ContainerAction::Update));
            if may_update && let Err(error) = wud.check(&known).await {
                warn!("can't check {name}: {error:#}");
            }
        }
        Ok(())
    }
}

/// Only the allowed ones: what else runs here is nobody's business.
async fn list(State(helper): State<Arc<Helper>>) -> Result<Json<Vec<Container>>, StatusCode> {
    let (found, ()) = tokio::join!(helper.docker.containers(), helper.ask_wud());
    let found = found.map_err(|error| {
        warn!("can't list the containers: {error:#}");
        StatusCode::BAD_GATEWAY
    })?;
    let mut found: HashMap<String, Found> = found.into_iter().map(|c| (c.name.clone(), c)).collect();
    let (busy, updates) = (helper.busy(), helper.updates());
    let containers = helper.allowed.iter().map(|(name, actions)| {
        let now = found.remove(name);
        let may_update = actions.contains(&ContainerAction::Update);
        Container {
            name: name.clone(),
            up_for: now.as_ref().and_then(|c| c.up_for.clone()),
            unhealthy: now.as_ref().is_some_and(|c| c.unhealthy),
            state: now.map_or_else(|| "missing".to_owned(), |c| c.state),
            busy: busy.get(name).copied(),
            actions: actions.clone(),
            has_update: updates
                .known
                .get(name)
                .filter(|_| may_update)
                .map(|known| known.has_update),
            is_checking: may_update && updates.is_checking,
        }
    });
    Ok(Json(containers.collect()))
}

async fn act(
    State(helper): State<Arc<Helper>>,
    UrlPath((name, action)): UrlPath<(String, ContainerAction)>,
) -> StatusCode {
    // The agent checks this too. The helper doesn't take its word for it.
    if !helper.allowed.get(&name).is_some_and(|a| a.contains(&action)) {
        warn!("refused to {} {name}: not in the settings", action.name());
        return StatusCode::FORBIDDEN;
    }
    {
        let mut busy = helper.busy();
        if busy.contains_key(&name) {
            return StatusCode::CONFLICT;
        }
        busy.insert(name.clone(), action);
    }
    tokio::spawn(async move {
        match helper.carry_out(&name, action).await {
            Ok(()) => info!("{} {name}: done", action.name()),
            Err(error) => warn!("{} {name} failed: {error:#}", action.name()),
        }
        helper.busy().remove(&name);
    });
    StatusCode::ACCEPTED
}

/// Once at a time. A second press while it's looking changes nothing.
async fn check(State(helper): State<Arc<Helper>>) -> StatusCode {
    let Some(wud) = helper.wud.clone().filter(|_| may_update(&helper.allowed)) else {
        return StatusCode::FORBIDDEN;
    };
    if std::mem::replace(&mut helper.updates().is_checking, true) {
        return StatusCode::ACCEPTED;
    }
    tokio::spawn(async move {
        match helper.look_for_updates(&wud).await {
            Ok(()) => info!("looked for updates"),
            Err(error) => warn!("can't look for updates: {error:#}"),
        }
        // Get the outcome first, so there's no moment with the old one.
        helper.updates().asked = None;
        helper.ask_wud().await;
        helper.updates().is_checking = false;
    });
    StatusCode::ACCEPTED
}

#[cfg(test)]
pub mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::*;
    use crate::docker::tests::{Calls, fake_docker};

    pub fn allowed() -> Allowed {
        Allowed::from([
            ("adguardhome".to_owned(), vec![ContainerAction::Restart]),
            (
                "jellyfin".to_owned(),
                [&ContainerAction::BASIC[..], &[ContainerAction::Update]].concat(),
            ),
            ("gone".to_owned(), ContainerAction::BASIC.to_vec()),
        ])
    }

    /// A helper in front of a pretend Docker.
    pub async fn start(name: &str) -> (PathBuf, Calls) {
        start_with(name, None).await
    }

    async fn start_with(name: &str, wud: Option<Wud>) -> (PathBuf, Calls) {
        let (docker, calls) = fake_docker(name);
        let socket = std::env::temp_dir().join(format!("briareos-helper-{name}-{}.sock", std::process::id()));
        let at = socket.clone();
        tokio::spawn(async move { serve(&at, allowed(), docker, wud).await });
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (socket, calls)
    }

    async fn listed(socket: &Path) -> Value {
        serde_json::from_slice(&ask_list(socket).await.unwrap()).unwrap()
    }

    #[tokio::test]
    async fn lists_only_what_is_allowed() {
        let (socket, _) = start("helper-list").await;
        assert_eq!(
            listed(&socket).await,
            json!([
                { "name": "adguardhome", "state": "running", "up_for": "about an hour",
                  "unhealthy": true, "actions": ["restart"], "is_checking": false },
                { "name": "gone", "state": "missing", "unhealthy": false,
                  "actions": ["start", "stop", "restart"], "is_checking": false },
                { "name": "jellyfin", "state": "running", "up_for": "3 days",
                  "unhealthy": false, "actions": ["start", "stop", "restart", "update"], "is_checking": false },
            ])
        );
    }

    #[tokio::test]
    async fn refuses_what_is_not_allowed() {
        let (socket, calls) = start("helper-refuse").await;
        // Only restart is allowed for this one
        assert!(
            ask_for(&socket, "adguardhome", ContainerAction::Stop)
                .await
                .is_err()
        );
        // It exists, but isn't in the settings
        assert!(ask_for(&socket, "radarr", ContainerAction::Start).await.is_err());
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn says_what_it_is_doing_until_it_is_done() {
        let (socket, calls) = start("helper-busy").await;
        ask_for(&socket, "jellyfin", ContainerAction::Restart)
            .await
            .unwrap();
        assert_eq!(listed(&socket).await[2]["busy"], "restart");
        // One thing at a time
        assert!(ask_for(&socket, "jellyfin", ContainerAction::Stop).await.is_err());
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(listed(&socket).await[2].get("busy"), None);
        assert_eq!(*calls.lock().unwrap(), ["restart jellyfin"]);
    }

    #[tokio::test]
    async fn checks_and_updates_through_wud() {
        let (login, wud_calls) = crate::wud::tests::fake_wud().await;
        let (socket, docker_calls) = start_with("helper-wud", Some(Wud::new(&login))).await;
        let list = listed(&socket).await;
        assert_eq!(list[2]["has_update"], true);
        // Not for the one that may not be updated
        assert_eq!(list[0].get("has_update"), None);

        ask_to_check(&socket).await.unwrap();
        assert_eq!(listed(&socket).await[2]["is_checking"], true);
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(listed(&socket).await[2]["is_checking"], false);

        ask_for(&socket, "jellyfin", ContainerAction::Update)
            .await
            .unwrap();
        assert_eq!(listed(&socket).await[2]["busy"], "update");
        assert!(
            ask_for(&socket, "adguardhome", ContainerAction::Update)
                .await
                .is_err()
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(*wud_calls.lock().unwrap(), ["watch 1a", "update 1a"]);
        assert!(docker_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn nothing_to_check_without_wud() {
        let (socket, _) = start("helper-no-wud").await;
        assert!(ask_to_check(&socket).await.is_err());
    }
}
