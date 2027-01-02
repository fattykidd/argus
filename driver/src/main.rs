//! Starts the driver. The Remote does this when it's installed there.

use briareos_driver::config::Pc;
use briareos_driver::setup::PcSetup;
use tracing::info;
use ucr_integration::config::DeviceStore;
use ucr_integration::setup::DeviceSetupFlow;
use ucr_integration::{DriverMetadata, Integration, ShutdownSignal};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let log = ucr_integration::logging::init();
    let signal = ShutdownSignal::new();

    let pcs = DeviceStore::<Pc>::open("pcs.json").await?;
    let flow = DeviceSetupFlow::new(PcSetup::new(pcs.clone()), pcs.clone())
        .without_address_entry()
        .with_log_level(log);

    let metadata =
        DriverMetadata::from_json(include_str!("../driver.json"))?.with_version(env!("CARGO_PKG_VERSION"));
    let integration = Integration::builder(metadata).setup(flow).bind().await?;
    info!("listening on {}", integration.local_addr());

    tokio::spawn(briareos_driver::follow(integration.handle(), pcs));
    integration.run_until(signal).await?;
    Ok(())
}
