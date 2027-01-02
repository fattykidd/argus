//! The setup pages: add a PC, and change it later.

use ucr_integration::config::DeviceStore;
use ucr_integration::setup::{
    Candidate, DeviceSetup, Field, Form, InputValues, Search, SettingsContext, SetupError, SetupUi,
};

use crate::agent::{Agent, AgentError};
use crate::beszel::{Connection, Hub, HubError, Kind, System, full_address};
use crate::config::{Beszel, BeszelSystem, Pc, PcApp, PcContainer, id_from, with_port};
use crate::pin::Fingerprint;

const CONTAINERS: &str = "containers";
const APPS: &str = "apps";
const BESZEL: &str = "beszel";
const READINGS: &str = "readings";

pub struct PcSetup {
    /// The PCs there are already, because they know where Beszel is.
    pcs: DeviceStore<Pc>,
}

impl PcSetup {
    pub fn new(pcs: DeviceStore<Pc>) -> Self {
        Self { pcs }
    }

    /// The hub of this PC, or else of another, so it's only typed once.
    fn known_hub(&self, pc: &Pc) -> Option<Hub> {
        let hub_of = |pc: &Pc| pc.beszel.as_ref().map(|beszel| beszel.hub.clone());
        hub_of(pc).or_else(|| self.pcs.all().iter().find_map(hub_of))
    }
}

impl DeviceSetup for PcSetup {
    type Device = Pc;
    type Found = ();
    const SETTINGS_PAGES: &'static [&'static str] = &["pc", CONTAINERS, APPS, BESZEL, READINGS];

    async fn discover(&self, _search: &Search) -> Result<Vec<Candidate<()>>, SetupError> {
        // The agent keeps quiet to strangers, so there is nothing to find. The next page asks.
        Ok(vec![Candidate::new("new", "A PC with the Briareos agent", ())])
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
            BESZEL => return Some(hub_form(self.known_hub(pc))),
            READINGS => return pc.beszel.as_ref().map(readings_form),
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
            BESZEL => {
                pc.beszel = find_in_beszel(input, &pc)
                    .await
                    .map_err(SetupError::invalid_input)?;
                return Ok(pc);
            }
            READINGS => {
                if let Some(beszel) = &mut pc.beszel {
                    input.text("system")?.clone_into(&mut beszel.system);
                    let is_picked = |kind: &Kind| input.checked(&field_of(READINGS, kind.id()));
                    beszel.shown = Kind::ALL.into_iter().filter(is_picked).collect();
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
            pc.beszel = old.beszel;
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

fn hub_form(hub: Option<Hub>) -> Form {
    let value = |read: fn(&Hub) -> &String| hub.as_ref().map(read).cloned().unwrap_or_default();
    Form::new("Beszel")
        .field(Field::label(
            "info",
            "Optional",
            "Shows what Beszel knows about this PC, such as its temperature and how full its drives are. \
             Use an account with the role readonly. No Beszel? Leave the address empty.",
        ))
        .field(Field::text("beszel-address", "Address of Beszel").value(value(|hub| &hub.address)))
        .field(Field::text("beszel-email", "Email").value(value(|hub| &hub.email)))
        .field(Field::password("beszel-password", "Password").value(value(|hub| &hub.password)))
}

fn readings_form(beszel: &Beszel) -> Form {
    let systems = beszel
        .systems
        .iter()
        .map(|system| (&system.id, system.name.as_str()));
    let form = Form::new("What do you want to see of this PC?")
        .field(Field::dropdown("system", "Its name in Beszel", systems).selected(&beszel.system));
    Kind::ALL.into_iter().fold(form, |form, kind| {
        let is_shown = beszel.shown.contains(&kind);
        form.field(Field::checkbox(
            field_of(READINGS, kind.id()),
            kind.label(),
            is_shown,
        ))
    })
}

/// Try the entered login. Nothing if no address was entered. The error is what the user reads.
async fn find_in_beszel(input: &InputValues, pc: &Pc) -> Result<Option<Beszel>, String> {
    let text = |id| input.get(id).unwrap_or_default().trim().to_owned();
    if text("beszel-address").is_empty() {
        return Ok(None);
    }
    let hub = Hub {
        address: full_address(&text("beszel-address")),
        email: text("beszel-email"),
        password: input.get("beszel-password").unwrap_or_default().to_owned(),
    };
    let mut connection = Connection::new(hub.clone()).map_err(|error| hub_advice(&error))?;
    let systems = connection.systems().await.map_err(|error| hub_advice(&error))?;
    let known = pc
        .beszel
        .as_ref()
        .filter(|old| systems.iter().any(|s| s.id == old.system));
    let (system, shown) = if let Some(old) = known {
        (old.system.clone(), old.shown.clone())
    } else {
        let system = best_match(&systems, pc)
            .ok_or("The login works, but no PC is shared with that account. Share them in Beszel first.")?;
        // All there is to begin with. They only show up where someone puts them.
        let shown = Kind::ALL.into_iter().filter(|kind| system.reports(*kind));
        (system.id.clone(), shown.collect())
    };
    let systems = systems
        .into_iter()
        .map(|system| BeszelSystem {
            id: system.id,
            name: system.name,
        })
        .collect();
    Ok(Some(Beszel {
        hub,
        systems,
        system,
        shown,
    }))
}

/// The PC with the same address or name, or else the first. The user gets to see which.
fn best_match<'a>(systems: &'a [System], pc: &Pc) -> Option<&'a System> {
    let address = pc.address.rsplit_once(':').map_or("", |(host, _)| host);
    let has_name =
        |system: &&System| system.name.eq_ignore_ascii_case(&pc.name) || id_from(&system.name) == pc.id;
    systems
        .iter()
        .find(|system| system.host == address)
        .or_else(|| systems.iter().find(has_name))
        .or_else(|| systems.first())
}

fn hub_advice(error: &HubError) -> String {
    match error {
        HubError::NoAnswer => "No answer from Beszel. Is the address right, with the port?".to_owned(),
        HubError::Certificate => {
            "Beszel answered, but its certificate isn't from a known authority. Use its http address instead."
                .to_owned()
        }
        HubError::Elsewhere(to) => format!("That address forwards to {to}. Enter that one instead."),
        HubError::WrongLogin => "Beszel refused the email or the password.".to_owned(),
        HubError::TooManyLogins => "That was too often for Beszel. Wait a minute, then try again.".to_owned(),
        HubError::NotVerified => {
            "Beszel refused the account. Turn on Verified for it in Beszel's user list.".to_owned()
        }
        HubError::NotShared | HubError::Other(_) => {
            "Something answered, but it doesn't look like Beszel. Is the address right?".to_owned()
        }
    }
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
        can_point: desktop.can_point,
        beszel: None,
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
            "The PC answered, but this Remote isn't allowed to control it. Run this on the PC: sudo /usr/local/bin/briareos-agent configure"
        }
        AgentError::NobodyThere | AgentError::OtherInFront | AgentError::Other(_) => "The agent had a problem. Look in its log: journalctl -u briareos-agent",
    }
    .to_owned()
}
