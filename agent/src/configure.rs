//! `briareos-agent configure`: asks what a Remote may do here, and saves the answers.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use inquire::validator::Validation;
use inquire::{Confirm, InquireError, MultiSelect, Password, PasswordDisplayMode, Text};

use crate::apps::{self, Apps, Installed};
use crate::config::Config;
use crate::containers::Allowed;
use crate::docker::{ContainerAction, Docker, Found};
use crate::power::Action;
use crate::wud::{Known, Login, Wud};

const APPS: &str = "briareos-apps.service";
const GNOME: &str = "/usr/share/gnome-shell";
const KDE: &str = "/usr/share/kwin";
const CINNAMON: &str = "/usr/share/cinnamon";
const APPS_FOLDER: &str = "/etc/tmpfiles.d/briareos-apps.conf";
const KEYS: &str = "up and down to move, space to tick, enter to go on";
/// Stopping one of these can take the internet down with it, so suggest restart only.
const KEEPS_THE_INTERNET_UP: [&str; 4] = ["adguard", "pihole", "pi-hole", "unbound"];

pub async fn run(path: &Path, wud_path: &Path) -> Result<()> {
    if std::fs::metadata("/proc/self")?.uid() != 0 {
        bail!("run this with sudo: sudo /usr/local/bin/briareos-agent configure");
    }
    let old = Config::load(path)?;
    let docker = Docker::default();
    let found = if docker.is_installed() {
        docker
            .containers()
            .await
            .map_err(|error| eprintln!("Containers are skipped: {error:#}.\n"))
            .ok()
    } else {
        None
    };

    let login = Login::load(wud_path)?;

    let (new, login) = match ask(&old, found.as_deref(), login).await {
        Ok(Some(new)) => new,
        Ok(None) | Err(InquireError::OperationCanceled | InquireError::OperationInterrupted) => {
            println!("Nothing was changed.");
            return Ok(());
        }
        Err(InquireError::NotTTY) => bail!("this asks questions, so run it in a terminal"),
        Err(error) => return Err(error.into()),
    };
    if let Some(login) = login {
        login.save(wud_path)?;
    }
    new.save(path)?;
    restart(&new, &old)?;
    println!(
        "Saved, and the agent is using it. The old settings are in {}.bak.",
        path.display()
    );
    if old.apps.is_empty() && !new.apps.is_empty() {
        if Path::new(GNOME).exists() {
            println!(
                "\nGNOME needs its Briareos extension for the apps. Log out and back in once, then run this without sudo:\n  \
                 gnome-extensions enable briareos@fattykidd.github.io"
            );
        }
        if Path::new(CINNAMON).exists() {
            println!(
                "\nCinnamon needs its Briareos extension for the apps. Turn it on in System Settings > Extensions > Briareos."
            );
        }
    }
    Ok(())
}

/// Ask everything. `None` means the answers were not to be saved.
async fn ask(
    old: &Config,
    found: Option<&[Found]>,
    mut login: Option<Login>,
) -> Result<Option<(Config, Option<Login>)>, InquireError> {
    let mut new = old.clone();
    new.allowed = ask_addresses(&old.allowed)?;
    new.power = ask_power(&old.power)?;
    if let Some(found) = found {
        new.containers = ask_containers(&old.containers, found)?;
        login = ask_updates(&mut new.containers, &old.containers, found, login).await?;
    }
    if let Some(person) = Person::at_this_desktop(old.desktop_user.as_deref()) {
        let installed = apps::installed(Path::new(&person.home));
        new.apps = ask_apps(&old.apps, &installed, &person.name)?;
        // Only these desktops can do that so far.
        if [GNOME, KDE, CINNAMON]
            .iter()
            .any(|folder| Path::new(folder).exists())
        {
            (new.keys, new.typing) = ask_keys(&new, &installed)?;
            new.mouse = ask_mouse(&new, &installed)?;
        } else {
            (new.keys, new.typing, new.mouse) = (false, Vec::new(), false);
        }
        new.desktop_user = (!new.apps.is_empty()).then_some(person.name);
    }
    println!("\n{}", summary(&new));
    let save = Confirm::new("Save this, and restart the agent?")
        .with_default(true)
        .prompt()?;
    Ok(save.then_some((new, login)))
}

