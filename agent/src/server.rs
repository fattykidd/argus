//! The web server: who gets in, and what they can ask for.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::extract::{ConnectInfo, Path as UrlPath, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::apps::{self, Apps, Desktop, Direction, Key, Outcome, Step, Task};
use crate::config::Config;
use crate::confirm::{Confirmation, Press};
use crate::containers::{self, Allowed};
use crate::docker::ContainerAction;
use crate::power::{self, Action};
use crate::secrets::Secrets;
use crate::system::{self, Status};
use crate::trackpad;

struct Guard {
    allowed: Vec<IpAddr>,
    secrets: Secrets,
}

/// What the Remote may do, and the press that waits for a second one.
struct Controls {
    power: Vec<Action>,
    containers: Allowed,
    apps: Apps,
    keys: bool,
    /// Whether there is any app to type in. The helper knows which.
    typing: bool,
    mouse: bool,
    helpers: Helpers,
    confirmation: Confirmation<Wanted>,
}

/// The sockets of the helpers.
#[derive(Clone)]
struct Helpers {
    containers: PathBuf,
    apps: PathBuf,
}

#[derive(Debug, PartialEq)]
enum Wanted {
    Power(Action),
    Container(String, ContainerAction),
    /// The window in front, of this app
    Close(String),
}

#[derive(Deserialize)]
struct Typed {
    text: String,
}

/// The most to type at once
const LONGEST_TEXT: usize = 500;
/// The most to do with the mouse at once
const MOST_STEPS: usize = 50;
/// The most times to press a key at once, for a button that is held
const MOST_TIMES: u8 = 10;

pub async fn serve(config: Config, secrets: Secrets) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let tls = RustlsConfig::from_pem_file(&secrets.certificate, &secrets.key).await?;
    let listen = config.listen;
    let helpers = Helpers {
        containers: containers::SOCKET.into(),
        apps: apps::SOCKET.into(),
    };
    let app = router(config, secrets, helpers);

    let handle = Handle::new();
    tokio::spawn(stop_on_signal(handle.clone()));

    info!("listening on {listen}");
    axum_server::bind_rustls(listen, tls)
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

fn router(config: Config, secrets: Secrets, helpers: Helpers) -> Router {
    let guard = Arc::new(Guard {
        allowed: config.allowed,
        secrets,
    });
    let controls = Arc::new(Controls {
        power: config.power,
        containers: config.containers,
        keys: config.keys && !config.apps.is_empty(),
        typing: config.keys && !config.typing.is_empty(),
        mouse: config.mouse && !config.apps.is_empty(),
        apps: config.apps,
        helpers,
        confirmation: Confirmation::default(),
    });
    // Every address goes through the guard, also ones that don't exist.
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/power/{action}", post(press_power))
        .route("/v1/containers", get(list_containers))
        .route("/v1/containers/check", post(check_for_updates))
        .route("/v1/containers/{name}/{action}", post(press_container))
        .route("/v1/apps", get(list_apps))
        .route("/v1/apps/{id}/open", post(open_app))
        .route("/v1/desktop/keys/{key}", post(press_key))
        .route("/v1/desktop/keys/{key}/{times}", post(press_key_often))
        .route("/v1/desktop/type", post(type_text))
        .route("/v1/desktop/windows/{direction}", post(other_window))
        .route("/v1/desktop/close", post(close_window))
        .route("/v1/desktop/mouse", post(use_mouse))
        .route("/trackpad", get(trackpad::page))
        .route("/trackpad/{file}", get(trackpad::file))
        .with_state(controls)
        .fallback(async || StatusCode::NOT_FOUND)
        .layer(middleware::from_fn_with_state(guard, check_caller))
}

