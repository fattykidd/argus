//! Opening apps on the desktop.
//!
//! The agent has no place on anyone's desktop, so it can't open an app there. A helper that
//! runs as the person who is logged in can. It only opens the apps in the settings, never with
//! anything added to them, and only the agent can reach it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use hyper::Method;
use serde::{Deserialize, Serialize};
use tokio::net::UnixListener;
use tracing::{info, warn};
use zbus::proxy;

use crate::http;

/// Made by systemd, for the person in the settings to write in and the agent to read.
pub const SOCKET: &str = "/run/argus-apps/apps.sock";

/// The apps that may be opened: the name of the app's file, and what it's called.
pub type Apps = BTreeMap<String, String>;

/// What the helper says, and what the Remote gets.
#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Desktop {
    /// Whether someone is logged in, with the screen unlocked.
    pub is_ready: bool,
    pub apps: Vec<App>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
pub struct App {
    pub id: String,
    pub name: String,
    /// `None` if this desktop doesn't say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_open: Option<bool>,
}

fn list(allowed: &Apps, open: Option<&[String]>) -> Vec<App> {
    allowed
        .iter()
        .map(|(id, name)| App {
            id: id.clone(),
            name: name.clone(),
            is_open: open.map(|open| open.contains(id)),
        })
        .collect()
}

/// Ask the helper what is open. Without a helper, nobody is logged in.
pub async fn ask_list(socket: &Path, allowed: &Apps) -> Desktop {
    match http::send_to_file(socket, Method::GET, "/apps").await {
        Ok((StatusCode::OK, body)) => serde_json::from_slice(&body).unwrap_or_default(),
        _ => Desktop {
            is_ready: false,
            apps: list(allowed, None),
        },
    }
}

/// Ask the helper to open an app, or to bring it to the front. False if nobody is logged in.
pub async fn ask_to_open(socket: &Path, id: &str) -> Result<bool> {
    let path = format!("/apps/{}/open", http::encode(id));
    let Ok((code, _)) = http::send_to_file(socket, Method::POST, &path).await else {
        return Ok(false);
    };
    match code {
        StatusCode::OK => Ok(true),
        StatusCode::SERVICE_UNAVAILABLE => Ok(false),
        code => bail!("the apps helper answered {code}"),
    }
}

/// How to open an app depends on the desktop.
#[derive(Clone)]
pub enum Shell {
    /// Through our extension, because GNOME lets nobody else take the focus.
    Gnome(zbus::Connection),
    /// Any other: launch it, like a click on its icon.
    Basic,
}

#[proxy(
    interface = "io.github.fattykidd.Argus",
    default_service = "io.github.fattykidd.Argus",
    default_path = "/io/github/fattykidd/Argus"
)]
trait Extension {
    fn running(&self) -> zbus::Result<Vec<String>>;
    fn open(&self, app: &str) -> zbus::Result<bool>;
}

impl Shell {
    /// `desktops` is XDG_CURRENT_DESKTOP, such as "GNOME" or "ubuntu:GNOME".
    pub async fn find(desktops: &str) -> Result<Self> {
        if desktops
            .split(':')
            .any(|desktop| desktop.eq_ignore_ascii_case("gnome"))
        {
            Ok(Self::Gnome(zbus::Connection::session().await?))
        } else {
            Ok(Self::Basic)
        }
    }

    /// The open apps, or `None` if this desktop doesn't say. An error means it's not ready.
    async fn running(&self) -> Result<Option<Vec<String>>> {
        match self {
            // The extension is off while the screen is locked, so then this fails.
            Self::Gnome(session) => Ok(Some(ExtensionProxy::new(session).await?.running().await?)),
            Self::Basic => Ok(None),
        }
    }

    async fn open(&self, id: &str) -> Result<()> {
        match self {
            Self::Gnome(session) => {
                if !ExtensionProxy::new(session).await?.open(id).await? {
                    bail!("GNOME doesn't know {id}");
                }
            }
            Self::Basic => {
                // In a scope of its own, so the app stays open when this helper restarts.
                let launched = tokio::process::Command::new("systemd-run")
                    .args([
                        "--user",
                        "--scope",
                        "--quiet",
                        "--collect",
                        "gtk-launch",
                        "--",
                        id,
                    ])
                    .stdin(Stdio::null())
                    .status()
                    .await
                    .context("can't run systemd-run")?;
                if !launched.success() {
                    bail!("gtk-launch can't open {id}");
                }
            }
        }
        Ok(())
    }
}

