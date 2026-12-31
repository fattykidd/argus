//! Argus agent: answers a paired Remote over an encrypted connection.
//!
//! `argus-agent setup` makes the certificate and the secret token.
//! `argus-agent run` starts the server; systemd does this for you.

mod config;
mod power;
mod secrets;
mod server;
mod system;

use std::path::Path;

use anyhow::{Result, bail};

use crate::config::Config;
use crate::secrets::Secrets;

const CONFIG_FILE: &str = "/etc/argus/agent.toml";
const STATE_DIR: &str = "/var/lib/argus";

#[tokio::main]
async fn main() -> Result<()> {
    // systemd adds the time itself, so leave it out here.
    tracing_subscriber::fmt()
        .without_time()
        .with_target(false)
        .with_ansi(false)
        .init();

    match std::env::args().nth(1).as_deref() {
        Some("setup") => setup(),
        Some("run") => run().await,
        _ => bail!("usage: argus-agent setup | run"),
    }
}

/// Make a new certificate and token, and show what the Remote needs to pair.
fn setup() -> Result<()> {
    let (token, fingerprint) = Secrets::create(Path::new(STATE_DIR))?;
    println!("Pairing details for {}", system::hostname()?);
    println!("  Token:       {token}");
    println!("  Fingerprint: {fingerprint}");
    println!("The token is not saved anywhere, so copy it now.");
    Ok(())
}

async fn run() -> Result<()> {
    let config = Config::load(Path::new(CONFIG_FILE))?;
    let secrets = Secrets::load(Path::new(STATE_DIR))?;
    server::serve(config, secrets).await
}
