//! Opening apps on the desktop.
//!
//! The agent has no place on anyone's desktop, so it can't open an app there. A helper that
//! runs as the person who is logged in can. It only opens the apps in the settings, never with
//! anything added to them. Keys only go to those apps too, and never to a terminal. Only the
//! agent can reach it.

use std::collections::BTreeMap;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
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
use crate::kde::Kde;

/// Made by systemd, for the person in the settings to write in and the agent to read.
pub const SOCKET: &str = "/run/briareos-apps/apps.sock";

/// The apps that may be opened: the name of the app's file, and what it's called.
pub type Apps = BTreeMap<String, String>;

/// What the helper says, and what the Remote gets.
#[derive(Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Desktop {
    /// Whether someone is logged in, with the screen unlocked.
    pub is_ready: bool,
    pub apps: Vec<App>,
    /// The app in front, if it's one of these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front: Option<String>,
    /// Whether the settings allow pressing keys, and typing.
    #[serde(default)]
    pub can_press: bool,
    #[serde(default)]
    pub can_type: bool,
    /// Whether they allow the mouse.
    #[serde(default)]
    pub can_point: bool,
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
            ..Desktop::default()
        },
    }
}

/// Something to do on the desktop.
#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    /// Open an app, or bring it to the front.
    Open(String),
    /// Press a key a few times.
    Press(Key, u8),
    Type(String),
    /// Go to another window of the app in front.
    Window(Direction),
    /// Close the window in front, if it's of this app.
    Close(String),
    /// Use the mouse.
    Point(Vec<Step>),
}

/// Something to do with the mouse.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Step {
    Move(f64, f64),
    Scroll(f64, f64),
    /// The finger let go, so a page may roll on.
    ScrollEnd,
    /// A button goes down, and stays down until the release.
    Press(MouseButton),
    Release,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MouseButton {
    Left,
    Right,
}

impl Step {
    /// The farthest to go at once. More than any screen.
    const FAR: f64 = 20_000.0;

    pub fn is_sane(self) -> bool {
        match self {
            Self::Move(x, y) | Self::Scroll(x, y) => x.abs() <= Self::FAR && y.abs() <= Self::FAR,
            Self::ScrollEnd | Self::Press(_) | Self::Release => true,
        }
    }

    /// As the extension knows it
    fn for_extension(self) -> (&'static str, f64, f64) {
        match self {
            Self::Move(x, y) => ("move", x, y),
            Self::Scroll(x, y) => ("scroll", x, y),
            Self::ScrollEnd => ("scroll-end", 0.0, 0.0),
            Self::Press(MouseButton::Left) => ("press-left", 0.0, 0.0),
            Self::Press(MouseButton::Right) => ("press-right", 0.0, 0.0),
            Self::Release => ("release", 0.0, 0.0),
        }
    }
}

/// How that went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Done,
    /// The screen is locked, or nobody is logged in.
    NobodyThere,
    /// Something that isn't allowed is in front.
    OtherInFront,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Direction {
    Next,
    Previous,
}

/// Every key there is. The extension knows them by the same names.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Escape,
    /// Whatever "back" means in the app in front
    Back,
    ParentFolder,
    PreviousPage,
    Backspace,
    NextField,
    PreviousField,
    /// From the address bar to the page, for example
    NextSection,
    Find,
}

impl Key {
    pub fn name(self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
            Self::Left => "left",
            Self::Right => "right",
            Self::Enter => "enter",
            Self::Escape => "escape",
            Self::Back => "back",
            Self::ParentFolder => "parent-folder",
            Self::PreviousPage => "previous-page",
            Self::Backspace => "backspace",
            Self::NextField => "next-field",
            Self::PreviousField => "previous-field",
            Self::NextSection => "next-section",
            Self::Find => "find",
        }
    }
}

