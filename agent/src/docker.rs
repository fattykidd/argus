//! The little we ask of Docker: which containers there are, and start, stop or restart one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use hyper::{Method, StatusCode};
use serde::{Deserialize, Serialize};

use crate::http;

const SOCKET: &str = "/var/run/docker.sock";
/// The port WUD listens on inside its container
const WUD_PORT: u16 = 3000;
const LIST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    /// Install the update that WUD found.
    Update,
}

impl ContainerAction {
    /// What Docker does by itself. An update takes WUD.
    pub const BASIC: [Self; 3] = [Self::Start, Self::Stop, Self::Restart];

    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Update => "update",
        }
    }

    pub fn needs_second_press(self) -> bool {
        self != Self::Start
    }
}

/// Of everything Docker says about a container, only this is read. Settings, which may hold
/// passwords, are left alone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    /// Docker's own word: running, exited, paused, restarting, created or dead.
    pub state: String,
    /// "3 days", while it runs.
    pub up_for: Option<String>,
    pub unhealthy: bool,
    /// The port of this PC that leads to WUD, if this is WUD.
    pub wud_port: Option<u16>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Listed {
    names: Vec<String>,
    state: String,
    status: String,
    image: String,
    #[serde(default)]
    ports: Vec<Port>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Port {
    private_port: u16,
    public_port: Option<u16>,
}

#[derive(Clone, Debug)]
pub struct Docker {
    socket: PathBuf,
}

impl Default for Docker {
    fn default() -> Self {
        Self::at(Path::new(SOCKET))
    }
}

impl Docker {
    pub fn at(socket: &Path) -> Self {
        Self {
            socket: socket.to_owned(),
        }
    }

    pub fn is_installed(&self) -> bool {
        self.socket.exists()
    }

    /// Every container, running or not, by name.
    pub async fn containers(&self) -> Result<Vec<Found>> {
        let request = http::send_to_file(&self.socket, Method::GET, "/containers/json?all=true");
        let (code, body) = tokio::time::timeout(LIST_TIMEOUT, request)
            .await
            .context("Docker doesn't answer")??;
        if code != StatusCode::OK {
            bail!("Docker answered {code}");
        }
        let listed: Vec<Listed> = serde_json::from_slice(&body)?;
        let mut found: Vec<Found> = listed.into_iter().filter_map(read).collect();
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    /// Returns when it's done. Stopping can take a while: Docker gives a container 10 seconds.
    pub async fn carry_out(&self, name: &str, action: ContainerAction) -> Result<()> {
        if !is_name(name) {
            bail!("{name:?} can't be a container");
        }
        if !ContainerAction::BASIC.contains(&action) {
            bail!("Docker can't {} a container", action.name());
        }
        let path = format!("/containers/{name}/{}", action.name());
        match http::send_to_file(&self.socket, Method::POST, &path).await?.0 {
            // "Not modified" means it was started or stopped already.
            StatusCode::NO_CONTENT | StatusCode::NOT_MODIFIED => Ok(()),
            code => bail!("Docker answered {code}"),
        }
    }
}

/// Docker's own rule for names. It also keeps a name from changing the address it's put in.
pub fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn read(listed: Listed) -> Option<Found> {
    // A linked container has more names, each with another slash in it.
    let name = listed
        .names
        .iter()
        .filter_map(|name| name.strip_prefix('/'))
        .find(|name| is_name(name))?;
    Some(Found {
        name: name.to_owned(),
        up_for: (listed.state == "running")
            .then(|| up_for(&listed.status))
            .flatten(),
        unhealthy: listed.status.ends_with("(unhealthy)"),
        wud_port: listed
            .ports
            .iter()
            .filter(|port| port.private_port == WUD_PORT && listed.image.contains("getwud/wud"))
            .find_map(|port| port.public_port),
        state: listed.state,
    })
}

/// "Up 3 days (healthy)" -> "3 days"
fn up_for(status: &str) -> Option<String> {
    let text = status.strip_prefix("Up ")?;
    let text = text.split(" (").next().unwrap_or(text);
    let mut letters = text.chars();
    let first = letters.next()?.to_ascii_lowercase();
    Some(format!("{first}{}", letters.as_str()))
}

#[cfg(test)]
pub mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::Path as UrlPath;
    use axum::routing::{get, post};
    use serde_json::json;

    use super::*;

    pub type Calls = Arc<Mutex<Vec<String>>>;

    /// Stands in for Docker, and remembers what it was asked to do. Each action takes a moment.
    pub fn fake_docker(name: &str) -> (Docker, Calls) {
        let calls = Calls::default();
        let seen = calls.clone();
        let list = json!([
            { "Names": ["/radarr"], "State": "exited", "Image": "radarr",  "Status": "Exited (0) 2 hours ago" },
            { "Names": ["/web/db", "/jellyfin"], "State": "running", "Image": "jellyfin", "Status": "Up 3 days (healthy)" },
            { "Names": ["/adguardhome"], "State": "running", "Image": "adguard", "Status": "Up About an hour (unhealthy)" },
            { "Names": ["/wud"], "State": "running", "Image": "ghcr.io/getwud/wud:latest", "Status": "Up 1 second",
              "Ports": [{ "PrivatePort": 3000, "PublicPort": 3006 }] },
        ]);
        let app = Router::new()
            .route("/containers/json", get(async move || axum::Json(list)))
            .route(
                "/containers/{name}/{action}",
                post(async move |UrlPath((name, action)): UrlPath<(String, String)>| {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    seen.lock().unwrap().push(format!("{action} {name}"));
                    StatusCode::NO_CONTENT
                }),
            );
        let socket = std::env::temp_dir().join(format!("briareos-docker-{name}-{}.sock", std::process::id()));
        std::fs::remove_file(&socket).ok();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await });
        (Docker::at(&socket), calls)
    }

    #[tokio::test]
    async fn lists_the_containers() {
        let (docker, _) = fake_docker("list");
        let found = docker.containers().await.unwrap();
        let short: Vec<_> = found
            .iter()
            .map(|c| {
                (
                    c.name.as_str(),
                    c.state.as_str(),
                    c.up_for.as_deref(),
                    c.unhealthy,
                )
            })
            .collect();
        assert_eq!(
            short,
            [
                ("adguardhome", "running", Some("about an hour"), true),
                ("jellyfin", "running", Some("3 days"), false),
                ("radarr", "exited", None, false),
                ("wud", "running", Some("1 second"), false),
            ]
        );
        assert_eq!(found[3].wud_port, Some(3006));
        assert_eq!(found[1].wud_port, None);
    }

    #[tokio::test]
    async fn a_name_cannot_lead_somewhere_else() {
        let (docker, calls) = fake_docker("names");
        for name in ["", "../images", "a/b", "a?b", "-a", "a b"] {
            assert!(docker.carry_out(name, ContainerAction::Stop).await.is_err());
        }
        assert!(calls.lock().unwrap().is_empty());
        docker
            .carry_out("jellyfin", ContainerAction::Restart)
            .await
            .unwrap();
        assert_eq!(*calls.lock().unwrap(), ["restart jellyfin"]);
    }
}
