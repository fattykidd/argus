//! The settings in /etc/argus/agent.toml.

use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

#[derive(Debug, Deserialize)]
// A misspelled setting is an error, not something to ignore silently.
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The address and port to listen on.
    pub listen: SocketAddr,
    /// The only addresses that get an answer. An empty list means nobody does.
    pub allowed: Vec<IpAddr>,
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
    }

    #[test]
    fn rejects_a_misspelled_setting() {
        assert!(toml::from_str::<Config>("listen = \"0.0.0.0:1\"\nallowed = []\nalowed = []").is_err());
    }
}