/// Ask the helper to do something.
pub async fn ask_for(socket: &Path, task: Task) -> Result<Outcome> {
    let (path, text) = match task {
        Task::Open(id) => (format!("/apps/{}/open", http::encode(&id)), String::new()),
        Task::Press(key, times) => (format!("/keys/{}/{times}", key.name()), String::new()),
        Task::Type(text) => ("/type".to_owned(), text),
        Task::Window(Direction::Next) => ("/windows/next".to_owned(), String::new()),
        Task::Window(Direction::Previous) => ("/windows/previous".to_owned(), String::new()),
        Task::Close(id) => (format!("/apps/{}/close", http::encode(&id)), String::new()),
        Task::Point(steps) => ("/mouse".to_owned(), serde_json::to_string(&steps)?),
    };
    let Ok((code, _)) = http::send_text_to_file(socket, &path, text).await else {
        return Ok(Outcome::NobodyThere);
    };
    match code {
        StatusCode::OK => Ok(Outcome::Done),
        StatusCode::SERVICE_UNAVAILABLE => Ok(Outcome::NobodyThere),
        StatusCode::CONFLICT => Ok(Outcome::OtherInFront),
        code => bail!("the apps helper answered {code}"),
    }
}

/// What can be seen of a desktop.
#[derive(Debug, Default)]
struct View {
    /// The open apps, or `None` if this desktop doesn't say.
    open: Option<Vec<String>>,
    /// The app in front. Empty if that's none, or if this desktop doesn't say.
    front: String,
}

/// How to open an app depends on the desktop.
#[derive(Clone)]
pub enum Shell {
    /// GNOME and Cinnamon, through our extension, because they let nobody else take the focus.
    Extension(zbus::Connection),
    /// Through scripts that KWin runs.
    Kde(Kde),
    /// Any other: launch it, like a click on its icon.
    Basic,
}

#[proxy(
    interface = "io.github.fattykidd.Briareos",
    default_service = "io.github.fattykidd.Briareos",
    default_path = "/io/github/fattykidd/Briareos"
)]
trait Extension {
    fn running(&self) -> zbus::Result<Vec<String>>;
    fn front(&self) -> zbus::Result<String>;
    fn open(&self, app: &str) -> zbus::Result<bool>;
    // These do nothing, and say so, if none of `apps` is in front.
    fn next_window(&self, apps: &[String], backwards: bool) -> zbus::Result<bool>;
    fn close_window(&self, apps: &[String]) -> zbus::Result<bool>;
    fn press(&self, apps: &[String], key: &str) -> zbus::Result<bool>;
    fn r#type(&self, apps: &[String], text: &str) -> zbus::Result<bool>;
    // For this one they have to be under the mouse instead.
    fn point(&self, apps: &[String], steps: &[(&str, f64, f64)]) -> zbus::Result<bool>;
}

impl Shell {
    /// `desktops` is XDG_CURRENT_DESKTOP, such as "GNOME" or "ubuntu:GNOME".
    pub async fn find(desktops: &str, installed: &[Installed]) -> Result<Self> {
        let is = |name: &str| {
            desktops
                .split(':')
                .any(|desktop| desktop.eq_ignore_ascii_case(name))
        };
        if is("gnome") || is("x-cinnamon") {
            Ok(Self::Extension(zbus::Connection::session().await?))
        } else if is("kde") {
            Ok(Self::Kde(Kde::connect(installed).await?))
        } else {
            Ok(Self::Basic)
        }
    }

    /// An error means that nobody is logged in, or that the screen is locked.
    async fn check_ready(&self) -> Result<()> {
        match self {
            // The extension is off while the screen is locked, so then this fails.
            Self::Extension(session) => {
                ExtensionProxy::new(session).await?.running().await?;
                Ok(())
            }
            Self::Kde(kde) => kde.check_ready().await,
            Self::Basic => Ok(()),
        }
    }

    /// What is open, and what is in front. An error means the same as above.
    async fn look(&self) -> Result<View> {
        Ok(match self {
            Self::Extension(session) => {
                let extension = ExtensionProxy::new(session).await?;
                View {
                    open: Some(extension.running().await?),
                    // An extension from before 0.7 doesn't know this, until the next login.
                    front: extension.front().await.unwrap_or_default(),
                }
            }
            Self::Kde(kde) => {
                kde.check_ready().await?;
                let (open, front) = kde.look().await?;
                View {
                    open: Some(open),
                    front,
                }
            }
            Self::Basic => View::default(),
        })
    }

