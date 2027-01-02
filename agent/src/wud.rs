//! What's Up Docker (WUD) knows which containers have an update, and can install it.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use base64::Engine;
use hyper::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http;
use crate::secrets::write_private;

const TIMEOUT: Duration = Duration::from_secs(2);

/// Kept in a file that only root can read, so the agent can't.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Login {
    /// On this PC only: the login isn't encrypted on its way.
    pub address: SocketAddr,
    pub user: String,
    pub password: String,
}

impl Login {
    /// `None` if there is no such file: WUD isn't used.
    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(path)?;
        let login: Self = toml::from_str(&text).with_context(|| format!("mistake in {}", path.display()))?;
        if !login.address.ip().is_loopback() {
            bail!("WUD has to be on this PC, so its address starts with 127.0.0.1");
        }
        Ok(Some(login))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        write_private(path, &toml::to_string(self)?)
    }
}

/// What WUD knows about one container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    id: String,
    pub has_update: bool,
    /// Whether WUD installs its updates by itself.
    pub updates_itself: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WudContainer {
    id: String,
    name: String,
    #[serde(default)]
    update_available: bool,
    trigger_exclude: Option<String>,
}

/// The part of WUD that installs an update.
#[derive(Debug, Deserialize)]
pub struct Updater {
    /// "docker.update", which is also how a label names it.
    pub id: String,
    #[serde(rename = "type")]
    kind: String,
    name: String,
    #[serde(default)]
    configuration: Value,
}

#[derive(Clone)]
pub struct Wud {
    address: SocketAddr,
    login: String,
}

impl Wud {
    pub fn new(login: &Login) -> Self {
        let pair = format!("{}:{}", login.user, login.password);
        let pair = base64::engine::general_purpose::STANDARD.encode(pair);
        Self {
            address: login.address,
            login: format!("Basic {pair}"),
        }
    }

    /// What WUD knows, by the name of the container. Doesn't look for updates.
    pub async fn known(&self) -> Result<HashMap<String, Known>> {
        let updater = self.updater().await?;
        let containers: Vec<WudContainer> = self.get("/api/containers").await?;
        Ok(containers
            .into_iter()
            .map(|container| {
                let known = Known {
                    id: container.id,
                    has_update: container.update_available,
                    updates_itself: updater.is_automatic_for(container.trigger_exclude.as_deref()),
                };
                (container.name, known)
            })
            .collect())
    }

    pub async fn updater(&self) -> Result<Updater> {
        let triggers: Vec<Updater> = self.get("/api/triggers").await?;
        triggers
            .into_iter()
            .find(|trigger| matches!(trigger.kind.as_str(), "docker" | "dockercompose"))
            .context("WUD has no docker trigger, so it can't install updates")
    }

    /// Look for an update, without installing it.
    pub async fn check(&self, container: &Known) -> Result<()> {
        // WUD would install what it finds, and that isn't what was asked.
        if container.updates_itself {
            return Ok(());
        }
        self.post(&format!("/api/containers/{}/watch", container.id))
            .await
    }

    /// Install the update. Returns when the new container runs.
    pub async fn update(&self, name: &str) -> Result<()> {
        let known = self.known().await?;
        let container = known.get(name).context("WUD doesn't know it")?;
        if !container.has_update {
            bail!("there is no update");
        }
        let Updater { kind, name, .. } = self.updater().await?;
        self.post(&format!(
            "/api/containers/{}/triggers/{kind}/{name}",
            container.id
        ))
        .await
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let request = http::send_to_port(self.address, Method::GET, path, &self.login);
        let (code, body) = tokio::time::timeout(TIMEOUT, request)
            .await
            .context("WUD doesn't answer")??;
        accept(code)?;
        serde_json::from_slice(&body).context("WUD's answer can't be read")
    }

    async fn post(&self, path: &str) -> Result<()> {
        let (code, _) = http::send_to_port(self.address, Method::POST, path, &self.login).await?;
        accept(code)
    }
}

fn accept(code: StatusCode) -> Result<()> {
    match code {
        StatusCode::OK => Ok(()),
        StatusCode::UNAUTHORIZED => bail!("WUD refused the user name or password"),
        code => bail!("WUD answered {code}"),
    }
}

impl Updater {
    /// With the container's label `wud.trigger.exclude`, if it has one.
    fn is_automatic_for(&self, excluded: Option<&str>) -> bool {
        let is_off = match &self.configuration["auto"] {
            Value::Bool(auto) => !auto,
            Value::String(auto) => matches!(auto.to_lowercase().as_str(), "false" | "none"),
            _ => false,
        };
        // A label can name more than one, each with a limit: "docker.update:major, smtp.mail".
        // With a limit, some updates are still automatic.
        let is_excluded = excluded.is_some_and(|label| {
            label
                .split(',')
                .any(|one| one.trim().eq_ignore_ascii_case(&self.id))
        });
        !is_off && !is_excluded
    }
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use axum::extract::{Path as UrlPath, State};
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use serde_json::json;

