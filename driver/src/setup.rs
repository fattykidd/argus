//! The setup pages: add a PC, and change it later.

use ucr_integration::setup::{
    Candidate, DeviceSetup, Field, Form, InputValues, Search, SettingsContext, SetupError, SetupUi,
};

use crate::agent::{Agent, AgentError};
use crate::config::{Pc, id_from, with_port};
use crate::pin::Fingerprint;

pub struct PcSetup;

impl DeviceSetup for PcSetup {
    type Device = Pc;
    type Found = ();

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

    fn settings_form(&self, _page: &str, pc: &Pc, ctx: &SettingsContext) -> Option<Form> {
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

    async fn apply_settings(&self, _page: &str, mut pc: Pc, input: &InputValues) -> Result<Pc, SetupError> {
        if input.get("address").is_some() {
            let id = pc.id;
            pc = connect(input).await.map_err(SetupError::invalid_input)?;
            // The same PC, also when it was given another hostname.
            pc.id = id;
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

/// Try the entered details. The error is what the user reads.
async fn connect(input: &InputValues) -> Result<Pc, String> {
    let text = |id| input.get(id).unwrap_or_default().trim().to_owned();
    let (address, token, fingerprint) = (with_port(&text("address")), text("token"), text("fingerprint"));

    let pin = Fingerprint::parse(&fingerprint)
        .ok_or("That isn't a fingerprint. It has 64 characters: numbers, and letters from a to f.")?;
    let agent = Agent::new(&address, &token, pin).map_err(|error| error.to_string())?;
    let status = agent.status().await.map_err(|error| advice(&error))?;
    Ok(Pc {
        id: id_from(&status.name),
        name: status.name,
        address,
        token,
        fingerprint,
        mac_addresses: status.mac_addresses,
    })
}

fn advice(error: &AgentError) -> String {
    match error {
        AgentError::NoAnswer => "No answer. Is the PC on, is the agent running, and is the address right?",
        AgentError::WrongFingerprint => "The PC answered, but its fingerprint is a different one.",
        AgentError::WrongToken => "The PC answered, but it refused the token.",
        AgentError::NotAllowed => {
            "The PC answered, but this Remote isn't on its allowed list. Add the Remote's address to /etc/argus/agent.toml and restart the agent."
        }
        AgentError::Other(_) => "The agent had a problem. Look in its log: journalctl -u argus-agent",
    }
    .to_owned()
}
