//! The web server: who gets in, and what they can ask for.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::get;
use axum::{Json, Router};
use axum_server::Handle;
use axum_server::tls_rustls::RustlsConfig;
use tracing::{info, warn};

use crate::config::Config;
use crate::secrets::Secrets;
use crate::system::{self, Status};

struct Guard {
    allowed: Vec<IpAddr>,
    secrets: Secrets,
}

pub async fn serve(config: Config, secrets: Secrets) -> Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let tls = RustlsConfig::from_pem_file(&secrets.certificate, &secrets.key).await?;
    let app = router(config.allowed, secrets);

    let handle = Handle::new();
    tokio::spawn(stop_on_signal(handle.clone()));

    info!("listening on {}", config.listen);
    axum_server::bind_rustls(config.listen, tls)
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<SocketAddr>())
        .await?;
    Ok(())
}

fn router(allowed: Vec<IpAddr>, secrets: Secrets) -> Router {
    let guard = Arc::new(Guard { allowed, secrets });
    // Every address goes through the guard, also ones that don't exist.
    Router::new()
        .route("/v1/status", get(status))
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
        let name = format!("server-{}-{}-{right_token}", caller[3], path.len());
        let (secrets, token) = crate::secrets::tests::temporary(&name);
        let token = if right_token { token } else { "wrong".to_owned() };
        let mut request = Request::get(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::empty())
            .unwrap();
        request
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from((caller, 5000))));
        let response = router(vec![REMOTE.into()], secrets)
            .oneshot(request)
            .await
            .unwrap();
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
}
