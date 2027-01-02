//! What the agent knows about the PC it runs on.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Status {
    pub name: String,
    pub uptime_seconds: u64,
    /// The addresses of the wired network ports, which the Remote wakes the PC with.
    pub mac_addresses: Vec<String>,
    pub agent_version: &'static str,
}

pub fn status() -> Result<Status> {
    let uptime = fs::read_to_string("/proc/uptime")?;
    Ok(Status {
        name: hostname()?,
        uptime_seconds: parse_uptime(&uptime)?,
        mac_addresses: wired_ports(Path::new("/sys/class/net")),
        agent_version: env!("CARGO_PKG_VERSION"),
    })
}

pub fn hostname() -> Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/hostname")?.trim().to_owned())
}

/// The first number in /proc/uptime is the seconds since the PC started.
fn parse_uptime(text: &str) -> Result<u64> {
    let seconds: f64 = text
        .split_whitespace()
        .next()
        .context("/proc/uptime is empty")?
        .parse()?;
    Ok(seconds as u64)
}

/// Real, wired ports that are in use: no bridges, containers or Wi-Fi.
fn wired_ports(network: &Path) -> Vec<String> {
    let Ok(ports) = fs::read_dir(network) else {
        return Vec::new();
    };
    let mut addresses: Vec<String> = ports
        .flatten()
        .map(|port| port.path())
        .filter(|port| port.join("device").exists() && !port.join("wireless").exists())
        .filter(|port| fs::read_to_string(port.join("operstate")).is_ok_and(|state| state.trim() == "up"))
        .filter_map(|port| fs::read_to_string(port.join("address")).ok())
        .map(|address| address.trim().to_owned())
        .collect();
    addresses.sort();
    addresses
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_only_the_wired_port_in_use() {
        let network = std::env::temp_dir().join(format!("briareos-net-{}", std::process::id()));
        for (port, is_real, is_wireless, state) in [
            ("enp9s0", true, false, "up"),
            ("enp10s0", true, false, "down"),
            ("wlp3s0", true, true, "up"),
            ("bridge0", false, false, "up"),
        ] {
            let port = network.join(port);
            fs::create_dir_all(&port).unwrap();
            fs::write(port.join("address"), "04:42:1a:00:00:01\n").unwrap();
            fs::write(port.join("operstate"), format!("{state}\n")).unwrap();
            if is_real {
                fs::create_dir_all(port.join("device")).unwrap();
            }
            if is_wireless {
                fs::create_dir_all(port.join("wireless")).unwrap();
            }
        }
        assert_eq!(wired_ports(&network), ["04:42:1a:00:00:01"]);
    }

    #[test]
    fn reads_the_uptime() {
        assert_eq!(parse_uptime("25212.53 190011.02\n").unwrap(), 25212);
        assert!(parse_uptime("").is_err());
    }
}
