//! The settings in /etc/briareos/agent.toml. `briareos-agent configure` writes them.

use std::fmt::Write as _;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::apps::Apps;
use crate::containers::Allowed;
use crate::docker::is_name;
use crate::power::Action;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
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
    /// The containers it may control, and how. No others.
    #[serde(default)]
    pub containers: Allowed,
    /// The person whose desktop the apps open on.
    pub desktop_user: Option<String>,
    /// Whether it may press arrows, Enter and the like in the apps below.
    #[serde(default)]
    pub keys: bool,
    /// The apps it may type in.
    #[serde(default)]
    pub typing: Vec<String>,
    /// Whether it may move the mouse, and click in the apps below.
    #[serde(default)]
    pub mouse: bool,
    /// The apps it may open there, by the name of their file. No others.
    #[serde(default)]
    pub apps: Apps,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("can't read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("mistake in {}", path.display()))
    }

    fn parse(text: &str) -> Result<Self> {
        let config: Self = toml::from_str(text)?;
        if let Some(name) = config.containers.keys().find(|name| !is_name(name)) {
            bail!("{name:?} can't be the name of a container");
        }
        Ok(config)
    }

    /// Save the settings, and keep the old ones next to them.
    pub fn save(&self, path: &Path) -> Result<()> {
        if path.exists() {
            std::fs::copy(path, path.with_extension("toml.bak"))?;
        }
        // Written in full first, so a power cut can't leave half a file.
        let new = path.with_extension("toml.new");
        std::fs::write(&new, self.to_toml()?)?;
        std::fs::rename(&new, path)?;
        Ok(())
    }

    fn to_toml(&self) -> Result<String> {
        let mut text = format!(
            "# Settings for the Briareos agent. The easy way to change them:\n\
             #   sudo /usr/local/bin/briareos-agent configure\n\
             # After a change by hand: sudo systemctl restart briareos-agent briareos-containers\n\
             \n\
             # The address and port to listen on.\n\
             listen = {}\n\
             \n\
             # The only addresses that get an answer.\n\
             allowed = {}\n\
             \n\
             # What they may do with this PC's power: \"sleep\", \"restart\", \"power-off\".\n\
             power = {}\n",
            value(&self.listen)?,
            value(&self.allowed)?,
            value(&self.power)?,
        );
        if let Some(user) = &self.desktop_user {
            write!(
                text,
                "\n# Whose desktop the apps open on.\ndesktop_user = {}\n",
                value(user)?
            )?;
            write!(
                text,
                "\n# Whether they may press arrows, Enter and the like in those apps, and in which they may type.\n\
                 # Never in a terminal, whatever it says here.\nkeys = {}\ntyping = {}\n",
                self.keys,
                value(&self.typing)?
            )?;
            write!(
                text,
                "\n# Whether they may move the mouse, and click in those apps. Not in a terminal either.\nmouse = {}\n",
                self.mouse
            )?;
        }
        if !self.containers.is_empty() {
            text += "\n# The containers they may control: \"start\", \"stop\", \"restart\", \"update\". No others.\n[containers]\n";
            for (name, actions) in &self.containers {
                writeln!(text, "{} = {}", value(name)?, value(actions)?)?;
            }
        }
        if !self.apps.is_empty() {
            text +=
                "\n# The apps they may open: the name of its file, and what to call it. No others.\n[apps]\n";
            for (id, name) in &self.apps {
                writeln!(text, "{} = {}", value(id)?, value(name)?)?;
            }
        }
        // Never save something that can't be read back.
        if Self::parse(&text)? != *self {
            bail!("the settings can't be written down");
        }
        Ok(text)
    }
}

fn value(value: &impl Serialize) -> Result<String> {
    Ok(toml::Value::try_from(value)?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docker::ContainerAction;

    #[test]
    fn reads_the_example_file() {
        let config = Config::parse(include_str!("../packaging/agent.toml")).unwrap();
        assert_eq!(config.listen.port(), 9180);
        assert!(config.power.is_empty());
        assert!(config.containers.is_empty() && config.apps.is_empty());
    }

    #[test]
    fn reads_what_is_allowed() {
        let config = Config::parse(
            r#"
            listen = "0.0.0.0:9180"
            allowed = []
            power = ["sleep", "restart", "power-off"]
            [containers]
            adguardhome = ["restart"]
        "#,
        )
        .unwrap();
        assert_eq!(config.power, [Action::Sleep, Action::Restart, Action::PowerOff]);
        assert_eq!(config.containers["adguardhome"], [ContainerAction::Restart]);
    }

    #[test]
    fn rejects_mistakes() {
        for mistake in [
            "alowed = []",
            "power = [\"explode\"]",
            "[containers]\n\"../x\" = []",
        ] {
            let text = format!("listen = \"0.0.0.0:1\"\nallowed = []\n{mistake}");
            assert!(Config::parse(&text).is_err(), "{mistake}");
        }
    }

    #[test]
    fn saves_and_keeps_the_old_settings() {
        let path = std::env::temp_dir().join(format!("briareos-config-{}.toml", std::process::id()));
        std::fs::write(&path, include_str!("../packaging/agent.toml")).unwrap();
        let mut config = Config::load(&path).unwrap();
        config.allowed.push([192, 168, 50, 20].into());
        config.power = vec![Action::Restart, Action::PowerOff];
        config
            .containers
            .insert("uc-intg.hyperion_1".to_owned(), ContainerAction::BASIC.to_vec());
        config.desktop_user = Some("me".to_owned());
        config.apps = crate::apps::tests::allowed();
        config.keys = true;
        config.typing = vec!["My Game.desktop".to_owned()];
        config.mouse = true;
        config.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), config);
        let old = std::fs::read_to_string(path.with_extension("toml.bak")).unwrap();
        assert_eq!(old, include_str!("../packaging/agent.toml"));
    }
}