/// A line to tick: what it stands for, and how it reads.
struct Choice<T> {
    value: T,
    label: String,
}

impl<T> fmt::Display for Choice<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

/// Show lines to tick. Each comes with whether it's ticked to begin with.
fn tick<T>(question: &str, lines: Vec<(Choice<T>, bool)>) -> Result<Vec<T>, InquireError> {
    let ticked: Vec<usize> = (0..lines.len()).filter(|&line| lines[line].1).collect();
    let choices = lines.into_iter().map(|(choice, _)| choice).collect();
    let chosen = MultiSelect::new(question, choices)
        .with_default(&ticked)
        .with_page_size(15)
        .with_help_message(KEYS)
        .with_formatter(&|chosen| match chosen {
            [] => "none".to_owned(),
            chosen => chosen
                .iter()
                .map(|c| c.value.label.as_str())
                .collect::<Vec<_>>()
                .join(", "),
        })
        .prompt()?;
    Ok(chosen.into_iter().map(|choice| choice.value).collect())
}

fn ask_addresses(old: &[IpAddr]) -> Result<Vec<IpAddr>, InquireError> {
    // This PC itself is for testing. It stays as it was, without a question.
    let (mut addresses, remotes): (Vec<IpAddr>, Vec<IpAddr>) =
        old.iter().partition(|address| address.is_loopback());
    let mut add_another = remotes.is_empty();
    if !remotes.is_empty() {
        let mut lines: Vec<_> = remotes
            .into_iter()
            .map(|address| {
                let label = address.to_string();
                (
                    Choice {
                        value: Some(address),
                        label,
                    },
                    true,
                )
            })
            .collect();
        let add = Choice {
            value: None,
            label: "Add another address".to_owned(),
        };
        lines.push((add, false));
        for chosen in tick("Which Remotes may control this PC?", lines)? {
            match chosen {
                Some(address) => addresses.push(address),
                None => add_another = true,
            }
        }
    }
    while add_another {
        let text = Text::new("The Remote's IP address:")
            .with_help_message("on the Remote: Settings, Wi-Fi. Leave it empty for none")
            .with_validator(|text: &str| {
                let text = text.trim();
                Ok(if text.is_empty() || text.parse::<IpAddr>().is_ok() {
                    Validation::Valid
                } else {
                    Validation::Invalid("That isn't an IP address, such as 192.168.1.20".into())
                })
            })
            .prompt()?;
        let Ok(address) = text.trim().parse() else { break };
        if !addresses.contains(&address) {
            addresses.push(address);
        }
        add_another = Confirm::new("Add one more?").with_default(false).prompt()?;
    }
    Ok(addresses)
}

fn ask_power(old: &[Action]) -> Result<Vec<Action>, InquireError> {
    let lines = [Action::Sleep, Action::Restart, Action::PowerOff].map(|action| {
        let label = power_name(action).to_owned();
        (Choice { value: action, label }, old.contains(&action))
    });
    tick("What may they do with this PC's power?", lines.into())
}

fn power_name(action: Action) -> &'static str {
    match action {
        Action::Sleep => "Sleep",
        Action::Restart => "Restart",
        Action::PowerOff => "Power off",
    }
}

fn ask_containers(old: &Allowed, found: &[Found]) -> Result<Allowed, InquireError> {
    let lines = container_lines(old, found);
    if lines.is_empty() {
        return Ok(Allowed::new());
    }
    let chosen = tick("Which containers may they control?", lines)?;
    if chosen.is_empty() {
        return Ok(Allowed::new());
    }
    let lines = chosen
        .iter()
        .map(|name| {
            let choice = Choice {
                value: name.clone(),
                label: name.clone(),
            };
            (choice, suggests_restart_only(old, name))
        })
        .collect();
    let restart_only = tick("Which of these may only be restarted, never stopped?", lines)?;
    Ok(rights(chosen, &restart_only))
}