/// Let a request through only from a listed address, with the right token.
async fn check_caller(
    State(guard): State<Arc<Guard>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let address = caller.ip().to_canonical();
    if !guard.allowed.contains(&address) {
        warn!("refused {address}: not on the allowed list");
        return Err(StatusCode::FORBIDDEN);
    }
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    if !token.is_some_and(|token| guard.secrets.accepts(token)) {
        warn!("refused {address}: wrong or missing token");
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(next.run(request).await)
}

async fn status() -> Result<Json<Status>, StatusCode> {
    system::status().map(Json).map_err(|error| {
        warn!("can't read the status: {error:#}");
        StatusCode::INTERNAL_SERVER_ERROR
    })
}

/// One press of sleep, restart or power off.
async fn press_power(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    UrlPath(action): UrlPath<Action>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !controls.power.contains(&action) {
        warn!("refused {address}: {action:?} is not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    let press =
        controls
            .confirmation
            .press(Wanted::Power(action), action.needs_second_press(), Instant::now());
    info!("{address} pressed {action:?}: {press:?}");
    if press == Press::Accepted {
        power::carry_out(action).await.map_err(|error| {
            warn!("{action:?} failed: {error:#}");
            StatusCode::BAD_GATEWAY
        })?;
    }
    Ok(Json(press))
}

/// The containers the Remote may control, and how they are doing.
async fn list_containers(State(controls): State<Arc<Controls>>) -> Result<Response, StatusCode> {
    if controls.containers.is_empty() {
        // The helper doesn't run when there is nothing for it to do.
        return Ok(Json::<[(); 0]>([]).into_response());
    }
    let list = containers::ask_list(&controls.helpers.containers)
        .await
        .map_err(|error| {
            warn!("can't list the containers: {error:#}");
            StatusCode::BAD_GATEWAY
        })?;
    Ok(([(header::CONTENT_TYPE, "application/json")], list).into_response())
}

/// Look for updates of the containers. Harmless, so one press is enough.
async fn check_for_updates(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !containers::may_update(&controls.containers) {
        warn!("refused {address}: updates are not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    info!("{address} asked to check for updates");
    containers::ask_to_check(&controls.helpers.containers)
        .await
        .map_err(|error| {
            warn!("can't check for updates: {error:#}");
            StatusCode::BAD_GATEWAY
        })?;
    Ok(Json(Press::Accepted))
}

/// One press of start, stop, restart or update for a container.
async fn press_container(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    UrlPath((name, action)): UrlPath<(String, ContainerAction)>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    let verb = action.name();
    if !controls
        .containers
        .get(&name)
        .is_some_and(|allowed| allowed.contains(&action))
    {
        // {name:?} because it can be anything: it must not be able to fake a line in the log.
        warn!("refused {address}: {verb} {name:?} is not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    let wanted = Wanted::Container(name.clone(), action);
    let press = controls
        .confirmation
        .press(wanted, action.needs_second_press(), Instant::now());
    info!("{address} pressed {verb} {name}: {press:?}");
    if press == Press::Accepted {
        containers::ask_for(&controls.helpers.containers, &name, action)
            .await
            .map_err(|error| {
                warn!("{verb} {name} failed: {error:#}");
                StatusCode::BAD_GATEWAY
            })?;
    }
    Ok(Json(press))
}

/// The apps the Remote may open, and which ones are open.
async fn list_apps(State(controls): State<Arc<Controls>>) -> Json<Desktop> {
    if controls.apps.is_empty() {
        return Json(Desktop::default());
    }
    Json(Desktop {
        can_press: controls.keys,
        can_type: controls.typing,
        can_point: controls.mouse,
        ..apps::ask_list(&controls.helpers.apps, &controls.apps).await
    })
}

/// Open an app, or bring it to the front. Harmless, so one press is enough.
async fn open_app(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !controls.apps.contains_key(&id) {
        warn!("refused {address}: {id:?} is not one of the apps in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    info!("{address} opens {id}");
    controls.on_the_desktop(Task::Open(id)).await
}

impl Controls {
    async fn on_the_desktop(&self, task: Task) -> Result<Json<Press>, StatusCode> {
        match apps::ask_for(&self.helpers.apps, task).await {
            Ok(Outcome::Done) => Ok(Json(Press::Accepted)),
            Ok(Outcome::NobodyThere) => Err(StatusCode::CONFLICT),
            Ok(Outcome::OtherInFront) => Err(StatusCode::PRECONDITION_FAILED),
            // The helper says in its own log what was wrong.
            Err(error) => {
                debug!("that didn't work on the desktop: {error:#}");
                Err(StatusCode::BAD_GATEWAY)
            }
        }
    }
}

async fn press_key(
    controls: State<Arc<Controls>>,
    caller: ConnectInfo<SocketAddr>,
    UrlPath(key): UrlPath<Key>,
) -> Result<Json<Press>, StatusCode> {
    press_key_often(controls, caller, UrlPath((key, 1))).await
}

/// Press a key in the app in front, more than once if its button is held.
async fn press_key_often(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    UrlPath((key, times)): UrlPath<(Key, u8)>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !controls.keys {
        warn!("refused {address}: keys are not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    info!("{address} presses {}", key.name());
    controls
        .on_the_desktop(Task::Press(key, times.clamp(1, MOST_TIMES)))
        .await
}

/// Type a text in the app in front.
async fn type_text(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    Json(Typed { text }): Json<Typed>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !controls.typing {
        warn!("refused {address}: typing is not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    if text.is_empty() || text.chars().count() > LONGEST_TEXT || text.contains(char::is_control) {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Never what: it can be anything, also a password.
    info!("{address} types something");
    controls.on_the_desktop(Task::Type(text)).await
}

/// Move the mouse, click or scroll.
async fn use_mouse(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    Json(steps): Json<Vec<Step>>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !controls.mouse {
        warn!("refused {address}: the mouse is not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    if steps.len() > MOST_STEPS || !steps.iter().all(|step| step.is_sane()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    // Not the moves: there are many a second.
    if steps.iter().any(|step| matches!(step, Step::Press(_))) {
        info!("{address} clicks");
    }
    controls.on_the_desktop(Task::Point(steps)).await
}

/// Go to the next or previous window of the app in front.
async fn other_window(
    State(controls): State<Arc<Controls>>,
    UrlPath(direction): UrlPath<Direction>,
) -> Result<Json<Press>, StatusCode> {
    if controls.apps.is_empty() {
        return Err(StatusCode::FORBIDDEN);
    }
    controls.on_the_desktop(Task::Window(direction)).await
}

/// Close the window in front, on the second press. If another app came in front in between, that
/// one needs two presses of its own.
async fn close_window(
    State(controls): State<Arc<Controls>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if controls.apps.is_empty() {
        return Err(StatusCode::FORBIDDEN);
    }
    let desktop = apps::ask_list(&controls.helpers.apps, &controls.apps).await;
    if !desktop.is_ready {
        return Err(StatusCode::CONFLICT);
    }
    let id = desktop.front.ok_or(StatusCode::PRECONDITION_FAILED)?;
    let press = controls
        .confirmation
        .press(Wanted::Close(id.clone()), true, Instant::now());
    info!("{address} closes a window of {id}: {press:?}");
    if press == Press::Accepted {
        return controls.on_the_desktop(Task::Close(id)).await;
    }
    Ok(Json(press))
}

async fn stop_on_signal(handle: Handle<SocketAddr>) {
    use tokio::signal::unix::{SignalKind, signal};
    let Ok(mut stop) = signal(SignalKind::terminate()) else {
        return;
    };
    tokio::select! {
        _ = stop.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    info!("stopping");
    handle.graceful_shutdown(Some(Duration::from_secs(3)));
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    use super::*;

    const REMOTE: [u8; 4] = [192, 168, 50, 20];

    async fn ask(caller: [u8; 4], path: &str, right_token: bool) -> (StatusCode, String) {
        send("GET", caller, path, right_token).await
    }

    /// Only restart is turned on, and one press of that does nothing yet.
    async fn send(method: &str, caller: [u8; 4], path: &str, right_token: bool) -> (StatusCode, String) {
        let nowhere = Helpers {
            containers: "/nonexistent".into(),
            apps: "/nonexistent".into(),
        };
        let (app, token) = agent(method, caller, path, nowhere);
        let token = if right_token { token } else { "wrong".to_owned() };
        request(app, method, caller, path, &token).await
    }

    fn agent(method: &str, caller: [u8; 4], path: &str, helpers: Helpers) -> (Router, String) {
        let name = format!(
            "server-{method}-{}-{}-{:?}",
            caller[3],
            path.replace('/', "-"),
            std::thread::current().id()
        );
        let (secrets, token) = crate::secrets::tests::temporary(&name);
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            allowed: vec![REMOTE.into()],
            power: vec![Action::Restart],
            containers: containers::tests::allowed(),
            desktop_user: None,
            apps: apps::tests::allowed(),
            keys: true,
            typing: vec!["My Game.desktop".to_owned()],
            mouse: true,
        };
        (router(config, secrets, helpers), token)
    }

    async fn request(
        app: Router,
        method: &str,
        caller: [u8; 4],
        path: &str,
        token: &str,
    ) -> (StatusCode, String) {
        request_with(app, method, caller, path, token, "").await
    }

    async fn request_with(
        app: Router,
        method: &str,
        caller: [u8; 4],
        path: &str,
        token: &str,
        body: &str,
    ) -> (StatusCode, String) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((caller, 5000))));
        let response = app.oneshot(request).await.unwrap();
        let status = response.status();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        (status, String::from_utf8(body.to_vec()).unwrap())
    }

    #[tokio::test]
    async fn a_paired_remote_gets_the_status() {
        let (code, body) = ask(REMOTE, "/v1/status", true).await;
        assert_eq!(code, StatusCode::OK);
        let status: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(status["uptime_seconds"].is_u64());
    }

    #[tokio::test]
    async fn a_wrong_token_is_refused() {
        assert_eq!(ask(REMOTE, "/v1/status", false).await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn an_unlisted_address_is_refused_even_with_the_token() {
        assert_eq!(
            ask([192, 168, 50, 99], "/v1/status", true).await.0,
            StatusCode::FORBIDDEN
        );
    }

    #[tokio::test]
    async fn unknown_paths_are_guarded_too() {
        assert_eq!(
            ask(REMOTE, "/v1/nothing", false).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(ask(REMOTE, "/v1/nothing", true).await.0, StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_first_press_of_restart_asks_for_another() {
        let (code, body) = send("POST", REMOTE, "/v1/power/restart", true).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(body, r#"{"result":"press-again","within_seconds":5}"#);
    }

    #[tokio::test]
    async fn power_is_refused_when_not_allowed() {
        assert_eq!(
            send("POST", REMOTE, "/v1/power/power-off", true).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            send("POST", REMOTE, "/v1/power/restart", false).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            send("POST", REMOTE, "/v1/power/explode", true).await.0,
            StatusCode::BAD_REQUEST
        );
        // Opening the address in a browser must never do anything
        assert_eq!(
            send("GET", REMOTE, "/v1/power/restart", true).await.0,
            StatusCode::METHOD_NOT_ALLOWED
        );
    }

    #[tokio::test]
    async fn containers_go_through_the_helper() {
        let (containers, calls) = containers::tests::start("server").await;
        let helpers = Helpers {
            containers,
            apps: "/nonexistent".into(),
        };
        let (app, token) = agent("any", REMOTE, "containers", helpers);
        let ask = async |method, path| request(app.clone(), method, REMOTE, path, &token).await;

        let (code, body) = ask("GET", "/v1/containers").await;
        assert_eq!(code, StatusCode::OK);
        assert!(body.contains("jellyfin") && !body.contains("radarr"), "{body}");

        let restart = "/v1/containers/adguardhome/restart";
        assert!(ask("POST", restart).await.1.contains("press-again"));
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(ask("POST", restart).await.1.contains("accepted"));
        // Starting one is harmless, so once is enough
        assert!(
            ask("POST", "/v1/containers/jellyfin/start")
                .await
                .1
                .contains("accepted")
        );
        for refused in [
            "/v1/containers/adguardhome/stop",
            "/v1/containers/radarr/start",
            "/v1/containers/..%2Fimages/start",
        ] {
            assert_eq!(ask("POST", refused).await.0, StatusCode::FORBIDDEN, "{refused}");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(*calls.lock().unwrap(), ["restart adguardhome", "start jellyfin"]);
    }

    #[tokio::test]
    async fn containers_need_the_token_too() {
        for path in ["/v1/containers", "/v1/containers/jellyfin/start", "/v1/apps"] {
            assert_eq!(ask(REMOTE, path, false).await.0, StatusCode::UNAUTHORIZED);
        }
    }

    #[tokio::test]
    async fn apps_go_through_the_helper() {
        let (apps, opened) = apps::tests::start("server").await;
        let helpers = Helpers {
            containers: "/nonexistent".into(),
            apps,
        };
        let (app, token) = agent("any", REMOTE, "apps", helpers);
        let ask = async |method, path| request(app.clone(), method, REMOTE, path, &token).await;

        assert_eq!(
            ask("POST", "/v1/apps/My%20Game.desktop/open").await.0,
            StatusCode::OK
        );
        assert_eq!(
            ask("POST", "/v1/apps/terminal.desktop/open").await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(*opened.lock().unwrap(), ["My Game.desktop"]);
        let (_, body) = ask("GET", "/v1/apps").await;
        assert!(
            body.starts_with(r#"{"is_ready":true,"apps":[{"id":"My Game.desktop","#),
            "{body}"
        );
    }

    #[tokio::test]
    async fn the_mouse_goes_through_the_helper() {
        let (apps, done) = apps::tests::start("server-mouse").await;
        let helpers = Helpers {
            containers: "/nonexistent".into(),
            apps,
        };
        let (app, token) = agent("any", REMOTE, "mouse", helpers);
        let ask =
            async |body| request_with(app.clone(), "POST", REMOTE, "/v1/desktop/mouse", &token, body).await;
        let click = r#"[{"move":[4,2.5]},{"press":"left"},"release"]"#;
        // On the desktop itself
        assert_eq!(ask(click).await.0, StatusCode::PRECONDITION_FAILED);
        let open = "/v1/apps/org.gnome.Nautilus.desktop/open";
        request(app.clone(), "POST", REMOTE, open, &token).await;
        assert_eq!(ask(click).await.0, StatusCode::OK);
        assert_eq!(done.lock().unwrap().len(), 3);
        for wrong in [
            r#"[{"move":[1e9,0]}]"#,
            &format!("[{}0]", "\"release\",".repeat(60)),
        ] {
            assert!(ask(wrong).await.0.is_client_error(), "{wrong}");
        }
        assert_eq!(
            send("POST", REMOTE, "/v1/desktop/mouse", false).await.0,
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn the_trackpad_needs_the_token_too() {
        let (code, page) = ask(REMOTE, "/trackpad", true).await;
        assert_eq!(code, StatusCode::OK);
        // Everything the page asks for is there
        for file in page.split('"').filter(|part| part.starts_with("trackpad/")) {
            assert_eq!(
                ask(REMOTE, &format!("/{file}"), true).await.0,
                StatusCode::OK,
                "{file}"
            );
        }
        assert_eq!(ask(REMOTE, "/trackpad", false).await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(
            ask(REMOTE, "/trackpad/agent.toml", true).await.0,
            StatusCode::NOT_FOUND
        );
    }

    #[tokio::test]
    async fn says_when_nobody_is_logged_in() {
        let (code, body) = ask(REMOTE, "/v1/apps", true).await;
        assert_eq!(code, StatusCode::OK);
        assert!(body.contains(r#""is_ready":false"#), "{body}");
        let open = "/v1/apps/org.gnome.Nautilus.desktop/open";
        assert_eq!(send("POST", REMOTE, open, true).await.0, StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn controls_the_app_in_front() {
        let (apps, done) = apps::tests::start("server-control").await;
        let helpers = Helpers {
            containers: "/nonexistent".into(),
            apps,
        };
        let (app, token) = agent("any", REMOTE, "control", helpers);
        let ask = async |path, body| request_with(app.clone(), "POST", REMOTE, path, &token, body).await;
        let hello = r#"{"text":"hello"}"#;

        assert_eq!(
            ask("/v1/desktop/keys/up", "").await.0,
            StatusCode::PRECONDITION_FAILED
        );
        ask("/v1/apps/org.gnome.Nautilus.desktop/open", "").await;
        assert_eq!(ask("/v1/desktop/keys/down/200", "").await.0, StatusCode::OK);
        assert_eq!(
            ask("/v1/desktop/keys/delete", "").await.0,
            StatusCode::BAD_REQUEST
        );
        // Not in this app
        assert_eq!(
            ask("/v1/desktop/type", hello).await.0,
            StatusCode::PRECONDITION_FAILED
        );
        assert!(ask("/v1/desktop/close", "").await.1.contains("press-again"));

        ask("/v1/apps/My%20Game.desktop/open", "").await;
        assert_eq!(ask("/v1/desktop/type", hello).await.0, StatusCode::OK);
        for wrong in [r#"{"text":""}"#, r#"{"text":"a\nb"}"#] {
            assert_eq!(ask("/v1/desktop/type", wrong).await.0, StatusCode::BAD_REQUEST);
        }
        // Another app is in front now, so the first press for the files doesn't count
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(ask("/v1/desktop/close", "").await.1.contains("press-again"));
        tokio::time::sleep(Duration::from_millis(450)).await;
        assert!(ask("/v1/desktop/close", "").await.1.contains("accepted"));
        let done = done.lock().unwrap();
        assert_eq!(done.iter().filter(|what| what.starts_with("down")).count(), 10);
        assert_eq!(
            done[11..],
            [
                "My Game.desktop",
                "'hello' in My Game.desktop",
                "close in My Game.desktop"
            ]
        );
    }
}
