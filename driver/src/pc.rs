//! A PC on the Remote: its status line, buttons and switch, kept up to date.

use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tracing::{info, warn};
use ucr_integration::entity::{
    Button, ButtonCommand, ButtonState, CommandError, EntityHandle, NoCommands, Sensor, SensorDeviceClass,
    SensorState, SensorUpdate, Switch, SwitchCommand, SwitchFeature, SwitchState,
};
use ucr_integration::{DeviceConnection, DeviceHandle, Error, IntegrationHandle};

use crate::agent::{Action, Agent, AgentError};
use crate::config::Pc;
use crate::display::Display;
use crate::pin::Fingerprint;
use crate::wake::wake;

/// How often to ask the agent, normally and while something is going on.
const CALM: Duration = Duration::from_secs(10);
const BUSY: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
enum Press {
    PowerOn,
    Agent(Action),
}

struct Running {
    pc: Pc,
    agent: Agent,
    display: Mutex<Display>,
    /// Rings when a button was pressed, so the status line follows at once.
    look_now: Notify,
}

/// Put the PC on the Remote. Removing the returned device takes it off again.
pub async fn add(
    handle: &IntegrationHandle,
    pc: Pc,
) -> Result<DeviceHandle, Box<dyn std::error::Error + Send + Sync>> {
    let pin = Fingerprint::parse(&pc.fingerprint).ok_or("the stored fingerprint is damaged")?;
    let agent = Agent::new(&pc.address, &pc.token, pin)?;
    let display = Mutex::new(Display::new(&pc.name));
    let running = Arc::new(Running {
        pc,
        agent,
        display,
        look_now: Notify::new(),
    });

    let (id, name) = (&running.pc.id, &running.pc.name);
    let device = handle.add_device(id.clone()).await?;
    let status = device
        .add_entity(
            Sensor::entity(format!("sensor.{id}.status"), format!("{name} status"))
                .with_device_class(SensorDeviceClass::Custom)
                .with_custom_label("Status")
                .with_attributes(SensorUpdate::new().state(SensorState::On).value("Checking")),
            NoCommands,
        )
        .await?;

    for (key, label, press) in [
        ("power-on", "Power on", Press::PowerOn),
        ("sleep", "Sleep", Press::Agent(Action::Sleep)),
        ("restart", "Restart", Press::Agent(Action::Restart)),
        ("power-off", "Power off", Press::Agent(Action::PowerOff)),
    ] {
        let running = running.clone();
        let button = Button::entity(format!("button.{id}.{key}"), format!("{name}: {label}"))
            .with_attributes(ButtonState::Available);
        let handler = move |_: EntityHandle<Button>, _: ButtonCommand| {
            let running = running.clone();
            async move { running.press(press).await }
        };
        device.add_entity(button, handler).await?;
    }

    // For interfaces that can show a real on/off switch. Turning off needs a second press too.
    let for_switch = running.clone();
    let switch = device
        .add_entity(
            Switch::entity(format!("switch.{id}.power"), format!("{name} power"))
                .with_features([SwitchFeature::OnOff, SwitchFeature::Toggle]),
            move |_: EntityHandle<Switch>, command: SwitchCommand| {
                let running = for_switch.clone();
                async move { running.switch(command).await }
            },
        )
        .await?;

    tokio::spawn(follow(running, device.clone(), status, switch));
    Ok(device)
}

/// Keep the status line and the switch true for as long as a Remote shows them.
async fn follow(
    running: Arc<Running>,
    device: DeviceHandle,
    status: EntityHandle<Sensor>,
    switch: EntityHandle<Switch>,
) -> Result<(), Error> {
    // Never reported as unreachable: that would grey out the power on button just when it's needed.
    device.set_connection(DeviceConnection::Connected).await?;
    let mut wanted = device.wanted();
    loop {
        wanted.wait_for(true).await?;
        let reading = running.agent.status().await;
        let (text, is_on, is_busy) = {
            let (mut display, now) = (running.display(), Instant::now());
            display.read(reading, now);
            (display.text(now), display.is_on(), display.is_busy(now))
        };
        status
            .update(SensorUpdate::new().state(SensorState::On).value(text))
            .await?;
        switch
            .update(if is_on { SwitchState::On } else { SwitchState::Off })
            .await?;

        tokio::select! {
            () = tokio::time::sleep(if is_busy { BUSY } else { CALM }) => {}
            () = running.look_now.notified() => {
                // Say what was pressed right away, before asking the PC again.
                let text = running.display().text(Instant::now());
                status.update(SensorUpdate::new().value(text)).await?;
            }
            released = wanted.released() => released?,
        }
    }
}

impl Running {
    fn display(&self) -> MutexGuard<'_, Display> {
        self.display
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    async fn switch(&self, command: SwitchCommand) -> Result<(), CommandError> {
        let turn_on = match command {
            SwitchCommand::On => true,
            SwitchCommand::Off => false,
            SwitchCommand::Toggle => !self.display().is_on(),
            _ => return Err(CommandError::NotImplemented("only on, off and toggle".into())),
        };
        self.press(if turn_on {
            Press::PowerOn
        } else {
            Press::Agent(Action::PowerOff)
        })
        .await
    }

    async fn press(&self, press: Press) -> Result<(), CommandError> {
        let name = &self.pc.name;
        match press {
            Press::PowerOn => {
                info!("waking {name}");
                wake(&self.pc.mac_addresses, self.ip_address())
                    .await
                    .map_err(|error| {
                        warn!("can't wake {name}: {error}");
                        CommandError::ServiceUnavailable("can't send the wake message".into())
                    })?;
                self.display().woken(Instant::now());
            }
            Press::Agent(action) => {
                let answer = self.agent.press(action).await.map_err(|error| {
                    warn!("{action:?} of {name} failed: {error}");
                    refusal(&error)
                })?;
                info!("{action:?} of {name}: {answer:?}");
                self.display().pressed(action, answer, Instant::now());
            }
        }
        self.look_now.notify_one();
        Ok(())
    }

    fn ip_address(&self) -> Option<IpAddr> {
        self.pc.address.rsplit_once(':')?.0.parse().ok()
    }
}

fn refusal(error: &AgentError) -> CommandError {
    CommandError::ServiceUnavailable(
        match error {
            AgentError::NoAnswer => "the PC doesn't answer",
            AgentError::NotAllowed => "the PC's settings don't allow this",
            _ => "the agent refused",
        }
        .into(),
    )
}