/// Which of the containers may be updated. That needs WUD, and its login.
async fn ask_updates(
    containers: &mut Allowed,
    old: &Allowed,
    found: &[Found],
    mut login: Option<Login>,
) -> Result<Option<Login>, InquireError> {
    let port = found.iter().find_map(|container| container.wud_port);
    if containers.is_empty() || (port.is_none() && login.is_none()) {
        return Ok(login);
    }
    let lines = containers
        .keys()
        .map(|name| {
            let choice = Choice {
                value: name.clone(),
                label: name.clone(),
            };
            let could = |actions: &Vec<_>| actions.contains(&ContainerAction::Update);
            (choice, old.get(name).is_some_and(could))
        })
        .collect();
    let chosen = tick("Which of these may they update, through What's Up Docker?", lines)?;
    if chosen.is_empty() {
        return Ok(login);
    }

    let (known, updater) = loop {
        let attempt = match login.take() {
            Some(login) => login,
            None => ask_login(port)?,
        };
        let wud = Wud::new(&attempt);
        match known_and_updater(&wud).await {
            Ok(answer) => {
                login = Some(attempt);
                break answer;
            }
            Err(error) => println!("That didn't work: {error:#}.\n"),
        }
    };
    let by_itself: Vec<_> = chosen
        .iter()
        .filter(|name| known.get(*name).is_some_and(|known| known.updates_itself))
        .map(String::as_str)
        .collect();
    if !by_itself.is_empty() {
        println!(
            "\nWUD also updates these by itself: {}.\n\
             To decide that yourself, add this label to them in their compose file:\n  \
             wud.trigger.exclude={updater}\n",
            by_itself.join(", ")
        );
    }
    for name in chosen {
        containers.entry(name).or_default().push(ContainerAction::Update);
    }
    Ok(login)
}

/// What WUD knows, and what it calls the part that installs updates.
async fn known_and_updater(wud: &Wud) -> Result<(HashMap<String, Known>, String)> {
    Ok((wud.known().await?, wud.updater().await?.id))
}

fn ask_login(port: Option<u16>) -> Result<Login, InquireError> {
    let port: u16 = match port {
        Some(port) => port,
        None => inquire::CustomType::new("The port of What's Up Docker on this PC:").prompt()?,
    };
    Ok(Login {
        address: SocketAddr::from(([127, 0, 0, 1], port)),
        user: Text::new("Your user name for What's Up Docker:")
            .with_help_message("leave it empty if it has no login")
            .prompt()?,
        password: Password::new("And the password:")
            .with_display_mode(PasswordDisplayMode::Masked)
            .with_help_message("kept in a file that only root can read")
            .without_confirmation()
            .prompt()?,
    })
}

/// The containers there are, and those in the settings that are gone now.
fn container_lines(old: &Allowed, found: &[Found]) -> Vec<(Choice<String>, bool)> {
    let here = found.iter().map(|c| (c.name.clone(), c.state.as_str()));
    let gone = old
        .keys()
        .filter(|name| !found.iter().any(|c| c.name == **name))
        .map(|name| (name.clone(), "not found"));
    here.chain(gone)
        .map(|(name, state)| {
            let ticked = old.contains_key(&name);
            let label = format!("{name} ({state})");
            (Choice { value: name, label }, ticked)
        })
        .collect()
}

fn suggests_restart_only(old: &Allowed, name: &str) -> bool {
    match old.get(name) {
        // Also for a mix that was written by hand: never suggest more than there was.
        Some(actions) => !ContainerAction::BASIC
            .iter()
            .all(|action| actions.contains(action)),
        None => KEEPS_THE_INTERNET_UP
            .iter()
            .any(|known| name.to_lowercase().contains(known)),
    }
}