    /// What goes to the app in front. False if that's none of `apps`.
    async fn control(&self, apps: &[String], task: &Task) -> Result<bool> {
        let session = match self {
            Self::Extension(session) => session,
            Self::Kde(kde) => {
                return match task {
                    Task::Window(direction) => kde.other_window(apps, *direction).await,
                    Task::Close(id) => kde.close(id).await,
                    Task::Press(key, times) => kde.press(apps, *key, *times).await,
                    Task::Type(text) => kde.type_text(apps, text).await,
                    Task::Point(steps) => kde.point(apps, steps).await,
                    Task::Open(id) => kde.raise(id).await,
                };
            }
            Self::Basic => bail!("this desktop can't do that yet"),
        };
        let extension = ExtensionProxy::new(session).await?;
        Ok(match task {
            Task::Open(id) => extension.open(id).await?,
            Task::Press(key, times) => {
                for _ in 0..*times {
                    if !extension.press(apps, key.name()).await? {
                        return Ok(false);
                    }
                }
                true
            }
            Task::Type(text) => extension.r#type(apps, text).await?,
            Task::Window(direction) => {
                extension
                    .next_window(apps, *direction == Direction::Previous)
                    .await?
            }
            Task::Close(id) => extension.close_window(std::slice::from_ref(id)).await?,
            Task::Point(steps) => {
                let steps: Vec<_> = steps.iter().map(|step| step.for_extension()).collect();
                extension.point(apps, &steps).await?
            }
        })
    }

    async fn open(&self, id: &str) -> Result<()> {
        match self {
            Self::Extension(session) => {
                if !ExtensionProxy::new(session).await?.open(id).await? {
                    bail!("the desktop doesn't know {id}");
                }
            }
            Self::Kde(kde) => {
                if !kde.raise(id).await? {
                    launch(id).await?;
                }
            }
            Self::Basic => launch(id).await?,
        }
        Ok(())
    }
}

/// Start an app, like a click on its icon.
async fn launch(id: &str) -> Result<()> {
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
    Ok(())
}

/// What the settings allow on the desktop.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub apps: Apps,
    /// The ones to press keys in.
    pub keys: Vec<String>,
    /// The ones to type in.
    pub typing: Vec<String>,
    /// The ones to click in, and whether there is a mouse at all.
    pub mouse: Option<Vec<String>>,
    /// What "back" is, where that isn't Escape.
    pub back: BTreeMap<String, Key>,
}

impl Rules {
    /// Terminals are left out of everything with keys and the mouse: whoever presses Up and Enter
    /// there runs a command, and a click can paste one.
    pub fn new(apps: Apps, keys: bool, typing: &[String], mouse: bool, installed: &[Installed]) -> Self {
        let is_terminal = |id: &String| installed.iter().any(|app| app.id == *id && app.is_terminal);
        let safe: Vec<String> = apps.keys().filter(|id| !is_terminal(id)).cloned().collect();
        let mouse = mouse.then(|| safe.clone());
        let keys = if keys { safe } else { Vec::new() };
        let typing = keys.iter().filter(|id| typing.contains(id)).cloned().collect();
        let back = installed
            .iter()
            .filter_map(|app| Some((app.id.clone(), app.back?)))
            .collect();
        Self {
            apps,
            keys,
            typing,
            mouse,
            back,
        }
    }
}

struct Helper {
    rules: Rules,
    shell: Shell,
}

