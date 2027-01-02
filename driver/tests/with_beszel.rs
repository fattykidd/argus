//! A pretend Remote, this driver, and a real Beszel hub with a PC in it that is up.
//!
//! The account has the role readonly. Beszel allows ten logins a minute, so don't hurry. Without an
//! address of something with a certificate of its own, the message about that isn't tried:
//!
//!   BESZEL_ADDRESS=... BESZEL_EMAIL=... BESZEL_PASSWORD=... cargo test -p briareos-driver -- --ignored

use briareos_driver::config::Pc;
use briareos_driver::setup::PcSetup;
use serde_json::json;
use ucr_integration::config::{ConfigStore, DeviceStore};
use ucr_integration::setup::{DeviceSetup, InputValues};
use ucr_integration::{DriverMetadata, Integration};
use ucr_integration_testing::TestRemote;

fn read(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("set {name}"))
}

/// The page about Beszel, filled in.
fn page(address: &str, password: &str) -> InputValues {
    InputValues::from_iter([
        ("beszel-address".to_owned(), address.to_owned()),
        ("beszel-email".to_owned(), read("BESZEL_EMAIL")),
        ("beszel-password".to_owned(), password.to_owned()),
    ])
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Beszel hub"]
async fn a_remote_shows_what_beszel_knows() {
    let (address, password) = (read("BESZEL_ADDRESS"), read("BESZEL_PASSWORD"));
    let file = std::env::temp_dir().join(format!("briareos-beszel-{}.json", std::process::id()));
    let pcs = DeviceStore::with(ConfigStore::at(&file)).await.unwrap();
    let setup = PcSetup::new(pcs.clone());
    // As an older version stored it. Nothing listens there, so the PC itself is "Off".
    let old = json!({
        "id": "test-pc", "name": "Server", "address": "127.0.0.1:9", "token": "",
        "fingerprint": "0f".repeat(32), "mac_addresses": [],
    });
    let pc: Pc = serde_json::from_value(old).unwrap();

    for (address, password, problem) in [
        (address.as_str(), "wrong", "refused the email or the password"),
        ("127.0.0.1:9", password.as_str(), "No answer"),
    ] {
        let error = setup
            .apply_settings("beszel", pc.clone(), &page(address, password))
            .await
            .unwrap_err();
        assert!(format!("{error:?}").contains(problem), "{error:?}");
    }
    let without = setup
        .apply_settings("beszel", pc.clone(), &page(" ", ""))
        .await
        .unwrap();
    assert_eq!(without.beszel, None);

    let pc = setup
        .apply_settings("beszel", pc, &page(&address, &password))
        .await
        .unwrap();
    let beszel = pc.beszel.clone().unwrap();
    assert!(!beszel.shown.is_empty());
    let picked = InputValues::from_iter([
        ("system".to_owned(), beszel.system),
        ("readings.processor".to_owned(), "true".to_owned()),
        ("readings.fullest-drive".to_owned(), "true".to_owned()),
        ("readings.graphics-card".to_owned(), "true".to_owned()),
    ]);
    let pc = setup.apply_settings("readings", pc, &picked).await.unwrap();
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
    let ids = ["processor", "graphics-card", "fullest-drive"].map(|id| format!("sensor.test-pc.beszel.{id}"));
    remote
        .request("subscribe_events", Some(json!({ "entity_ids": ids })))
        .await
        .unwrap();
    for (id, end) in ids.iter().zip([" %", "", " % full"]) {
        let change = remote.expect_event("entity_change").await.unwrap();
        assert_eq!(change["msg_data"]["entity_id"], **id, "{change}");
        let value = change["msg_data"]["attributes"]["value"].as_str().unwrap();
        println!("{id}: {value}");
        assert!(value.ends_with(end), "{value}");
    }
    std::fs::remove_file(file).ok();
}