fn rights(chosen: Vec<String>, restart_only: &[String]) -> Allowed {
    chosen
        .into_iter()
        .map(|name| {
            let actions = if restart_only.contains(&name) {
                vec![ContainerAction::Restart]
            } else {
                ContainerAction::BASIC.to_vec()
            };
            (name, actions)
        })
        .collect()
}

/// Whose apps they are.
struct Person {
    name: String,
    home: String,
}

impl Person {
    /// The one in the settings, or else the one who runs this. `None` on a PC without a desktop.
    fn at_this_desktop(before: Option<&str>) -> Option<Self> {
        let has_desktop = ["/usr/share/wayland-sessions", "/usr/share/xsessions"]
            .iter()
            .any(|folder| std::fs::read_dir(folder).is_ok_and(|mut files| files.next().is_some()));
        let name = before
            .map(str::to_owned)
            .or_else(|| std::env::var("SUDO_USER").ok())
            .filter(|name| has_desktop && name != "root")?;
        let people = std::fs::read_to_string("/etc/passwd").ok()?;
        let home = home_of(&people, &name)?;
        Some(Self { name, home })
    }
}

fn home_of(people: &str, name: &str) -> Option<String> {
    people
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields.len() == 7 && fields[0] == name)
        .map(|fields| fields[5].to_owned())
}

fn ask_apps(old: &Apps, installed: &[Installed], person: &str) -> Result<Apps, InquireError> {
    let gone: Vec<_> = old
        .iter()
        .filter(|(id, _)| !installed.iter().any(|known| known.id == **id))
        .map(|(id, name)| (id.clone(), name.clone(), " (not found)"))
        .collect();
    // The ones that are ticked already come first: there can be a lot of apps.
    let (ticked, others): (Vec<_>, Vec<_>) = installed
        .iter()
        .map(|app| (app.id.clone(), app.name.clone(), ""))
        .chain(gone)
        .partition(|(id, ..)| old.contains_key(id));
    let lines: Vec<_> = ticked
        .into_iter()
        .chain(others)
        .map(|(id, name, note)| {
            let is_ticked = old.contains_key(&id);
            let label = format!("{name}{note}");
            (
                Choice {
                    value: (id, name),
                    label,
                },
                is_ticked,
            )
        })
        .collect();
    if lines.is_empty() {
        return Ok(Apps::new());
    }
    let question = format!("Which apps may they open on {person}'s desktop? Type to search.");
    Ok(tick(&question, lines)?.into_iter().collect())
}

/// Whether they may press keys, and in which apps they may type.
fn ask_keys(config: &Config, installed: &[Installed]) -> Result<(bool, Vec<String>), InquireError> {
    let none = (false, Vec::new());
    let lines = typing_lines(config, installed);
    if lines.is_empty() {
        return Ok(none);
    }
    println!("\nKeys only go to the apps you just picked, never to a terminal or a locked screen.");
    let keys = Confirm::new("May they use the arrow keys, Enter, Tab and a few more in them?")
        .with_default(config.keys)
        .prompt()?;
    if !keys {
        return Ok(none);
    }
    println!("\nWhoever can type in an app can do most of what you can do in it.");
    Ok((true, tick("In which ones may they type, too?", lines)?))
}

/// Whether they may use the mouse.
fn ask_mouse(config: &Config, installed: &[Installed]) -> Result<bool, InquireError> {
    // The same apps as for typing
    if typing_lines(config, installed).is_empty() {
        return Ok(false);
    }
    println!(
        "\nThe mouse moves everywhere, but it only clicks and scrolls in the apps you picked, never in a\n\
         terminal or on a locked screen. In a file manager, a click can also open or delete files."
    );
    Confirm::new("May they use the mouse, with a trackpad on the Remote?")
        .with_default(config.mouse)
        .prompt()
}

