//! Argus agent: answers a paired Remote over an encrypted connection.
//!
//! `argus-agent configure` asks what a Remote may do here, and saves it.
//! `argus-agent setup` makes the certificate and the secret token.
//! `argus-agent run` starts the server; systemd does this for you.
//! `argus-agent run-containers` starts the helper that talks to Docker; systemd does this too.

mod config;
mod configure;
mod confirm;
mod containers;
mod docker;
mod http;
mod power;
mod secrets;
mod server;
mod system;
mod wud;

use std::path::Path;

use anyhow::{Result, bail};

use crate::config::Config;
use crate::docker::Docker;
use crate::secrets::Secrets;
use crate::wud::{Login, Wud};

const CONFIG_FILE: &str = "/etc/argus/agent.toml";
/// The login of What's Up Docker. Only root can read it, so the agent can't.
const WUD_FILE: &str = "/etc/argus/wud.toml";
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
        Some("configure") => configure::run(Path::new(CONFIG_FILE), Path::new(WUD_FILE)).await,
        Some("setup") => setup(),
        Some("run") => run().await,
        Some("run-containers") => run_containers().await,
        _ => bail!("usage: argus-agent configure | setup | run | run-containers"),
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

async fn run_containers() -> Result<()> {
    let config = Config::load(Path::new(CONFIG_FILE))?;
    let wud = Login::load(Path::new(WUD_FILE))?.map(|login| Wud::new(&login));
    containers::serve(
        Path::new(containers::SOCKET),
        config.containers,
        Docker::default(),
        wud,
    )
    .await
}