struct Helper {
    allowed: Apps,
    shell: Shell,
}

/// Run the helper, as the person who is logged in.
pub async fn serve(socket: &Path, allowed: Apps, shell: Shell) -> Result<()> {
    if socket.exists() {
        std::fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket).with_context(|| format!("can't open {}", socket.display()))?;
    let app = Router::new()
        .route("/apps", get(running))
        .route("/apps/{id}/open", post(open))
        .with_state(Arc::new(Helper { allowed, shell }));
    info!("ready");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn running(State(helper): State<Arc<Helper>>) -> Json<Desktop> {
    let running = helper.shell.running().await;
    Json(Desktop {
        is_ready: running.is_ok(),
        apps: list(&helper.allowed, running.ok().flatten().as_deref()),
    })
}

async fn open(State(helper): State<Arc<Helper>>, UrlPath(id): UrlPath<String>) -> StatusCode {
    // The agent checks this too. The helper doesn't take its word for it.
    if !helper.allowed.contains_key(&id) {
        warn!("refused to open {id:?}: not in the settings");
        return StatusCode::FORBIDDEN;
    }
    if let Err(error) = helper.shell.running().await {
        warn!("can't open {id}, the desktop isn't ready: {error:#}");
        return StatusCode::SERVICE_UNAVAILABLE;
    }
    match helper.shell.open(&id).await {
        Ok(()) => {
            info!("opened {id}");
            StatusCode::OK
        }
        Err(error) => {
            warn!("can't open {id}: {error:#}");
            StatusCode::BAD_GATEWAY
        }
    }
}

/// The apps in this person's menu, by name.
pub fn installed(home: &Path) -> Vec<(String, String)> {
    let mut places: Vec<PathBuf> = vec![
        home.join(".local/share/applications"),
        home.join(".local/share/flatpak/exports/share/applications"),
    ];
    places.extend(
        [
            "/var/lib/flatpak/exports/share/applications",
            "/usr/local/share/applications",
            "/usr/share/applications",
            "/var/lib/snapd/desktop/applications",
        ]
        .map(PathBuf::from),
    );
    installed_in(&places)
}

fn installed_in(places: &[PathBuf]) -> Vec<(String, String)> {
    // The first place wins: that's how someone replaces or hides an app in their own menu.
    let mut found = BTreeMap::new();
    for place in places {
        for file in files_in(place, 2) {
            let Some(id) = id_of(place, &file) else { continue };
            if let Ok(text) = std::fs::read_to_string(&file) {
                found.entry(id).or_insert_with(|| name_in_menu(&text));
            }
        }
    }
    let mut apps: Vec<(String, String)> = found
        .into_iter()
        .filter_map(|(id, name)| Some((id, name?)))
        .collect();
    apps.sort_by_key(|(_, name)| name.to_lowercase());
    apps
}

fn files_in(folder: &Path, depth: u8) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.path())
        .flat_map(|path| {
            if path.is_dir() && depth > 0 {
                files_in(&path, depth - 1)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// "kde/kate.desktop" is known as "kde-kate.desktop".
fn id_of(place: &Path, file: &Path) -> Option<String> {
    let id = file.strip_prefix(place).ok()?.to_str()?.replace('/', "-");
    (id.ends_with(".desktop") && !id.starts_with('-') && !id.contains(char::is_control)).then_some(id)
}

/// What the app is called, or `None` if it isn't shown in the menu.
fn name_in_menu(text: &str) -> Option<String> {
    let mut entry = text
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()))
        .collect::<BTreeMap<_, _>>();
    let is = |key, value| entry.get(key).is_some_and(|v| *v == value);
    if !is("Type", "Application") || is("NoDisplay", "true") || is("Hidden", "true") {
        return None;
    }
    entry
        .remove("Name")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
pub mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use super::*;

    const FILES: &str = "org.gnome.Nautilus.desktop";

    pub fn allowed() -> Apps {
        Apps::from([
            (FILES.to_owned(), "Files".to_owned()),
            ("My Game.desktop".to_owned(), "My Game".to_owned()),
        ])
    }

    type Opened = Arc<Mutex<Vec<String>>>;

    /// Stands in for our GNOME extension.
    struct FakeExtension(Opened);

    #[zbus::interface(name = "io.github.fattykidd.Argus")]
    impl FakeExtension {
        fn running(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
        fn open(&self, app: String) -> bool {
            self.0.lock().unwrap().push(app);
            true
        }
    }

    /// A helper on a pretend desktop.
    pub async fn start(name: &str) -> (PathBuf, Opened) {
        let opened = Opened::default();
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let fake = zbus::connection::Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/io/github/fattykidd/Argus", FakeExtension(opened.clone()))
            .unwrap()
            .build();
        let session = zbus::connection::Builder::unix_stream(ours).p2p().build();
        let (fake, session) = tokio::try_join!(fake, session).unwrap();

        let socket = std::env::temp_dir().join(format!("argus-apps-{name}-{}.sock", std::process::id()));
        let at = socket.clone();
        tokio::spawn(async move {
            let _fake = fake;
            serve(&at, allowed(), Shell::Gnome(session)).await
        });
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (socket, opened)
    }

    #[tokio::test]
    async fn opens_only_what_is_allowed() {
        let (socket, opened) = start("open").await;
        let is_open = |desktop: &Desktop| desktop.apps.iter().map(|app| app.is_open).collect::<Vec<_>>();
        let before = ask_list(&socket, &allowed()).await;
        assert!(before.is_ready);
        assert_eq!(is_open(&before), [Some(false), Some(false)]);

        assert!(ask_to_open(&socket, "My Game.desktop").await.unwrap());
        assert!(ask_to_open(&socket, "org.gnome.Terminal.desktop").await.is_err());
        assert!(ask_to_open(&socket, "../../x").await.is_err());
        assert_eq!(*opened.lock().unwrap(), ["My Game.desktop"]);
        assert_eq!(
            is_open(&ask_list(&socket, &allowed()).await),
            [Some(true), Some(false)]
        );
    }

    #[tokio::test]
    async fn without_a_helper_nobody_is_logged_in() {
        let nowhere = Path::new("/nonexistent");
        let desktop = ask_list(nowhere, &allowed()).await;
        assert!(!desktop.is_ready);
        assert_eq!(desktop.apps[1].name, "Files");
        assert!(!ask_to_open(nowhere, FILES).await.unwrap());
    }

    #[test]
    fn finds_what_is_in_the_menu() {
        let root = std::env::temp_dir().join(format!("argus-menu-{}", std::process::id()));
        let (own, system) = (root.join("own"), root.join("system"));
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let app = |name: &str, more: &str| {
            format!(
                "#x\n[Desktop Entry]\nType=Application\nName={name}\nName[fr]=Autre\n{more}\n[Desktop Action new]\nName=New window\n"
            )
        };
        write(system.join("firefox.desktop"), &app("Firefox", ""));
        write(system.join("kde/kate.desktop"), &app("Kate", ""));
        write(system.join("hidden.desktop"), &app("Hidden", "NoDisplay=true"));
        write(system.join("game.desktop"), &app("Game", ""));
        write(system.join("mimeinfo.cache"), "[x]");
        // Hidden by this person
        write(own.join("game.desktop"), &app("Game", "Hidden=true"));
        write(own.join("My Tool.desktop"), &app("a tool", ""));
        let expected = [
            ("My Tool.desktop", "a tool"),
            ("firefox.desktop", "Firefox"),
            ("kde-kate.desktop", "Kate"),
        ]
        .map(|(id, name)| (id.to_owned(), name.to_owned()));
        assert_eq!(installed_in(&[own, system]), expected);
    }

    #[tokio::test]
    async fn only_gnome_needs_the_extension() {
        for other in ["KDE", "Budgie", "", "XFCE"] {
            assert!(matches!(Shell::find(other).await, Ok(Shell::Basic)), "{other}");
        }
    }
}