/// The apps to type in. No terminals, and a warning for what has one inside.
fn typing_lines(config: &Config, installed: &[Installed]) -> Vec<(Choice<String>, bool)> {
    config
        .apps
        .iter()
        .filter_map(|(id, name)| {
            let app = installed.iter().find(|app| app.id == *id);
            if app.is_some_and(|app| app.is_terminal) {
                return None;
            }
            let warning = if app.is_some_and(|app| app.has_terminal) {
                " (has a terminal inside: better not)"
            } else {
                ""
            };
            let choice = Choice {
                value: id.clone(),
                label: format!("{name}{warning}"),
            };
            Some((choice, config.typing.contains(id)))
        })
        .collect()
}

fn summary(config: &Config) -> String {
    let list = |items: Vec<String>| {
        if items.is_empty() {
            "none".to_owned()
        } else {
            items.join(", ")
        }
    };
    let remotes = config.allowed.iter().filter(|address| !address.is_loopback());
    let mut text = format!(
        "Remotes:     {}\nPower:       {}\nContainers:  ",
        list(remotes.map(ToString::to_string).collect()),
        list(
            config
                .power
                .iter()
                .map(|a| power_name(*a).to_lowercase())
                .collect()
        ),
    );
    if config.containers.is_empty() {
        text += "none";
    }
    for (line, (name, actions)) in config.containers.iter().enumerate() {
        if line > 0 {
            text += "\n             ";
        }
        let names: Vec<_> = actions.iter().map(|action| action.name()).collect();
        text += &format!("{name}: {}", names.join(", "));
    }
    let apps: Vec<_> = config.apps.values().cloned().collect();
    let typing = config.typing.iter().filter_map(|id| config.apps.get(id).cloned());
    format!(
        "{text}\nApps:        {}\nKeys:        {}\nTyping in:   {}\nMouse:       {}\n",
        list(apps),
        if config.keys { "yes" } else { "no" },
        list(typing.collect()),
        if config.mouse { "yes" } else { "no" },
    )
}

/// The helpers only run when there is something for them to do.
fn restart(config: &Config, old: &Config) -> Result<()> {
    restart_apps(config, old)?;
    if config.containers.is_empty() {
        systemctl(&["disable", "--now", "briareos-containers"])?;
    } else {
        systemctl(&["enable", "briareos-containers"])?;
        systemctl(&["restart", "briareos-containers"])?;
    }
    systemctl(&["restart", "briareos-agent"])
}

/// The apps helper belongs to a person, so their own systemd runs it.
fn restart_apps(config: &Config, old: &Config) -> Result<()> {
    let theirs = |name: &str| format!("--machine={name}@.host");
    let Some(name) = &config.desktop_user else {
        if let Some(name) = &old.desktop_user {
            systemctl(&["--user", &theirs(name), "disable", "--now", APPS])?;
            std::fs::remove_file(APPS_FOLDER).ok();
        }
        return Ok(());
    };
    // Theirs to write in, and in the agent's group, so the agent can reach what's in it.
    let folder =
        format!("# Made by: briareos-agent configure\nd /run/briareos-apps 2750 {name} briareos -\n");
    std::fs::write(APPS_FOLDER, folder)?;
    run_quietly("systemd-tmpfiles", &["--create", APPS_FOLDER])?;
    systemctl(&["--user", &theirs(name), "daemon-reload"])?;
    systemctl(&["--user", &theirs(name), "enable", APPS])?;
    systemctl(&["--user", &theirs(name), "restart", APPS])
}

fn systemctl(arguments: &[&str]) -> Result<()> {
    run_quietly("systemctl", &[&["--quiet"], arguments].concat())
}

