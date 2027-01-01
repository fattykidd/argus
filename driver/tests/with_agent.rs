//! The whole way: a pretend Remote, this driver, and a real agent.
//!
//! Needs a running agent that allows only restart, so that nothing gets turned off, and the
//! containers jellyfin (everything) and one more. The test restarts and updates jellyfin, so use
//! a pretend Docker and WUD, where a check finds an update for jellyfin:
//!
//!   ARGUS_TOKEN=... ARGUS_FINGERPRINT=... cargo test -p argus-driver -- --ignored

use argus_driver::config::Pc;
use argus_driver::setup::PcSetup;
use serde_json::{Value, json};
use ucr_integration::config::{ConfigStore, DeviceStore};
use ucr_integration::setup::{DeviceSetup, InputValues, SetupScript};
use ucr_integration::{DriverMetadata, Integration};
use ucr_integration_testing::TestRemote;

const ADDRESS: &str = "127.0.0.1";

fn details() -> (String, String) {
    let read = |name| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    (read("ARGUS_TOKEN"), read("ARGUS_FINGERPRINT"))
}

fn page(token: &str, fingerprint: &str) -> [(&'static str, String); 3] {
    [
        ("address", ADDRESS.to_owned()),
        ("token", token.to_owned()),
        ("fingerprint", fingerprint.to_owned()),
    ]
}

/// Go through the setup page, with mistakes first.
async fn pair() -> Pc {
    let (token, fingerprint) = details();
    let script = SetupScript::new()
        .answer("connection", page(&token, "not a fingerprint"))
        .answer("connection", page(&token, &"0f".repeat(32)))
        .answer("connection", page("wrong", &fingerprint))
        .answer("connection", page(&token, &fingerprint));
    let pc = PcSetup.pair(&mut script.ui(), ()).await.unwrap();

    let shown = script.shown();
    let errors: Vec<_> = shown
        .iter()
        .map(|page| page.error().unwrap_or_default().to_owned())
        .collect();
    assert!(errors[1].starts_with("That isn't a fingerprint"), "{errors:?}");
    assert!(errors[2].contains("fingerprint is a different one"), "{errors:?}");
    assert!(errors[3].contains("refused the token"), "{errors:?}");

    // The next page lists the containers the PC allows. Pick one of the two.
    assert!(pc.containers.iter().all(|container| !container.is_shown));
    let picked = InputValues::from_iter([("container.jellyfin".to_owned(), "true".to_owned())]);
    PcSetup.apply_settings("containers", pc, &picked).await.unwrap()
}

async fn press(remote: &mut TestRemote, entity: &str, command: &str) -> Value {
    let command = json!({ "entity_id": entity, "cmd_id": command });
    remote.request("entity_command", Some(command)).await.unwrap()["code"].clone()
}

/// Wait for the status line to start with a text.
async fn expect_status(remote: &mut TestRemote, text: &str) {
    for _ in 0..20 {
        let change = remote.expect_event("entity_change").await.unwrap();
        let value = &change["msg_data"]["attributes"]["value"];
        if value.as_str().is_some_and(|value| value.starts_with(text)) {
            return;
        }
    }
    panic!("the status never said {text:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running agent"]
async fn a_remote_controls_a_pc() {
    let mut pc = pair().await;
    "test-pc".clone_into(&mut pc.id);

    let file = std::env::temp_dir().join(format!("argus-pcs-{}.json", std::process::id()));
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
    tokio::spawn(argus_driver::follow(integration.handle(), pcs.clone()));
    tokio::spawn(integration.run_until(std::future::pending()));
    pcs.settled().await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let mut remote = TestRemote::connect(address).await.unwrap();
    let entities = remote.request("get_available_entities", None).await.unwrap();
    let mut ids: Vec<_> = entities["msg_data"]["available_entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entity| entity["entity_id"].as_str().unwrap().to_owned())
        .collect();
    ids.sort();
    assert_eq!(
        ids,
        [
            "button.test-pc.check-for-updates",
            "button.test-pc.container.jellyfin.restart",
            "button.test-pc.container.jellyfin.start",
            "button.test-pc.container.jellyfin.stop",
            "button.test-pc.container.jellyfin.update",
            "button.test-pc.power-off",
            "button.test-pc.power-on",
            "button.test-pc.restart",
            "button.test-pc.sleep",
            "sensor.test-pc.container.jellyfin",
            "sensor.test-pc.status",
            "sensor.test-pc.updates",
            "switch.test-pc.power",
        ]
    );

    remote
        .request("subscribe_events", Some(json!({ "entity_ids": ids })))
        .await
        .unwrap();
    let states = remote.request("get_entity_states", None).await.unwrap();
    let button = states["msg_data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|state| state["entity_id"] == ids[0])
        .unwrap();
    assert_eq!(button["attributes"]["state"], "AVAILABLE");

    // One press asks for another, and is forgotten after 5 seconds.
    assert_eq!(press(&mut remote, "button.test-pc.restart", "push").await, 200);
    expect_status(&mut remote, "Press again to restart ").await;
    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
    expect_status(&mut remote, "On, up").await;

    // A container: the same, and then it says what happens until it's done.
    let restart = "button.test-pc.container.jellyfin.restart";
    assert_eq!(press(&mut remote, restart, "push").await, 200);
    expect_status(&mut remote, "Press again to restart jellyfin").await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(press(&mut remote, restart, "push").await, 200);
    expect_status(&mut remote, "Restarting").await;
    expect_status(&mut remote, "Running, 1 second").await;

    // Look for updates, then install the one there is.
    assert_eq!(
        press(&mut remote, "button.test-pc.check-for-updates", "push").await,
        200
    );
    expect_status(&mut remote, "Checking").await;
    expect_status(&mut remote, "1 update ready").await;
    let update = "button.test-pc.container.jellyfin.update";
    assert_eq!(press(&mut remote, update, "push").await, 200);
    expect_status(&mut remote, "Press again to update jellyfin").await;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(press(&mut remote, update, "push").await, 200);
    expect_status(&mut remote, "Updating").await;
    expect_status(&mut remote, "Up to date").await;

    // Turned off in the agent's settings
    assert_eq!(press(&mut remote, "button.test-pc.sleep", "push").await, 503);
    assert_eq!(press(&mut remote, "switch.test-pc.power", "off").await, 503);
    // Harmless on a PC that is on
    assert_eq!(press(&mut remote, "switch.test-pc.power", "on").await, 200);
    std::fs::remove_file(file).ok();
}
