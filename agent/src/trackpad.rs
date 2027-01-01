//! The trackpad: a page that the Remote shows, and that sends back what a finger does on it.
//!
//! The Remote sends the token along with the page and with every request the page makes, so the
//! page itself never gets to see it.

use axum::extract::Path;
use axum::http::{HeaderName, StatusCode, header};

/// Only what comes from this agent, and nothing written into the page itself.
const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; \
                      base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

type File = ([(HeaderName, &'static str); 3], &'static str);

pub async fn page() -> File {
    send("text/html; charset=utf-8", include_str!("trackpad/page.html"))
}

pub async fn file(Path(name): Path<String>) -> Result<File, StatusCode> {
    match name.as_str() {
        "page.css" => Ok(send("text/css", include_str!("trackpad/page.css"))),
        "page.js" => Ok(send("text/javascript", include_str!("trackpad/page.js"))),
        _ => Err(StatusCode::NOT_FOUND),
    }
}

fn send(kind: &'static str, text: &'static str) -> File {
    let headers = [
        (header::CONTENT_TYPE, kind),
        (header::CONTENT_SECURITY_POLICY, POLICY),
        // After an update of the agent, the Remote has to show the new page.
        (header::CACHE_CONTROL, "no-store"),
    ];
    (headers, text)
}
