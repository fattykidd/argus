//! Sends requests to other services on this PC.

use std::net::SocketAddr;
use std::path::Path;

use anyhow::{Context, Result};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode, header};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, UnixStream};

type Answer = (StatusCode, Bytes);

/// To a service that listens on a file, such as Docker.
pub async fn send_to_file(socket: &Path, method: Method, path: &str) -> Result<Answer> {
    let stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("can't reach {}", socket.display()))?;
    send(stream, method, path, None, String::new()).await
}

/// The same, with a text to go along.
pub async fn send_text_to_file(socket: &Path, path: &str, text: String) -> Result<Answer> {
    let stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("can't reach {}", socket.display()))?;
    send(stream, Method::POST, path, None, text).await
}

/// To a service that listens on a port. `login` is the whole Authorization header.
pub async fn send_to_port(address: SocketAddr, method: Method, path: &str, login: &str) -> Result<Answer> {
    let stream = TcpStream::connect(address)
        .await
        .with_context(|| format!("can't reach {address}"))?;
    send(stream, method, path, Some(login), String::new()).await
}

async fn send(
    stream: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    method: Method,
    path: &str,
    login: Option<&str>,
    text: String,
) -> Result<Answer> {
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
    tokio::spawn(connection);

    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    if let Some(login) = login {
        request = request.header(header::AUTHORIZATION, login);
    }
    let response = sender
        .send_request(request.body(Full::<Bytes>::from(text))?)
        .await?;
    let status = response.status();
    Ok((status, response.into_body().collect().await?.to_bytes()))
}

/// A text as one part of a path, whatever is in it.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}
