//! The settings in /etc/argus/agent.toml.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::power::Action;

#[derive(Debug, Deserialize)]
// A misspelled setting is an error, not something to ignore silently.
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The address and port to listen on.
    pub listen: SocketAddr,
    /// The only addresses that get an answer. An empty list means nobody does.
    pub allowed: Vec<IpAddr>,
    /// What a paired Remote may do. Nothing, unless it's listed.
    #[serde(default)]
    pub power: Vec<Action>,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("mistake in {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_example_file() {
        let config: Config = toml::from_str(include_str!("../packaging/agent.toml")).unwrap();
        assert_eq!(config.listen.port(), 9180);
        assert!(config.power.is_empty());
    }

    #[test]
    fn reads_the_power_actions() {
        let text = r#"
            listen = "0.0.0.0:9180"
            allowed = []
            power = ["sleep", "restart", "power-off"]
        "#;
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.power, [Action::Sleep, Action::Restart, Action::PowerOff]);
    }

    #[test]
    fn rejects_a_misspelled_setting() {
        assert!(toml::from_str::<Config>("listen = \"0.0.0.0:1\"\nallowed = []\nalowed = []").is_err());
    }
}
