//! The trackpad, as a Remote gets to see it. The PC itself doesn't have to be there.

use briareos_driver::config::Pc;
use serde_json::{Value, json};
use ucr_integration::config::{ConfigStore, DeviceStore};
use ucr_integration::{DriverMetadata, Integration};
use ucr_integration_testing::TestRemote;

/// The trackpad on the Remote, if there is one.
async fn trackpad(can_point: bool, can_press: bool) -> Option<Value> {
    let fingerprint = ["0f"; 32].join(":");
    let pc = json!({
        "id": "test-pc", "name": "Fatty's PC", "address": "127.0.0.1:9", "token": "secret",
        "fingerprint": fingerprint, "mac_addresses": [],
        "can_point": can_point, "can_press": can_press,
    });
    let pc: Pc = serde_json::from_value(pc).unwrap();
    let name = format!(
        "briareos-trackpad-{can_point}-{can_press}-{}.json",
        std::process::id()
    );
    let file = std::env::temp_dir().join(name);
    let pcs = DeviceStore::with(ConfigStore::at(&file)).await.unwrap();
    pcs.add_or_update(pc).await.unwrap();
    let metadata = DriverMetadata::from_json(include_str!("../driver.json"))
        .unwrap()
        .with_version("0.0.0");
    let integration = Integration::builder(metadata)
        .listen(([127, 0, 0, 1], 0))
        .mdns(false)
        .bind()
        .await
        .unwrap();
    let address = integration.local_addr();
    tokio::spawn(briareos_driver::follow(integration.handle(), pcs.clone()));
    tokio::spawn(integration.run_until(std::future::pending()));
    pcs.settled().await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let mut remote = TestRemote::connect(address).await.unwrap();
    let entities = remote.request("get_available_entities", None).await.unwrap();
    std::fs::remove_file(file).ok();
    let entities = entities["msg_data"]["available_entities"].as_array().unwrap();
    entities
        .iter()
        .find(|entity| entity["entity_type"] == "webview")
        .cloned()
}

#[tokio::test(flavor = "multi_thread")]
async fn is_only_there_if_the_pc_allows_it() {
    assert!(trackpad(false, true).await.is_none());
    let page = trackpad(true, true).await.unwrap();
    assert_eq!(page["entity_id"], "webview.test-pc.trackpad");
    let options = &page["options"];
    assert_eq!(options["url"], "https://127.0.0.1:9/trackpad?name=Fatty%27s%20PC");
    assert_eq!(options["auth"]["token"], "secret");
    assert_eq!(options["tls"]["certificate_sha256"], "0f".repeat(32));
    assert_eq!(options["buttons"]["BACK"]["key"], "Escape");
    // Without keys, Back has to do what it always does.
    let page = trackpad(true, false).await.unwrap();
    assert!(page["options"]["buttons"]["BACK"].is_null());
}
