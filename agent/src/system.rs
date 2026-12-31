//! What the agent knows about the PC it runs on.

use anyhow::{Context, Result};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Status {
    pub name: String,
    pub uptime_seconds: u64,
    pub agent_version: &'static str,
}

pub fn status() -> Result<Status> {
    let uptime = std::fs::read_to_string("/proc/uptime")?;
    Ok(Status {
        name: hostname()?,
        uptime_seconds: parse_uptime(&uptime)?,
        agent_version: env!("CARGO_PKG_VERSION"),
    })
}

pub fn hostname() -> Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/hostname")?
        .trim()
        .to_owned())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_uptime() {
        assert_eq!(parse_uptime("25212.53 190011.02\n").unwrap(), 25212);
        assert!(parse_uptime("").is_err());
    }
}