/// Run the helper, as the person who is logged in.
pub async fn serve(socket: &Path, rules: Rules, shell: Shell) -> Result<()> {
    if socket.exists() {
        std::fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket).with_context(|| format!("can't open {}", socket.display()))?;
    // Lets the agent in, through the group of the folder, and nobody else. Not with a umask,
    // because the apps would get that too, and then can't open the folders they make.
    std::fs::set_permissions(socket, Permissions::from_mode(0o660))?;
    let app = Router::new()
        .route("/apps", get(running))
        .route("/apps/{id}/open", post(open))
        .route("/apps/{id}/close", post(close))
        .route("/keys/{key}/{times}", post(press))
        .route("/type", post(type_text))
        .route("/windows/{direction}", post(window))
        .route("/mouse", post(point))
        .with_state(Arc::new(Helper { rules, shell }));
    info!("ready");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn running(State(helper): State<Arc<Helper>>) -> Json<Desktop> {
    let view = helper.shell.look().await;
    let is_ready = view.is_ok();
    let View { open, front } = view.unwrap_or_default();
    Json(Desktop {
        is_ready,
        apps: list(&helper.rules.apps, open.as_deref()),
        front: helper.rules.apps.contains_key(&front).then_some(front),
        // The agent fills these in, also when there is no helper to ask.
        can_press: false,
        can_type: false,
        can_point: false,
    })
}

async fn open(State(helper): State<Arc<Helper>>, UrlPath(id): UrlPath<String>) -> StatusCode {
    // The agent checks this too. The helper doesn't take its word for it.
    if !helper.rules.apps.contains_key(&id) {
        warn!("refused to open {id:?}: not in the settings");
        return StatusCode::FORBIDDEN;
    }
    if let Err(error) = helper.shell.check_ready().await {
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

async fn close(State(helper): State<Arc<Helper>>, UrlPath(id): UrlPath<String>) -> StatusCode {
    let apps: Vec<String> = helper.rules.apps.keys().cloned().collect();
    helper.control(&apps, Task::Close(id)).await
}

async fn window(State(helper): State<Arc<Helper>>, UrlPath(direction): UrlPath<Direction>) -> StatusCode {
    let apps: Vec<String> = helper.rules.apps.keys().cloned().collect();
    helper.control(&apps, Task::Window(direction)).await
}

async fn press(State(helper): State<Arc<Helper>>, UrlPath((key, times)): UrlPath<(Key, u8)>) -> StatusCode {
    let key = match key {
        Key::Back => {
            let view = helper.shell.look().await.unwrap_or_default();
            helper.rules.back.get(&view.front).copied().unwrap_or(Key::Escape)
        }
        other => other,
    };
    helper.control(&helper.rules.keys, Task::Press(key, times)).await
}

async fn type_text(State(helper): State<Arc<Helper>>, text: String) -> StatusCode {
    helper.control(&helper.rules.typing, Task::Type(text)).await
}

/// This comes many times a second, so it doesn't ask first whether the desktop is ready.
async fn point(State(helper): State<Arc<Helper>>, steps: String) -> StatusCode {
    let Ok(steps) = serde_json::from_str::<Vec<Step>>(&steps) else {
        return StatusCode::BAD_REQUEST;
    };
    let Some(apps) = &helper.rules.mouse else {
        return StatusCode::FORBIDDEN;
    };
    let has_click = steps.iter().any(|step| matches!(step, Step::Press(_)));
    match helper.shell.control(apps, &Task::Point(steps)).await {
        Ok(true) => StatusCode::OK,
        Ok(false) => StatusCode::CONFLICT,
        Err(_) if helper.shell.check_ready().await.is_err() => StatusCode::SERVICE_UNAVAILABLE,
        Err(error) => {
            // Once for a click, and not for every move: those come many times a second.
            if has_click {
                warn!("can't use the mouse: {error:#}");
            }
            StatusCode::BAD_GATEWAY
        }
    }
}

impl Helper {
    /// Do something in the app in front, if it's one of `apps`.
    async fn control(&self, apps: &[String], task: Task) -> StatusCode {
        if let Task::Close(id) = &task
            && !apps.contains(id)
        {
            return StatusCode::FORBIDDEN;
        }
        if self.shell.check_ready().await.is_err() {
            return StatusCode::SERVICE_UNAVAILABLE;
        }
        match self.shell.control(apps, &task).await {
            Ok(true) => StatusCode::OK,
            Ok(false) => StatusCode::CONFLICT,
            Err(error) => {
                // Not what was typed: that's private.
                warn!("can't control the app in front: {error:#}");
                StatusCode::BAD_GATEWAY
            }
        }
    }
}

/// An app in someone's menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub id: String,
    pub name: String,
    /// It runs commands, so nobody gets to press keys in it from afar.
    pub is_terminal: bool,
    /// It has a terminal inside, as programming tools do.
    pub has_terminal: bool,
    /// What "back" is in it, if that isn't Escape.
    pub back: Option<Key>,
    /// What its windows call themselves, if that isn't the name of its file.
    pub window_name: Option<String>,
}

/// The apps in this person's menu, by name.
pub fn installed(home: &Path) -> Vec<Installed> {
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

fn installed_in(places: &[PathBuf]) -> Vec<Installed> {
    // The first place wins: that's how someone replaces or hides an app in their own menu.
    let mut found = BTreeMap::new();
    for place in places {
        for file in files_in(place, 2) {
            let Some(id) = id_of(place, &file) else { continue };
            if let Ok(text) = std::fs::read_to_string(&file) {
                found.entry(id.clone()).or_insert_with(|| read_entry(id, &text));
            }
        }
    }
    let mut apps: Vec<Installed> = found.into_values().flatten().collect();
    apps.sort_by_key(|app| app.name.to_lowercase());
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

/// `None` if the app isn't shown in the menu.
fn read_entry(id: String, text: &str) -> Option<Installed> {
    let entry = text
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
    let name = entry.get("Name").filter(|name| !name.is_empty())?;
    let categories = entry.get("Categories").copied().unwrap_or_default();
    let is_a = |category| categories.split(';').any(|c| c == category);
    // Mint's Files doesn't call itself a file manager.
    let opens = entry.get("MimeType").copied().unwrap_or_default();
    let opens_folders = opens.split(';').any(|kind| kind == "inode/directory");
    Some(Installed {
        id,
        name: (*name).to_owned(),
        is_terminal: is_a("TerminalEmulator") || is("Terminal", "true"),
        has_terminal: is_a("IDE"),
        back: if is_a("FileManager") || (is_a("Core") && opens_folders) {
            Some(Key::ParentFolder)
        } else if is_a("WebBrowser") {
            Some(Key::PreviousPage)
        } else {
            None
        },
        window_name: entry.get("StartupWMClass").map(|name| (*name).to_owned()),
    })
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

    type Done = Arc<Mutex<Vec<String>>>;

    /// Stands in for our GNOME extension. What was opened last is in front.
    struct FakeExtension(Done);

    impl FakeExtension {
        fn run(&self, apps: &[String], what: &str) -> bool {
            let front = self.front();
            let is_allowed = apps.contains(&front);
            if is_allowed {
                self.0.lock().unwrap().push(format!("{what} in {front}"));
            }
            is_allowed
        }
    }

    #[zbus::interface(name = "io.github.fattykidd.Briareos")]
    impl FakeExtension {
        fn running(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
        fn front(&self) -> String {
            let done = self.0.lock().unwrap();
            let opened = done.iter().rev().find(|what| !what.contains(" in "));
            opened.cloned().unwrap_or_default()
        }
        fn open(&self, app: String) -> bool {
            self.0.lock().unwrap().push(app);
            true
        }
        fn next_window(&self, apps: Vec<String>, backwards: bool) -> bool {
            self.run(&apps, if backwards { "previous" } else { "next" })
        }
        fn close_window(&self, apps: Vec<String>) -> bool {
            self.run(&apps, "close")
        }
        fn press(&self, apps: Vec<String>, key: String) -> bool {
            self.run(&apps, &key)
        }
        fn r#type(&self, apps: Vec<String>, text: String) -> bool {
            self.run(&apps, &format!("'{text}'"))
        }
        /// As if the mouse is always on what is in front
        fn point(&self, apps: Vec<String>, steps: Vec<(String, f64, f64)>) -> bool {
            steps.iter().all(|(kind, x, y)| match kind.as_str() {
                "move" => true,
                _ => self.run(&apps, &format!("{kind} {x} {y}")),
            })
        }
    }

    fn installed_app(id: &str, is_terminal: bool, back: Option<Key>) -> Installed {
        Installed {
            id: id.to_owned(),
            name: id.to_owned(),
            is_terminal,
            has_terminal: false,
            back,
            window_name: None,
        }
    }

    /// Typing is allowed in the game only.
    fn rules() -> Rules {
        Rules::new(
            allowed(),
            true,
            &["My Game.desktop".to_owned()],
            true,
            &[installed_app(FILES, false, Some(Key::ParentFolder))],
        )
    }

    /// A helper on a pretend desktop.
    pub async fn start(name: &str) -> (PathBuf, Done) {
        let done = Done::default();
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let fake = zbus::connection::Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/io/github/fattykidd/Briareos", FakeExtension(done.clone()))
            .unwrap()
            .build();
        let session = zbus::connection::Builder::unix_stream(ours).p2p().build();
        let (fake, session) = tokio::try_join!(fake, session).unwrap();

        let socket = std::env::temp_dir().join(format!("briareos-apps-{name}-{}.sock", std::process::id()));
        let at = socket.clone();
        tokio::spawn(async move {
            let _fake = fake;
            serve(&at, rules(), Shell::Extension(session)).await
        });
        while tokio::net::UnixStream::connect(&socket).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (socket, done)
    }

    #[tokio::test]
    async fn opens_only_what_is_allowed() {
        let (socket, done) = start("open").await;
        let mode = std::fs::metadata(&socket).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o660, "only for this person and the agent");
        let is_open = |desktop: &Desktop| desktop.apps.iter().map(|app| app.is_open).collect::<Vec<_>>();
        let before = ask_list(&socket, &allowed()).await;
        assert!(before.is_ready && before.front.is_none());
        assert_eq!(is_open(&before), [Some(false), Some(false)]);

        let open = async |id: &str| ask_for(&socket, Task::Open(id.to_owned())).await;
        assert_eq!(open("My Game.desktop").await.unwrap(), Outcome::Done);
        assert!(open("org.gnome.Terminal.desktop").await.is_err());
        assert!(open("../../x").await.is_err());
        assert_eq!(*done.lock().unwrap(), ["My Game.desktop"]);
        let after = ask_list(&socket, &allowed()).await;
        assert_eq!(is_open(&after), [Some(true), Some(false)]);
        assert_eq!(after.front.as_deref(), Some("My Game.desktop"));
    }

    #[tokio::test]
    async fn types_only_where_it_may() {
        let (socket, done) = start("type").await;
        let ask = async |task| ask_for(&socket, task).await.unwrap();
        // Nothing of ours is in front yet
        assert_eq!(ask(Task::Press(Key::Up, 1)).await, Outcome::OtherInFront);

        ask(Task::Open(FILES.to_owned())).await;
        assert_eq!(ask(Task::Press(Key::NextField, 2)).await, Outcome::Done);
        assert_eq!(ask(Task::Type("x".to_owned())).await, Outcome::OtherInFront);
        assert_eq!(
            ask(Task::Close("My Game.desktop".to_owned())).await,
            Outcome::OtherInFront
        );
        ask(Task::Window(Direction::Previous)).await;
        ask(Task::Press(Key::Back, 1)).await;

        ask(Task::Open("My Game.desktop".to_owned())).await;
        assert_eq!(ask(Task::Type("é & 1".to_owned())).await, Outcome::Done);
        ask(Task::Press(Key::Back, 1)).await;
        ask(Task::Close("My Game.desktop".to_owned())).await;
        assert!(
            ask_for(&socket, Task::Close("term.desktop".to_owned()))
                .await
                .is_err()
        );
        assert_eq!(
            *done.lock().unwrap(),
            [
                "org.gnome.Nautilus.desktop",
                "next-field in org.gnome.Nautilus.desktop",
                "next-field in org.gnome.Nautilus.desktop",
                "previous in org.gnome.Nautilus.desktop",
                "parent-folder in org.gnome.Nautilus.desktop",
                "My Game.desktop",
                "'é & 1' in My Game.desktop",
                "escape in My Game.desktop",
                "close in My Game.desktop",
            ]
        );
    }

    #[tokio::test]
    async fn clicks_only_where_it_may() {
        let (socket, done) = start("mouse").await;
        let click = vec![
            Step::Move(3.5, -2.0),
            Step::Press(MouseButton::Left),
            Step::Release,
        ];
        let ask = async |task| ask_for(&socket, task).await.unwrap();
        assert_eq!(ask(Task::Point(vec![Step::Move(9.0, 9.0)])).await, Outcome::Done);
        assert_eq!(ask(Task::Point(click.clone())).await, Outcome::OtherInFront);
        ask(Task::Open(FILES.to_owned())).await;
        assert_eq!(ask(Task::Point(click)).await, Outcome::Done);
        assert_eq!(
            done.lock().unwrap()[1..],
            [
                "press-left 0 0 in org.gnome.Nautilus.desktop",
                "release 0 0 in org.gnome.Nautilus.desktop"
            ]
        );
    }

    #[test]
    fn no_keys_in_a_terminal() {
        let game = "My Game.desktop".to_owned();
        let typing = [game.clone(), FILES.to_owned(), "unknown.desktop".to_owned()];
        let rules = Rules::new(
            allowed(),
            true,
            &typing,
            true,
            &[installed_app(&game, true, None)],
        );
        assert_eq!(
            (rules.keys, rules.typing),
            (vec![FILES.to_owned()], vec![FILES.to_owned()])
        );
        assert_eq!(rules.mouse, Some(vec![FILES.to_owned()]));
        // Opening it is still fine
        assert!(rules.apps.contains_key(&game));
        // Without keys there is no typing either
        let rules = Rules::new(allowed(), false, &typing, false, &[]);
        assert!(rules.keys.is_empty() && rules.typing.is_empty() && rules.mouse.is_none());
    }

    #[tokio::test]
    async fn without_a_helper_nobody_is_logged_in() {
        let nowhere = Path::new("/nonexistent");
        let desktop = ask_list(nowhere, &allowed()).await;
        assert!(!desktop.is_ready);
        assert_eq!(desktop.apps[1].name, "Files");
        assert_eq!(
            ask_for(nowhere, Task::Open(FILES.to_owned())).await.unwrap(),
            Outcome::NobodyThere
        );
    }

    #[test]
    fn finds_what_is_in_the_menu() {
        let root = std::env::temp_dir().join(format!("briareos-menu-{}", std::process::id()));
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
        write(
            system.join("firefox.desktop"),
            &app("Firefox", "Categories=Network;WebBrowser;"),
        );
        write(
            system.join("files.desktop"),
            &app("Files", "Categories=Core;FileManager;"),
        );
        write(
            system.join("code.desktop"),
            &app("Code", "Categories=Development;IDE;\nMimeType=inode/directory;"),
        );
        write(
            system.join("nemo.desktop"),
            &app("Nemo", "Categories=GTK;Core;\nMimeType=inode/directory;x/y;"),
        );
        write(
            system.join("term.desktop"),
            &app("Term", "Categories=System;TerminalEmulator;"),
        );
        write(system.join("kde/kate.desktop"), &app("Kate", ""));
        write(system.join("hidden.desktop"), &app("Hidden", "NoDisplay=true"));
        write(system.join("game.desktop"), &app("Game", ""));
        write(system.join("mimeinfo.cache"), "[x]");
        // Hidden by this person
        write(own.join("game.desktop"), &app("Game", "Hidden=true"));
        write(own.join("My Tool.desktop"), &app("a tool", ""));
        let found = installed_in(&[own, system]);
        let short: Vec<_> = found
            .iter()
            .map(|app| {
                (
                    app.id.as_str(),
                    app.name.as_str(),
                    app.is_terminal,
                    app.has_terminal,
                    app.back,
                )
            })
            .collect();
        assert_eq!(
            short,
            [
                ("My Tool.desktop", "a tool", false, false, None),
                ("code.desktop", "Code", false, true, None),
                ("files.desktop", "Files", false, false, Some(Key::ParentFolder)),
                (
                    "firefox.desktop",
                    "Firefox",
                    false,
                    false,
                    Some(Key::PreviousPage)
                ),
                ("kde-kate.desktop", "Kate", false, false, None),
                ("nemo.desktop", "Nemo", false, false, Some(Key::ParentFolder)),
                ("term.desktop", "Term", true, false, None),
            ]
        );
    }

    #[tokio::test]
    async fn other_desktops_only_launch() {
        for other in ["Budgie:Other", "MATE", "", "XFCE"] {
            assert!(
                matches!(Shell::find(other, &[]).await, Ok(Shell::Basic)),
                "{other}"
            );
        }
    }
}
