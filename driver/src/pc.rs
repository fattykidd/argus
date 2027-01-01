//! A PC on the Remote: its status line, buttons and switch, kept up to date.

use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::Notify;
use tracing::{info, warn};
use ucr_integration::entity::{
    Button, ButtonCommand, ButtonState, CommandError, EntityHandle, NoCommands, Remote, RemoteCommand,
    RemoteState, Sensor, SensorDeviceClass, SensorState, SensorUpdate, Switch, SwitchCommand, SwitchFeature,
    SwitchState,
};
use ucr_integration::{DeviceConnection, DeviceHandle, Error, IntegrationHandle};

use crate::agent::{Action, Agent, AgentError, ContainerAction};
use crate::apps::{self, Apps, Screen};
use crate::beszel::{Connection, Kind};
use crate::config::{Beszel, Pc, PcApp, PcContainer};
use crate::containers::Containers;
use crate::display::Display;
use crate::pin::Fingerprint;
use crate::trackpad;
use crate::wake::wake;

/// How often to ask the agent, normally and while something is going on.
const CALM: Duration = Duration::from_secs(10);
const BUSY: Duration = Duration::from_secs(1);
/// How often to ask Beszel, which has something new every minute, and when asking is no use.
const BESZEL: Duration = Duration::from_secs(20);
const BESZEL_REFUSED: Duration = Duration::from_secs(300);

#[derive(Clone, Copy)]
enum Press {
    PowerOn,
    Agent(Action),
}

