//! Argus agent: answers a paired Remote over an encrypted connection.
//!
//! `argus-agent configure` asks what a Remote may do here, and saves it.
//! `argus-agent setup` makes the certificate and the secret token.
//! `argus-agent run` starts the server; systemd does this for you.
//! `argus-agent run-containers` starts the helper that talks to Docker; systemd does this too.
//! `argus-agent run-apps` starts the helper that opens apps, as the person who is logged in.

mod apps;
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

use anyhow::{Context, Result, bail};

use crate::apps::{Rules, Shell};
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
        Some("run-apps") => run_apps().await,
        _ => bail!("usage: argus-agent configure | setup | run | run-containers | run-apps"),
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

async fn run_apps() -> Result<()> {
    let config = Config::load(Path::new(CONFIG_FILE))?;
    let desktops = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let shell = Shell::find(&desktops).await?;
    let home = std::env::var("HOME").context("nobody's home")?;
    let terminals: Vec<String> = apps::installed(Path::new(&home))
        .into_iter()
        .filter(|app| app.is_terminal)
        .map(|app| app.id)
        .collect();
    let rules = Rules::new(config.apps, config.keys, &config.typing, &terminals);
    apps::serve(Path::new(apps::SOCKET), rules, shell).await
}