    use super::*;
    use crate::docker::tests::Calls;

    async fn act(State(seen): State<Calls>, UrlPath((id, what)): UrlPath<(String, String)>) -> Json<Value> {
        tokio::time::sleep(Duration::from_millis(200)).await;
        seen.lock().unwrap().push(format!("{what} {id}"));
        Json(json!({}))
    }

    async fn containers(headers: HeaderMap) -> (StatusCode, Json<Value>) {
        // "user:secret"
        if headers
            .get("authorization")
            .is_none_or(|h| h != "Basic dXNlcjpzZWNyZXQ=")
        {
            return (StatusCode::UNAUTHORIZED, Json(Value::Null));
        }
        let list = json!([
            { "id": "1a", "name": "jellyfin", "updateAvailable": true, "triggerExclude": "docker.update" },
            { "id": "2b", "name": "adguardhome", "updateAvailable": false },
            { "id": "3c", "name": "radarr", "updateAvailable": false, "triggerExclude": "smtp.mail, docker.update" },
        ]);
        (StatusCode::OK, Json(list))
    }

    /// Stands in for WUD, and remembers what it was asked to do.
    pub async fn fake_wud() -> (Login, Calls) {
        let calls: Calls = Arc::new(Mutex::default());
        let triggers = json!([
            { "id": "smtp.mail", "type": "smtp", "name": "mail", "configuration": {} },
            { "id": "docker.update", "type": "docker", "name": "update", "configuration": { "auto": true } },
        ]);
        let app = Router::new()
            .route("/api/containers", get(containers))
            .route("/api/triggers", get(async move || Json(triggers)))
            .route("/api/containers/{id}/{what}", post(act))
            .route("/api/containers/{id}/triggers/docker/{what}", post(act))
            .with_state(calls.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let login = Login {
            address: listener.local_addr().unwrap(),
            user: "user".to_owned(),
            password: "secret".to_owned(),
        };
        tokio::spawn(async move { axum::serve(listener, app).await });
        (login, calls)
    }

    #[tokio::test]
    async fn knows_what_has_an_update_and_what_waits() {
        let (login, _) = fake_wud().await;
        let known = Wud::new(&login).known().await.unwrap();
        assert!(known["jellyfin"].has_update && !known["jellyfin"].updates_itself);
        assert!(!known["adguardhome"].has_update && known["adguardhome"].updates_itself);
        assert!(!known["radarr"].updates_itself);
    }

    #[tokio::test]
    async fn checking_never_installs() {
        let (login, calls) = fake_wud().await;
        let wud = Wud::new(&login);
        for container in wud.known().await.unwrap().values() {
            wud.check(container).await.unwrap();
        }
        let mut calls = calls.lock().unwrap().clone();
        calls.sort();
        // Not adguardhome: WUD would install its update right away
        assert_eq!(calls, ["watch 1a", "watch 3c"]);
    }

    #[tokio::test]
    async fn updates_only_when_there_is_something_new() {
        let (login, calls) = fake_wud().await;
        let wud = Wud::new(&login);
        wud.update("jellyfin").await.unwrap();
        assert!(wud.update("radarr").await.is_err());
        assert!(wud.update("unknown").await.is_err());
        assert_eq!(*calls.lock().unwrap(), ["update 1a"]);
    }

    #[tokio::test]
    async fn says_when_the_login_is_wrong() {
        let (mut login, _) = fake_wud().await;
        login.password = "wrong".to_owned();
        let error = Wud::new(&login).known().await.unwrap_err();
        assert!(error.to_string().contains("refused"), "{error}");
    }

    #[test]
    fn a_limited_exclusion_is_still_automatic() {
        let updater = |auto: Value| Updater {
            id: "docker.update".to_owned(),
            kind: "docker".to_owned(),
            name: "update".to_owned(),
            configuration: json!({ "auto": auto }),
        };
        assert!(updater(json!(true)).is_automatic_for(Some("docker.update:major")));
        assert!(!updater(json!(true)).is_automatic_for(Some("Docker.Update")));
        assert!(!updater(json!(false)).is_automatic_for(None));
    }

    #[test]
    fn only_root_can_read_the_login() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!("briareos-wud-{}.toml", std::process::id()));
        assert!(Login::load(&path).unwrap().is_none());
        let mut login = Login {
            address: ([127, 0, 0, 1], 3000).into(),
            user: "me".to_owned(),
            password: "with \"quotes\" and \\".to_owned(),
        };
        login.save(&path).unwrap();
        assert_eq!(
            Login::load(&path).unwrap().unwrap().password,
            "with \"quotes\" and \\"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        // Somewhere else on the network, everyone on the way could read the password
        login.address = ([192, 168, 1, 2], 3000).into();
        login.save(&path).unwrap();
        assert!(Login::load(&path).is_err());
    }
}