struct Running {
    pc: Pc,
    agent: Agent,
    display: Mutex<Display>,
    containers: Mutex<Containers>,
    apps: Mutex<Apps>,
    /// The apps that were picked for the Remote.
    shown_apps: Vec<PcApp>,
    screen: Screen,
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
    let screen = Screen::new(&pc);
    let shown_apps = pc.apps.iter().filter(|app| app.is_shown).cloned().collect();
    let running = Arc::new(Running {
        pc,
        agent,
        display,
        containers: Mutex::default(),
        apps: Mutex::default(),
        shown_apps,
        screen,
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

    let mut containers = Vec::new();
    for container in running.pc.containers.iter().filter(|c| c.is_shown) {
        let tile = add_container(&device, &running, container).await?;
        containers.push((container.name.clone(), tile));
    }

    let may_update = |c: &PcContainer| c.is_shown && c.actions.contains(&ContainerAction::Update);
    let updates = if running.pc.containers.iter().any(may_update) {
        Some(add_updates(&device, &running).await?)
    } else {
        None
    };

    let apps = if running.shown_apps.is_empty() {
        None
    } else {
        Some(add_apps(&device, &running).await?)
    };

    if running.pc.can_point {
        device.add_entity(trackpad::page(&running.pc), NoCommands).await?;
    }

    if let Some(beszel) = running.pc.beszel.clone().filter(|b| !b.shown.is_empty()) {
        let readings = add_readings(&device, &running.pc, &beszel).await?;
        let connection = Connection::new(beszel.hub.clone())?;
        tokio::spawn(follow_beszel(beszel, connection, device.clone(), readings));
    }

    let tiles = Tiles {
        status,
        switch,
        containers,
        updates,
        apps,
    };
    tokio::spawn(follow(running, device.clone(), tiles));
    Ok(device)
}

/// The screen with a button for every app, and a line that says what is open. Returns the line.
///
/// The Remote takes over the pages when someone adds the screen to it. After that they're theirs
/// to change, so an app that is picked later only comes along as a command.
async fn add_apps(device: &DeviceHandle, running: &Arc<Running>) -> Result<EntityHandle<Sensor>, Error> {
    let (pc, id) = (&running.pc.name, &running.pc.id);
    let line = device
        .add_entity(
            Sensor::entity(format!("sensor.{id}.apps"), format!("{pc}: open apps"))
                .with_device_class(SensorDeviceClass::Custom)
                .with_custom_label("Apps")
                .with_attributes(SensorUpdate::new().state(SensorState::On).value("Checking")),
            NoCommands,
        )
        .await?;
    let screen = &running.screen;
    let screen = Remote::entity(format!("remote.{id}.apps"), format!("{pc} apps"))
        .with_simple_commands(screen.keys.iter().map(|key| key.command.clone()))
        .with_button_mapping(screen.buttons())
        .with_user_interface(screen.pages())
        .with_attributes(RemoteState::On);
    let running = running.clone();
    let handler = move |_: EntityHandle<Remote>, command: RemoteCommand| {
        let running = running.clone();
        async move { running.press_on_screen(command).await }
    };
    device.add_entity(screen, handler).await?;
    Ok(line)
}

/// A line for everything that was picked from Beszel.
async fn add_readings(
    device: &DeviceHandle,
    pc: &Pc,
    beszel: &Beszel,
) -> Result<Vec<(Kind, EntityHandle<Sensor>)>, Error> {
    let mut readings = Vec::new();
    for &kind in &beszel.shown {
        let id = format!("sensor.{}.beszel.{}", pc.id, kind.id());
        let tile = Sensor::entity(id, format!("{}: {}", pc.name, kind.label()))
            .with_device_class(SensorDeviceClass::Custom)
            .with_custom_label(kind.label())
            .with_attributes(SensorUpdate::new().state(SensorState::On).value("Checking"));
        readings.push((kind, device.add_entity(tile, NoCommands).await?));
    }
    Ok(readings)
}

/// Keep them true for as long as a Remote shows them. On its own, so that a slow hub doesn't hold
/// up the buttons.
async fn follow_beszel(
    beszel: Beszel,
    mut connection: Connection,
    device: DeviceHandle,
    readings: Vec<(Kind, EntityHandle<Sensor>)>,
) -> Result<(), Error> {
    let with_graphics_card = beszel.shown.contains(&Kind::GraphicsCard);
    let mut wanted = device.wanted();
    let mut last_problem = None;
    loop {
        wanted.wait_for(true).await?;
        let answer = connection.system(&beszel.system, with_graphics_card).await;
        for (kind, tile) in &readings {
            let text = match &answer {
                Ok(system) => system.text(*kind),
                Err(error) => error.text().to_owned(),
            };
            tile.update(SensorUpdate::new().state(SensorState::On).value(text))
                .await?;
        }
        let problem = answer.err();
        if problem != last_problem
            && let Some(error) = &problem
        {
            warn!("can't read Beszel: {error}");
        }
        let needs_someone = problem.as_ref().is_some_and(|error| error.needs_someone());
        last_problem = problem;
        tokio::select! {
            () = tokio::time::sleep(if needs_someone { BESZEL_REFUSED } else { BESZEL }) => {}
            released = wanted.released() => released?,
        }
    }
}

/// A button that looks for updates, and a line that says what there is. Returns the line.
async fn add_updates(device: &DeviceHandle, running: &Arc<Running>) -> Result<EntityHandle<Sensor>, Error> {
    let (pc, id) = (&running.pc.name, &running.pc.id);
    let line = device
        .add_entity(
            Sensor::entity(format!("sensor.{id}.updates"), format!("{pc}: updates"))
                .with_device_class(SensorDeviceClass::Custom)
                .with_custom_label("Updates")
                .with_attributes(SensorUpdate::new().state(SensorState::On).value("Checking")),
            NoCommands,
        )
        .await?;
    let button = Button::entity(
        format!("button.{id}.check-for-updates"),
        format!("{pc}: Check for updates"),
    )
    .with_attributes(ButtonState::Available);
    let running = running.clone();
    let handler = move |_: EntityHandle<Button>, _: ButtonCommand| {
        let running = running.clone();
        async move { running.check_for_updates().await }
    };
    device.add_entity(button, handler).await?;
    Ok(line)
}

/// A status line for the container, and a button for everything the PC allows. Returns the
/// status line.
async fn add_container(
    device: &DeviceHandle,
    running: &Arc<Running>,
    container: &PcContainer,
) -> Result<EntityHandle<Sensor>, Error> {
    let (pc, id, name) = (&running.pc.name, &running.pc.id, &container.name);
    let tile = device
        .add_entity(
            Sensor::entity(format!("sensor.{id}.container.{name}"), format!("{pc}: {name}"))
                .with_device_class(SensorDeviceClass::Custom)
                .with_custom_label(name.clone())
                .with_attributes(SensorUpdate::new().state(SensorState::On).value("Checking")),
            NoCommands,
        )
        .await?;
    for &action in &container.actions {
        let label = match action {
            ContainerAction::Start => "Start",
            ContainerAction::Stop => "Stop",
            ContainerAction::Restart => "Restart",
            ContainerAction::Update => "Update",
        };
        let button = Button::entity(
            format!("button.{id}.container.{name}.{}", action.name()),
            format!("{pc}: {label} {name}"),
        )
        .with_attributes(ButtonState::Available);
        let (running, name) = (running.clone(), name.clone());
        let handler = move |_: EntityHandle<Button>, _: ButtonCommand| {
            let (running, name) = (running.clone(), name.clone());
            async move { running.press_container(&name, action).await }
        };
        device.add_entity(button, handler).await?;
    }
    Ok(tile)
}

/// Everything of the PC that shows something.
struct Tiles {
    status: EntityHandle<Sensor>,
    switch: EntityHandle<Switch>,
    /// By the name of the container
    containers: Vec<(String, EntityHandle<Sensor>)>,
    updates: Option<EntityHandle<Sensor>>,
    apps: Option<EntityHandle<Sensor>>,
}

impl Tiles {
    async fn show(&self, running: &Running) -> Result<(), Error> {
        let now = Instant::now();
        let (text, is_on) = {
            let display = running.display();
            (display.text(now), display.is_on())
        };
        // The state goes along every time, for a Remote that only just started to show it.
        let line = |text| SensorUpdate::new().state(SensorState::On).value(text);
        self.status.update(line(text)).await?;
        self.switch
            .update(if is_on { SwitchState::On } else { SwitchState::Off })
            .await?;
        for (name, tile) in &self.containers {
            let text = running.containers().text(name, now);
            tile.update(line(text)).await?;
        }
        if let Some(updates) = &self.updates {
            let text = running.containers().updates_text();
            updates.update(line(text)).await?;
        }
        if let Some(apps) = &self.apps {
            let text = running.apps().text(&running.shown_apps, now);
            apps.update(line(text)).await?;
        }
        Ok(())
    }
}

/// Keep the tiles true for as long as a Remote shows them.
async fn follow(running: Arc<Running>, device: DeviceHandle, tiles: Tiles) -> Result<(), Error> {
    // Never reported as unreachable: that would grey out the power on button just when it's needed.
    device.set_connection(DeviceConnection::Connected).await?;
    let mut wanted = device.wanted();
    loop {
        wanted.wait_for(true).await?;
        running
            .look(!tiles.containers.is_empty(), tiles.apps.is_some())
            .await;
        tiles.show(&running).await?;
        tokio::select! {
            () = tokio::time::sleep(if running.is_busy() { BUSY } else { CALM }) => {}
            // Say what was pressed right away, before asking the PC again.
            () = running.look_now.notified() => tiles.show(&running).await?,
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

    fn containers(&self) -> MutexGuard<'_, Containers> {
        self.containers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn apps(&self) -> MutexGuard<'_, Apps> {
        self.apps.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// A button of the app screen, or a real one that does the same.
    async fn press_on_screen(&self, command: RemoteCommand) -> Result<(), CommandError> {
        let RemoteCommand::Send { command, repeat, .. } = command else {
            return Err(CommandError::NotImplemented(
                "only the screen's own buttons".into(),
            ));
        };
        let key = self.screen.keys.iter().find(|key| key.command == command);
        let Some(key) = key else {
            return Err(CommandError::NotImplemented(
                "this isn't on the Remote any more".into(),
            ));
        };
        let agent = &self.agent;
        let result = match &key.action {
            apps::Action::Open(app) => agent.open(&app.id).await,
            apps::Action::Key(name) => agent.press_key(name, repeat).await,
            apps::Action::Type(sign) => agent.type_text(&sign.to_string()).await,
            apps::Action::Window(direction) => agent.other_window(direction).await,
            apps::Action::Close => agent.close_window().await,
        };
        let now = Instant::now();
        let outcome = match result {
            Ok(press) => {
                match &key.action {
                    apps::Action::Open(app) => {
                        info!("opened {} on {}", app.name, self.pc.name);
                        self.apps().opened(&app.name, now);
                    }
                    apps::Action::Close => self.apps().closed(press, now),
                    // Too many to look again after each, and nobody's business what they were.
                    _ => return Ok(()),
                }
                Ok(())
            }
            Err(error) => {
                warn!("a button of the app screen of {} failed: {error}", self.pc.name);
                self.apps().refused(&error, now);
                Err(refusal(&error))
            }
        };
        self.look_now.notify_one();
        outcome
    }

    /// Ask the PC how it's doing.
    async fn look(&self, with_containers: bool, with_apps: bool) {
        let status = self.agent.status().await;
        if with_containers {
            let containers = match &status {
                Ok(_) => self.agent.containers().await,
                Err(error) => Err(error.clone()),
            };
            self.containers().read(containers);
        }
        if with_apps {
            let desktop = match &status {
                Ok(_) => self.agent.desktop().await,
                Err(error) => Err(error.clone()),
            };
            self.apps().read(desktop);
        }
        self.display().read(status, Instant::now());
    }

    fn is_busy(&self) -> bool {
        let now = Instant::now();
        self.display().is_busy(now) || self.containers().is_busy(now) || self.apps().is_busy(now)
    }

    async fn press_container(&self, name: &str, action: ContainerAction) -> Result<(), CommandError> {
        let (pc, verb) = (&self.pc.name, action.name());
        let answer = self.agent.press_container(name, action).await.map_err(|error| {
            warn!("{verb} {name} on {pc} failed: {error}");
            refusal(&error)
        })?;
        info!("{verb} {name} on {pc}: {answer:?}");
        self.containers().pressed(name, action, answer, Instant::now());
        self.look_now.notify_one();
        Ok(())
    }

    async fn check_for_updates(&self) -> Result<(), CommandError> {
        let pc = &self.pc.name;
        self.agent.check_for_updates().await.map_err(|error| {
            warn!("can't check {pc} for updates: {error}");
            refusal(&error)
        })?;
        info!("checking {pc} for updates");
        self.containers().checking();
        self.look_now.notify_one();
        Ok(())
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
            AgentError::NobodyThere => "the screen is locked, or nobody is logged in",
            AgentError::OtherInFront => "another app is in front",
            _ => "the agent refused",
        }
        .into(),
    )
}
