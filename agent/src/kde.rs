//! Finding, raising and closing windows on KDE.
//!
//! KWin, the part of KDE that manages windows, only lets small scripts of its own do that. So for
//! each job this hands it one, and the script sends the answer back.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use tokio::sync::oneshot;
use zbus::{interface, proxy};

use crate::apps::{Direction, Installed};

const PATH: &str = "/io/github/fattykidd/Argus";
const PATIENCE: Duration = Duration::from_secs(2);

/// Before every job. KDE 5 has other names for the same things.
const START: &str = "const windows = workspace.windowList ? workspace.windowList() : workspace.clientList();\n\
                     const find = id => windows.find(window => String(window.internalId) === id);\n";

const LIST: &str = "const answer = JSON.stringify(windows.map(window => ({
    id: String(window.internalId),
    names: [String(window.desktopFileName), String(window.resourceClass)],
    is_active: window.active,
    is_normal: window.normalWindow && !window.skipTaskbar,
    height: window.stackingOrder,
})));\n";

const RAISE: &str = "const window = find(ID);
if (window && workspace.activeWindow !== undefined)
    workspace.activeWindow = window;
else if (window)
    workspace.activeClient = window;
const answer = window ? 'done' : 'gone';\n";

/// As politely as its own close button: the app can still ask to save something.
const CLOSE: &str = "const window = find(ID);
if (window)
    window.closeWindow();
const answer = window ? 'done' : 'gone';\n";

#[proxy(
    interface = "org.kde.kwin.Scripting",
    default_service = "org.kde.KWin",
    default_path = "/Scripting",
    gen_blocking = false
)]
trait Scripting {
    #[zbus(name = "loadScript")]
    fn load_script(&self, file: &str, name: &str) -> zbus::Result<i32>;
    #[zbus(name = "start")]
    fn start(&self) -> zbus::Result<()>;
    #[zbus(name = "unloadScript")]
    fn unload_script(&self, name: &str) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.freedesktop.ScreenSaver",
    default_service = "org.freedesktop.ScreenSaver",
    default_path = "/ScreenSaver",
    gen_blocking = false
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;
}

type Waiting = Arc<Mutex<HashMap<String, oneshot::Sender<String>>>>;

/// Where the scripts send their answers.
struct Answers(Waiting);

