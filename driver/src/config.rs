//! A PC as the driver stores it.

use serde::{Deserialize, Serialize};
use ucr_integration::config::DeviceConfig;

use crate::agent::ContainerAction;
use crate::beszel::{Hub, Kind};

/// The port the agent listens on, unless it was changed.
const PORT: u16 = 9180;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pc {
    /// Made from the PC's own name. The Remote remembers its buttons by it, so it never changes.
    pub id: String,
    /// The name shown on the Remote.
    pub name: String,
    pub address: String,
    pub token: String,
    pub fingerprint: String,
    /// Where to send the wake message.
    pub mac_addresses: Vec<String>,
    /// The containers the PC allowed when it was last set up.
    #[serde(default)]
    pub containers: Vec<PcContainer>,
    /// The apps the PC allowed then.
    #[serde(default)]
    pub apps: Vec<PcApp>,
    /// Whether the PC allowed pressing keys and typing then, so there are pages for it.
    #[serde(default)]
    pub can_press: bool,
    #[serde(default)]
    pub can_type: bool,
    /// Whether it allowed the mouse then, so there is a trackpad.
    #[serde(default)]
    pub can_point: bool,
    /// The same PC in Beszel, if it's followed there.
    #[serde(default)]
    pub beszel: Option<Beszel>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Beszel {
    pub hub: Hub,
    /// The PCs the hub had when it was last set up.
    pub systems: Vec<BeszelSystem>,
    /// The id of this one
    pub system: String,
    /// What was picked for the Remote.
    pub shown: Vec<Kind>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeszelSystem {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcApp {
    /// The name of the app's file on the PC
    pub id: String,
    pub name: String,
    /// Whether it was picked for the Remote.
    pub is_shown: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcContainer {
    pub name: String,
    pub actions: Vec<ContainerAction>,
    /// Whether it was picked for the Remote.
    pub is_shown: bool,
}

impl DeviceConfig for Pc {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }
}

/// "Fatty's PC" -> "fatty-s-pc"
pub fn id_from(hostname: &str) -> String {
    let dashed: String = hostname
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    dashed
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Add the port if there is none.
pub fn with_port(address: &str) -> String {
    let address = address.trim();
    if address.contains(':') {
        address.to_owned()
    } else {
        format!("{address}:{PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_an_id() {
        assert_eq!(id_from("Fatty's PC"), "fatty-s-pc");
        assert_eq!(id_from("media-server"), "media-server");
    }

    #[test]
    fn adds_the_port() {
        assert_eq!(with_port(" 192.168.50.10 "), "192.168.50.10:9180");
        assert_eq!(with_port("192.168.50.10:9999"), "192.168.50.10:9999");
    }
}
