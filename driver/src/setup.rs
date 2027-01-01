//! The setup pages: add a PC, and change it later.

use ucr_integration::setup::{
    Candidate, DeviceSetup, Field, Form, InputValues, Search, SettingsContext, SetupError, SetupUi,
};

use crate::agent::{Agent, AgentError};
use crate::config::{Pc, PcApp, PcContainer, id_from, with_port};
use crate::pin::Fingerprint;

const CONTAINERS: &str = "containers";
const APPS: &str = "apps";

pub struct PcSetup;

impl DeviceSetup for PcSetup {
    type Device = Pc;
    type Found = ();
    const SETTINGS_PAGES: &'static [&'static str] = &["pc", CONTAINERS, APPS];

    async fn discover(&self, _search: &Search) -> Result<Vec<Candidate<()>>, SetupError> {
        // The agent keeps quiet to strangers, so there is nothing to find. The next page asks.
        Ok(vec![Candidate::new("new", "A PC with the Argus agent", ())])
    }

    async fn pair(&self, ui: &mut SetupUi, _found: ()) -> Result<Pc, SetupError> {
        let mut input = ui.ask(connection_form(None)).await?;
        loop {
            match connect(&input).await {
                Ok(pc) => return Ok(pc),
                Err(problem) => input = ui.ask_again(problem).await?,
            }
        }
    }

    fn settings_form(&self, page: &str, pc: &Pc, ctx: &SettingsContext) -> Option<Form> {
        match page {
            CONTAINERS => {
                let containers = pc.containers.iter().map(|c| (&c.name, &c.name, c.is_shown));
                return pick_form(
                    "Which containers do you want on the Remote?",
                    CONTAINERS,
                    containers,
                );
            }
            APPS => {
                let apps = pc.apps.iter().map(|app| (&app.id, &app.name, app.is_shown));
                return pick_form("Which apps do you want on the Remote?", APPS, apps);
            }
            _ => {}
        }
        // A new PC was just connected, so only its name is left to choose.
        let form = if ctx.is_new() {
            Form::new("Name").id("name")
        } else {
            connection_form(Some(pc))
        };
        Some(
            form.field(
                Field::text("name", "Name on the Remote")
                    .value(&pc.name)
                    .pattern(r".*\S.*"),
            ),
        )
    }

    async fn apply_settings(&self, page: &str, mut pc: Pc, input: &InputValues) -> Result<Pc, SetupError> {
        match page {
            CONTAINERS => {
                for container in &mut pc.containers {
                    container.is_shown = input.checked(&field_of(CONTAINERS, &container.name));
                }
                return Ok(pc);
            }
            APPS => {
                for app in &mut pc.apps {
                    app.is_shown = input.checked(&field_of(APPS, &app.id));
                }
                return Ok(pc);
            }
            _ => {}
        }
        if input.get("address").is_some() {
            let old = pc;
            pc = connect(input).await.map_err(SetupError::invalid_input)?;
            // The same PC, also when it was given another hostname.
            pc.id = old.id;
            for container in &mut pc.containers {
                container.is_shown = old
                    .containers
                    .iter()
                    .any(|o| o.is_shown && o.name == container.name);
            }
            for app in &mut pc.apps {
                app.is_shown = old.apps.iter().any(|o| o.is_shown && o.id == app.id);
            }
        }
        pc.name = input.text("name")?.trim().to_owned();
        Ok(pc)
    }
}

fn connection_form(pc: Option<&Pc>) -> Form {
    let value = |read: fn(&Pc) -> &String| pc.map(read).cloned().unwrap_or_default();
    Form::new("Connect to the PC")
        .id("connection")
        .field(
            Field::text("address", "IP address of the PC")
                .value(value(|pc| &pc.address))
                .pattern(r".*\S.*"),
        )
        .field(Field::password("token", "Token").value(value(|pc| &pc.token)))
        .field(Field::text("fingerprint", "Fingerprint").value(value(|pc| &pc.fingerprint)))
}

/// A box to tick for each: its id, its name, and whether it's ticked. No page if there are none.
fn pick_form<'a>(
    title: &str,
    kind: &str,
    lines: impl Iterator<Item = (&'a String, &'a String, bool)>,
) -> Option<Form> {
    let mut lines = lines.peekable();
    lines.peek()?;
    Some(lines.fold(Form::new(title), |form, (id, name, is_shown)| {
        form.field(Field::checkbox(field_of(kind, id), name.clone(), is_shown))
    }))
}

fn field_of(kind: &str, id: &str) -> String {
    format!("{kind}.{id}")
}

/// Try the entered details. The error is what the user reads.
async fn connect(input: &InputValues) -> Result<Pc, String> {
    let text = |id| input.get(id).unwrap_or_default().trim().to_owned();
    let (address, token, fingerprint) = (with_port(&text("address")), text("token"), text("fingerprint"));

    let pin = Fingerprint::parse(&fingerprint)
        .ok_or("That isn't a fingerprint. It has 64 characters: numbers, and letters from a to f.")?;
    let agent = Agent::new(&address, &token, pin).map_err(|error| error.to_string())?;
    let status = agent.status().await.map_err(|error| advice(&error))?;
    // An older agent doesn't know about containers or apps. The rest works all the same.
    let containers = agent.containers().await.unwrap_or_default();
    let desktop = agent.desktop().await.unwrap_or_default();
    Ok(Pc {
        id: id_from(&status.name),
        name: status.name,
        address,
        token,
        fingerprint,
        mac_addresses: status.mac_addresses,
        can_press: desktop.can_press,
        can_type: desktop.can_type,
        apps: desktop
            .apps
            .into_iter()
            .map(|app| PcApp {
                id: app.id,
                name: app.name,
                is_shown: false,
            })
            .collect(),
        containers: containers
            .into_iter()
            .map(|container| PcContainer {
                name: container.name,
                actions: container.actions,
                is_shown: false,
            })
            .collect(),
    })
}

fn advice(error: &AgentError) -> String {
    match error {
        AgentError::NoAnswer => "No answer. Is the PC on, is the agent running, and is the address right?",
        AgentError::WrongFingerprint => "The PC answered, but its fingerprint is a different one.",
        AgentError::WrongToken => "The PC answered, but it refused the token.",
        AgentError::NotAllowed => {
            "The PC answered, but this Remote isn't allowed to control it. Run this on the PC: sudo /usr/local/bin/argus-agent configure"
        }
        AgentError::NobodyThere | AgentError::OtherInFront | AgentError::Other(_) => "The agent had a problem. Look in its log: journalctl -u argus-agent",
    }
    .to_owned()
}
