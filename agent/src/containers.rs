//! The containers helper, and how the agent asks it for things.
//!
//! Whoever can talk to Docker can take over the whole PC. So the agent, which talks to the
//! network, can't. This helper can, but it isn't on the network: it only listens on a file that
//! the agent's user may open, and it does nothing but start, stop or restart the containers in
//! the settings.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Result, bail};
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
use crate::unix_http;

pub const SOCKET: &str = "/run/argus/containers.sock";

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
}

struct Helper {
    allowed: Allowed,
    docker: Docker,
    busy: Mutex<HashMap<String, ContainerAction>>,
}

/// Run the helper. systemd makes the folder of the socket, open to the agent only.
pub async fn serve(socket: &Path, allowed: Allowed, docker: Docker) -> Result<()> {
    if socket.exists() {
        std::fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    let helper = Arc::new(Helper {
        allowed,
        docker,
        busy: Mutex::default(),
    });
    let app = Router::new()
        .route("/containers", get(list))
        .route("/containers/{name}/{action}", post(act))
        .with_state(helper);
    info!("ready");
    axum::serve(listener, app).await?;
    Ok(())
}

/// Ask the helper for the containers. Passed on as it is.
pub async fn ask_list(socket: &Path) -> Result<Bytes> {
    match unix_http::send(socket, Method::GET, "/containers").await? {
        (StatusCode::OK, body) => Ok(body),
        (code, _) => bail!("the containers helper answered {code}"),
    }
}

/// Ask the helper to start, stop or restart a container. It answers before that is done.
pub async fn ask_for(socket: &Path, name: &str, action: ContainerAction) -> Result<()> {
    let path = format!("/containers/{name}/{}", action.name());
    match unix_http::send(socket, Method::POST, &path).await?.0 {
        StatusCode::ACCEPTED => Ok(()),
        StatusCode::CONFLICT => bail!("{name} is still busy"),
        code => bail!("the containers helper answered {code}"),
    }
}

impl Helper {
    fn busy(&self) -> MutexGuard<'_, HashMap<String, ContainerAction>> {
        self.busy.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Only the allowed ones: what else runs here is nobody's business.
async fn list(State(helper): State<Arc<Helper>>) -> Result<Json<Vec<Container>>, StatusCode> {
    let found = helper.docker.containers().await.map_err(|error| {
        warn!("can't list the containers: {error:#}");
        StatusCode::BAD_GATEWAY
    })?;
    let mut found: HashMap<String, Found> = found.into_iter().map(|c| (c.name.clone(), c)).collect();
    let busy = helper.busy();
    let containers = helper.allowed.iter().map(|(name, actions)| {
        let now = found.remove(name);
        Container {
            name: name.clone(),
            up_for: now.as_ref().and_then(|c| c.up_for.clone()),
            unhealthy: now.as_ref().is_some_and(|c| c.unhealthy),
            state: now.map_or_else(|| "missing".to_owned(), |c| c.state),
            busy: busy.get(name).copied(),
            actions: actions.clone(),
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
        match helper.docker.carry_out(&name, action).await {
            Ok(()) => info!("{} {name}: done", action.name()),
            Err(error) => warn!("{} {name} failed: {error:#}", action.name()),
        }
        helper.busy().remove(&name);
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
            ("jellyfin".to_owned(), ContainerAction::ALL.to_vec()),
            ("gone".to_owned(), ContainerAction::ALL.to_vec()),
        ])
    }

    /// A helper in front of a pretend Docker.
    pub async fn start(name: &str) -> (PathBuf, Calls) {
        let (docker, calls) = fake_docker(name);
        let socket = std::env::temp_dir().join(format!("argus-helper-{name}-{}.sock", std::process::id()));
        let at = socket.clone();
        tokio::spawn(async move { serve(&at, allowed(), docker).await });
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
                  "unhealthy": true, "actions": ["restart"] },
                { "name": "gone", "state": "missing", "unhealthy": false,
                  "actions": ["start", "stop", "restart"] },
                { "name": "jellyfin", "state": "running", "up_for": "3 days",
                  "unhealthy": false, "actions": ["start", "stop", "restart"] },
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
}