#[interface(name = "io.github.fattykidd.Argus.Answers")]
impl Answers {
    fn take(&self, job: &str, answer: String) {
        let mut waiting = self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(waiting) = waiting.remove(job) {
            waiting.send(answer).ok();
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Window {
    id: String,
    /// The name of its app's file, and the name it goes by itself. Not every app gets both right.
    names: Vec<String>,
    is_active: bool,
    /// Not a dialog, a panel or the like
    is_normal: bool,
    /// The one on top has the highest.
    height: i64,
}

#[derive(Clone)]
pub struct Kde {
    session: zbus::Connection,
    waiting: Waiting,
    /// For the scripts. Only this person can look inside.
    folder: PathBuf,
    jobs: Arc<AtomicU64>,
    apps: Names,
}

impl Kde {
    pub async fn connect(installed: &[Installed]) -> Result<Self> {
        let waiting = Waiting::default();
        let session = zbus::connection::Builder::session()?
            .serve_at(PATH, Answers(waiting.clone()))?
            .build()
            .await?;
        let folder = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").context("there's no XDG_RUNTIME_DIR")?);
        Ok(Self {
            session,
            waiting,
            folder,
            jobs: Arc::default(),
            apps: Names::new(installed),
        })
    }

    /// An error if the screen is locked, or if KDE isn't there.
    pub async fn check_ready(&self) -> Result<()> {
        if ScreenSaverProxy::new(&self.session).await?.get_active().await? {
            bail!("the screen is locked");
        }
        Ok(())
    }

    /// The open apps, and the one in front or nothing.
    pub async fn look(&self) -> Result<(Vec<String>, String)> {
        let windows = self.windows().await?;
        let mut open: Vec<String> = windows
            .iter()
            .filter(|window| window.is_normal)
            .filter_map(|window| self.apps.app_of(window))
            .map(str::to_owned)
            .collect();
        open.sort();
        open.dedup();
        let front = windows.iter().find(|window| window.is_active);
        let front = front.and_then(|window| self.apps.app_of(window));
        Ok((open, front.unwrap_or_default().to_owned()))
    }

    /// Bring an app to the front, or go to its next window if it's there already. False if it
    /// isn't open.
    pub async fn raise(&self, app: &str) -> Result<bool> {
        let windows = self.windows().await?;
        match self.apps.to_raise(&windows, app) {
            Some(window) => self.do_with(RAISE, &window.id).await,
            None => Ok(false),
        }
    }

    /// Go to another window of the app in front, if it's one of `apps`.
    pub async fn other_window(&self, apps: &[String], direction: Direction) -> Result<bool> {
        let windows = self.windows().await?;
        let front = windows.iter().find(|window| window.is_active);
        let front = front.and_then(|window| self.apps.app_of(window));
        let Some(front) = front.filter(|front| apps.iter().any(|app| app == front)) else {
            return Ok(false);
        };
        if let Some(window) = self.apps.next(&windows, front, direction) {
            self.do_with(RAISE, &window.id).await?;
        }
        Ok(true)
    }

    /// Close the window in front, if it's of this app.
    pub async fn close(&self, app: &str) -> Result<bool> {
        let windows = self.windows().await?;
        let front = windows.iter().find(|window| window.is_active);
        match front.filter(|window| self.apps.app_of(window) == Some(app)) {
            Some(window) => self.do_with(CLOSE, &window.id).await,
            None => Ok(false),
        }
    }

    async fn windows(&self) -> Result<Vec<Window>> {
        serde_json::from_str(&self.run(LIST).await?).context("KWin's list of windows makes no sense")
    }

    async fn do_with(&self, job: &str, window: &str) -> Result<bool> {
        let script = format!("const ID = {};\n{job}", serde_json::to_string(window)?);
        Ok(self.run(&script).await? == "done")
    }

    /// Have KWin run a script that ends with an `answer`.
    async fn run(&self, script: &str) -> Result<String> {
        let number = self.jobs.fetch_add(1, Ordering::Relaxed);
        let job = format!("argus-{}-{number}", std::process::id());
        let us = self
            .session
            .unique_name()
            .context("there's no connection to the desktop")?;
        let script = format!(
            "{START}{script}callDBus('{us}', '{PATH}', 'io.github.fattykidd.Argus.Answers', 'Take', '{job}', answer);\n"
        );
        let file = self.folder.join(format!("{job}.js"));
        tokio::fs::write(&file, script).await?;
        let (sender, answer) = oneshot::channel();
        self.waiting().insert(job.clone(), sender);

        let done = self.hand_over(&job, &file.to_string_lossy(), answer).await;
        self.waiting().remove(&job);
        tokio::fs::remove_file(&file).await.ok();
        done
    }

    async fn hand_over(&self, job: &str, file: &str, answer: oneshot::Receiver<String>) -> Result<String> {
        let kwin = ScriptingProxy::new(&self.session).await?;
        if kwin.load_script(file, job).await? < 0 {
            bail!("KWin doesn't want the script");
        }
        // This starts all that aren't running yet, so it's only ours.
        kwin.start().await?;
        let answer = tokio::time::timeout(PATIENCE, answer).await;
        kwin.unload_script(job).await.ok();
        Ok(answer.context("KWin didn't answer")??)
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<String>>> {
        self.waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Which app goes by which name, in lowercase.
#[derive(Clone, Debug, Default)]
struct Names(BTreeMap<String, String>);

impl Names {
    fn new(installed: &[Installed]) -> Self {
        let files = installed.iter().map(|app| {
            let name = app.id.trim_end_matches(".desktop");
            (name.to_lowercase(), app.id.clone())
        });
        let others = installed
            .iter()
            .filter_map(|app| Some((app.window_name.as_ref()?.to_lowercase(), app.id.clone())));
        // The name of the file is the better one, so it comes last and wins.
        Self(others.chain(files).collect())
    }

    fn app_of(&self, window: &Window) -> Option<&str> {
        window.names.iter().find_map(|name| {
            let name = name.to_lowercase();
            let app = self.0.get(name.trim_end_matches(".desktop"))?;
            Some(app.as_str())
        })
    }

    fn windows_of<'a>(&self, windows: &'a [Window], app: &str) -> Vec<&'a Window> {
        windows
            .iter()
            .filter(|window| window.is_normal && self.app_of(window) == Some(app))
            .collect()
    }

    fn to_raise<'a>(&self, windows: &'a [Window], app: &str) -> Option<&'a Window> {
        let is_in_front = windows
            .iter()
            .any(|window| window.is_active && self.app_of(window) == Some(app));
        if is_in_front {
            return self.next(windows, app, Direction::Next);
        }
        // The one that was used last
        self.windows_of(windows, app)
            .into_iter()
            .max_by_key(|window| window.height)
    }

    /// KWin lists the windows in the order they were opened, so that going on leads past all.
    fn next<'a>(&self, windows: &'a [Window], app: &str, direction: Direction) -> Option<&'a Window> {
        let windows = self.windows_of(windows, app);
        let now = windows.iter().position(|window| window.is_active).unwrap_or(0);
        let step = match direction {
            Direction::Next => 1,
            Direction::Previous => windows.len().saturating_sub(1),
        };
        windows.get((now + step) % windows.len().max(1)).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names() -> Names {
        let app = |id: &str, window_name: Option<&str>| Installed {
            id: id.to_owned(),
            name: id.to_owned(),
            is_terminal: false,
            has_terminal: false,
            back: None,
            window_name: window_name.map(str::to_owned),
        };
        Names::new(&[
            app("org.kde.dolphin.desktop", None),
            app("steam.desktop", Some("Steam")),
            app("code.desktop", Some("Code - Insiders")),
        ])
    }

    fn window(id: &str, name: &str, height: i64, is_active: bool) -> Window {
        Window {
            id: id.to_owned(),
            names: vec![name.to_owned(), String::new()],
            is_active,
            is_normal: true,
            height,
        }
    }

    #[test]
    fn knows_an_app_by_either_name() {
        let names = names();
        for (name, app) in [
            ("org.kde.dolphin", Some("org.kde.dolphin.desktop")),
            ("org.kde.Dolphin.desktop", Some("org.kde.dolphin.desktop")),
            ("code - insiders", Some("code.desktop")),
            ("plasmashell", None),
            ("", None),
        ] {
            assert_eq!(names.app_of(&window("1", name, 0, false)), app, "{name}");
        }
    }

    #[test]
    fn raises_the_last_used_and_then_goes_on() {
        let (names, dolphin) = (names(), "org.kde.dolphin.desktop");
        let raised = |windows: &[Window]| names.to_raise(windows, dolphin).map(|w| w.id.clone());
        assert_eq!(raised(&[window("s", "steam", 1, true)]), None);
        let mut windows = vec![
            window("a", "org.kde.dolphin", 1, false),
            window("b", "org.kde.dolphin", 3, false),
            window("s", "steam", 4, true),
            window("c", "org.kde.dolphin", 2, false),
        ];
        assert_eq!(raised(&windows).as_deref(), Some("b"));
        windows[2].is_active = false;
        for (now, next) in [(0, "b"), (1, "c"), (3, "a")] {
            windows[now].is_active = true;
            assert_eq!(raised(&windows).as_deref(), Some(next));
            windows[now].is_active = false;
        }
        windows[0].is_active = true;
        let before = names.next(&windows, dolphin, Direction::Previous).unwrap();
        assert_eq!(before.id, "c");
    }
}
