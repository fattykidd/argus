//! The web server: who gets in, and what they can ask for.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use tracing::{info, warn};

use crate::config::Config;
use crate::power::{self, Action, Confirmation, Press};
use crate::secrets::Secrets;
use crate::system::{self, Status};

struct Guard {
    allowed: Vec<IpAddr>,
    secrets: Secrets,
}

struct Power {
    allowed: Vec<Action>,
    confirmation: Confirmation,
}

pub async fn serve(config: Config, secrets: Secrets) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let tls = RustlsConfig::from_pem_file(&secrets.certificate, &secrets.key).await?;
    let listen = config.listen;
    let app = router(config, secrets);

    let handle = Handle::new();
    tokio::spawn(stop_on_signal(handle.clone()));

    info!("listening on {listen}");
    axum_server::bind_rustls(listen, tls)
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

fn router(config: Config, secrets: Secrets) -> Router {
    let guard = Arc::new(Guard {
        allowed: config.allowed,
        secrets,
    });
    let power = Arc::new(Power {
        allowed: config.power,
        confirmation: Confirmation::default(),
    });
    // Every address goes through the guard, also ones that don't exist.
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/power/{action}", post(press_power))
        .with_state(power)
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
    State(power): State<Arc<Power>>,
    ConnectInfo(caller): ConnectInfo<SocketAddr>,
    Path(action): Path<Action>,
) -> Result<Json<Press>, StatusCode> {
    let address = caller.ip().to_canonical();
    if !power.allowed.contains(&action) {
        warn!("refused {address}: {action:?} is not turned on in the settings");
        return Err(StatusCode::FORBIDDEN);
    }
    let press = power.confirmation.press(action, Instant::now());
    info!("{address} pressed {action:?}: {press:?}");
    if press == Press::Accepted {
        power::carry_out(action).await.map_err(|error| {
            warn!("{action:?} failed: {error:#}");
            StatusCode::BAD_GATEWAY
        })?;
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
        let name = format!(
            "server-{method}-{}-{}-{right_token}",
            caller[3],
            path.replace('/', "-")
        );
        let (secrets, token) = crate::secrets::tests::temporary(&name);
        let token = if right_token { token } else { "wrong".to_owned() };
        let config = Config {
            listen: ([127, 0, 0, 1], 0).into(),
            allowed: vec![REMOTE.into()],
            power: vec![Action::Restart],
        };
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((caller, 5000))));
        let response = router(config, secrets).oneshot(request).await.unwrap();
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
}