fn run_quietly(program: &str, arguments: &[&str]) -> Result<()> {
    let done = Command::new(program)
        .args(arguments)
        .status()
        .with_context(|| format!("can't run {program}"))?;
    if !done.success() {
        bail!(
            "the settings are saved, but this failed: {program} {}",
            arguments.join(" ")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, state: &str) -> Found {
        Found {
            name: name.to_owned(),
            state: state.to_owned(),
            up_for: None,
            unhealthy: false,
            wud_port: None,
        }
    }

    #[test]
    fn shows_the_current_choices() {
        let old = Allowed::from([
            ("jellyfin".to_owned(), ContainerAction::BASIC.to_vec()),
            ("old-one".to_owned(), ContainerAction::BASIC.to_vec()),
        ]);
        let lines: Vec<_> =
            container_lines(&old, &[found("homepage", "running"), found("jellyfin", "exited")])
                .into_iter()
                .map(|(choice, ticked)| (choice.label, ticked))
                .collect();
        assert_eq!(
            lines,
            [
                ("homepage (running)".to_owned(), false),
                ("jellyfin (exited)".to_owned(), true),
                ("old-one (not found)".to_owned(), true),
            ]
        );
    }

    #[test]
    fn suggests_the_safe_choice() {
        let old = Allowed::from([
            ("jellyfin".to_owned(), ContainerAction::BASIC.to_vec()),
            ("adguard-two".to_owned(), ContainerAction::BASIC.to_vec()),
            ("by-hand".to_owned(), vec![ContainerAction::Start]),
        ]);
        assert!(suggests_restart_only(&old, "AdGuardHome"));
        assert!(!suggests_restart_only(&old, "radarr"));
        // What was chosen before wins
        assert!(!suggests_restart_only(&old, "adguard-two"));
        assert!(suggests_restart_only(&old, "by-hand"));
    }

    #[test]
    fn says_what_will_be_saved() {
        let config = Config {
            listen: ([0, 0, 0, 0], 9180).into(),
            allowed: vec![[127, 0, 0, 1].into(), [192, 168, 50, 52].into()],
            power: vec![Action::Restart, Action::PowerOff],
            containers: rights(
                vec!["jellyfin".to_owned(), "adguardhome".to_owned()],
                &["adguardhome".to_owned()],
            ),
            desktop_user: Some("me".to_owned()),
            apps: apps::tests::allowed(),
            keys: true,
            typing: vec!["org.gnome.Nautilus.desktop".to_owned()],
            mouse: true,
        };
        assert_eq!(
            summary(&config),
            "Remotes:     192.168.50.52\n\
             Power:       restart, power off\n\
             Containers:  adguardhome: restart\n             jellyfin: start, stop, restart\n\
             Apps:        My Game, Files\n\
             Keys:        yes\n\
             Typing in:   Files\n\
             Mouse:       yes\n"
        );
    }

    #[test]
    fn offers_no_typing_in_a_terminal() {
        let app = |id: &str, is_terminal, has_terminal| Installed {
            id: id.to_owned(),
            name: id.to_owned(),
            is_terminal,
            has_terminal,
            back: None,
            window_name: None,
        };
        let installed = [
            app("code", false, true),
            app("files", false, false),
            app("term", true, false),
        ];
        let config = Config {
            listen: ([0, 0, 0, 0], 9180).into(),
            allowed: Vec::new(),
            power: Vec::new(),
            containers: Allowed::new(),
            desktop_user: None,
            apps: installed.iter().map(|a| (a.id.clone(), a.name.clone())).collect(),
            keys: true,
            typing: vec!["files".to_owned(), "term".to_owned()],
            mouse: false,
        };
        let lines: Vec<_> = typing_lines(&config, &installed)
            .into_iter()
            .map(|(choice, ticked)| (choice.label, ticked))
            .collect();
        assert_eq!(
            lines,
            [
                ("code (has a terminal inside: better not)".to_owned(), false),
                ("files".to_owned(), true),
            ]
        );
    }

    #[test]
    fn finds_someones_home() {
        let people = "root:x:0:0:root:/root:/bin/bash\nme:x:1000:1000:Me,,,:/home/me:/bin/bash\n";
        assert_eq!(home_of(people, "me").as_deref(), Some("/home/me"));
        assert_eq!(home_of(people, "m"), None);
    }
}
