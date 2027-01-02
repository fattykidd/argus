//! The whole way: a pretend Remote, this driver, and a real agent.
//!
//! Needs a running agent that allows only restart, so that nothing gets turned off, and the
//! containers jellyfin (everything) and one more. The test restarts and updates jellyfin, so use
//! a pretend Docker and WUD, where a check finds an update for jellyfin:
//!
//!   BRIAREOS_TOKEN=... BRIAREOS_FINGERPRINT=... cargo test -p briareos-driver -- --ignored

use briareos_driver::config::Pc;
use briareos_driver::setup::PcSetup;
use serde_json::{Value, json};
use ucr_integration::config::{ConfigStore, DeviceStore};
use ucr_integration::setup::{DeviceSetup, DeviceSetupFlow, InputValues, SetupScript};
use ucr_integration::{DriverMetadata, Integration};
use ucr_integration_testing::{SetupResult, SetupStep, TestRemote};

const ADDRESS: &str = "127.0.0.1";

fn details() -> (String, String) {
    let read = |name| std::env::var(name).unwrap_or_else(|_| panic!("set {name}"));
    (read("BRIAREOS_TOKEN"), read("BRIAREOS_FINGERPRINT"))
}

fn page(token: &str, fingerprint: &str) -> [(&'static str, String); 3] {
    [
        ("address", ADDRESS.to_owned()),
        ("token", token.to_owned()),
        ("fingerprint", fingerprint.to_owned()),
    ]
}

async fn empty_store() -> DeviceStore<Pc> {
    let file = std::env::temp_dir().join(format!("briareos-empty-{}.json", std::process::id()));
    DeviceStore::with(ConfigStore::at(file)).await.unwrap()
}

/// Go through the setup page, with mistakes first.
async fn pair() -> Pc {
    let setup = PcSetup::new(empty_store().await);
    let (token, fingerprint) = details();
    let script = SetupScript::new()
        .answer("connection", page(&token, "not a fingerprint"))
        .answer("connection", page(&token, &"0f".repeat(32)))
        .answer("connection", page("wrong", &fingerprint))
        .answer("connection", page(&token, &fingerprint));
    let pc = setup.pair(&mut script.ui(), ()).await.unwrap();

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
    let picked = InputValues::from_iter([("containers.jellyfin".to_owned(), "true".to_owned())]);
    setup.apply_settings("containers", pc, &picked).await.unwrap()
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

/// The setup as the Remote runs it, for a PC that was stored by an older version, while the
/// driver shows it and a Remote looks on.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running agent"]
async fn the_setup_changes_a_stored_pc() {
    let (token, fingerprint) = details();
    let beszel = |name| std::env::var(format!("BESZEL_{name}")).unwrap_or_default();
    let old = json!({
        "id": "test-pc", "name": "Server", "address": format!("{ADDRESS}:9180"), "token": token,
        "fingerprint": fingerprint, "mac_addresses": [],
    });
    let pc: Pc = serde_json::from_value(old).unwrap();
    let file = std::env::temp_dir().join(format!("briareos-setup-{}.json", std::process::id()));
    let pcs = DeviceStore::with(ConfigStore::at(&file)).await.unwrap();
    pcs.add_or_update(pc).await.unwrap();

    let metadata = DriverMetadata::from_json(include_str!("../driver.json"))
        .unwrap()
        .with_version("0.0.0");
    let flow = DeviceSetupFlow::new(PcSetup::new(pcs.clone()), pcs.clone()).without_address_entry();
    let integration = Integration::builder(metadata)
        .setup(flow)
        .listen(([127, 0, 0, 1], 0))
        .mdns(false)
        .bind()
        .await
        .unwrap();
    let address = integration.local_addr();
    tokio::spawn(briareos_driver::follow(integration.handle(), pcs.clone()));
    tokio::spawn(integration.run_until(std::future::pending()));
    pcs.settled().await;

    let mut remote = TestRemote::builder(address)
        .timeout(std::time::Duration::from_secs(10))
        .connect()
        .await
        .unwrap();
    remote
        .request(
            "subscribe_events",
            Some(json!({ "entity_ids": ["sensor.test-pc.status"] })),
        )
        .await
        .unwrap();
    // Once to change it, and once from the start, as after a new installation.
    for reconfigure in [true, false] {
        let mut setup = remote.start_setup(reconfigure, json!({})).await.unwrap();
        loop {
            let page = match setup.next().await.unwrap() {
                SetupStep::Page(page) => page,
                end => {
                    assert_eq!(end, SetupStep::Done(SetupResult::Completed));
                    break;
                }
            };
            setup
                .answer(json!({
                    "uc.action": "configure",
                    "uc.choice": "new",
                    "uc.device": page.items("uc.device").first().unwrap_or(&""),
                    "address": ADDRESS,
                    "token": token,
                    "fingerprint": fingerprint,
                    "name": "Server",
                    "containers.jellyfin": "true",
                    // Without these there's no Beszel, which is fine too.
                    "beszel-address": beszel("ADDRESS"),
                    "beszel-email": beszel("EMAIL"),
                    "beszel-password": beszel("PASSWORD"),
                    "system": page.items("system").first().unwrap_or(&""),
                    "readings.fullest-drive": "true",
                }))
                .await
                .unwrap();
        }
        pcs.settled().await;
        let entities = remote.request("get_available_entities", None).await.unwrap();
        let entities = entities["msg_data"]["available_entities"].to_string();
        assert!(entities.contains(".container.jellyfin.update"), "{entities}");
        assert!(!entities.contains("adguardhome"), "{entities}");
        let has_beszel = !beszel("ADDRESS").is_empty();
        assert_eq!(
            entities.contains(".beszel.fullest-drive"),
            has_beszel,
            "{entities}"
        );
    }
    std::fs::remove_file(file).ok();
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running agent"]
async fn a_remote_controls_a_pc() {
    let mut pc = pair().await;
    "test-pc".clone_into(&mut pc.id);

    let file = std::env::temp_dir().join(format!("briareos-pcs-{}.json", std::process::id()));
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

/// Press a button of the app screen.
async fn send(remote: &mut TestRemote, command: &str) {
    let command = json!({
        "entity_id": "remote.test-pc.apps", "cmd_id": "send_cmd", "params": { "command": command },
    });
    let answer = remote.request("entity_command", Some(command)).await.unwrap();
    assert_eq!(answer["code"], 200, "{answer}");
}

/// Needs a desktop too, with keys and typing allowed in the calculator of GNOME.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a running agent and a desktop"]
async fn a_remote_opens_an_app() {
    let (token, fingerprint) = details();
    let calculator = "org.gnome.Calculator.desktop";
    let pc = json!({
        "id": "test-pc", "name": "Debbie", "address": format!("{ADDRESS}:9180"), "token": token,
        "fingerprint": fingerprint, "mac_addresses": [],
        "apps": [{ "id": calculator, "name": "Calculator", "is_shown": true }],
        "can_press": true, "can_type": true,
    });
    let file = std::env::temp_dir().join(format!("briareos-apps-{}.json", std::process::id()));
    let pcs = DeviceStore::with(ConfigStore::at(&file)).await.unwrap();
    pcs.add_or_update(serde_json::from_value::<Pc>(pc).unwrap())
        .await
        .unwrap();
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

    let mut remote = TestRemote::builder(address)
        .timeout(std::time::Duration::from_secs(12))
        .connect()
        .await
        .unwrap();
    let ids = json!(["sensor.test-pc.apps", "remote.test-pc.apps"]);
    remote
        .request("subscribe_events", Some(json!({ "entity_ids": ids })))
        .await
        .unwrap();
    expect_status(&mut remote, "None open").await;
    send(&mut remote, "OPEN_CALCULATOR").await;
    expect_status(&mut remote, "Opened Calculator").await;
    expect_status(&mut remote, "Open: Calculator").await;

    for command in ["TYPE_1", "TYPE_2", "TYPE_TIMES", "TYPE_1", "TYPE_2", "KEY_ENTER"] {
        send(&mut remote, command).await;
    }
    // A moment to look at it: it should say 144
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    send(&mut remote, "WINDOW_CLOSE").await;
    expect_status(&mut remote, "Press again to close Calculator").await;
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    send(&mut remote, "WINDOW_CLOSE").await;
    expect_status(&mut remote, "Closed Calculator").await;
    expect_status(&mut remote, "None open").await;
    std::fs::remove_file(file).ok();
}
