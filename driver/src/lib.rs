//! Briareos driver: Linux PCs on an Unfolded Circle Remote.

pub mod agent;
mod apps;
pub mod beszel;
pub mod config;
mod containers;
mod display;
mod pc;
pub mod pin;
pub mod setup;
mod trackpad;
mod wake;

use std::collections::HashMap;

use tracing::{info, warn};
use ucr_integration::config::{DeviceChange, DeviceStore};
use ucr_integration::{DeviceHandle, IntegrationHandle};

use crate::config::Pc;

/// Keep the PCs on the Remote the same as the stored ones.
pub async fn follow(handle: IntegrationHandle, pcs: DeviceStore<Pc>) {
    let mut devices: HashMap<String, DeviceHandle> = HashMap::new();
    let mut changes = pcs.changes();
    // First the PCs that are stored, then what a setup changes.
    while let Some(change) = changes.next().await {
        let (old, new) = match change {
            DeviceChange::Added(pc) => (None, Some(pc)),
            DeviceChange::Updated { old, new } => (Some(old), Some(new)),
            DeviceChange::Removed(pc) => (Some(pc), None),
            _ => continue,
        };
        if let Some(device) = old.and_then(|pc| devices.remove(&pc.id)) {
            device.remove().await.ok();
        }
        if let Some(pc) = new {
            let (id, name) = (pc.id.clone(), pc.name.clone());
            match pc::add(&handle, pc).await {
                Ok(device) => {
                    info!("added {name}");
                    devices.insert(id, device);
                }
                Err(error) => warn!("can't add {name}: {error}"),
            }
        }
    }
}
