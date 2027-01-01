//! `argus-agent configure`: asks what a Remote may do here, and saves the answers.

use std::collections::HashMap;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use inquire::validator::Validation;
use inquire::{Confirm, InquireError, MultiSelect, Password, PasswordDisplayMode, Text};

use crate::config::Config;
use crate::containers::Allowed;
use crate::docker::{ContainerAction, Docker, Found};
use crate::power::Action;
use crate::wud::{Known, Login, Wud};

const KEYS: &str = "up and down to move, space to tick, enter to go on";
/// Stopping one of these can take the internet down with it, so suggest restart only.
const KEEPS_THE_INTERNET_UP: [&str; 4] = ["adguard", "pihole", "pi-hole", "unbound"];

pub async fn run(path: &Path, wud_path: &Path) -> Result<()> {
    if std::fs::metadata("/proc/self")?.uid() != 0 {
        bail!("run this with sudo: sudo /usr/local/bin/argus-agent configure");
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
    restart(&new)?;
    println!(
        "Saved, and the agent is using it. The old settings are in {}.bak.",
        path.display()
    );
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
    text + "\n"
}

/// The helper only runs when there are containers to control.
fn restart(config: &Config) -> Result<()> {
    if config.containers.is_empty() {
        systemctl(&["disable", "--now", "argus-containers"])?;
    } else {
        systemctl(&["enable", "argus-containers"])?;
        systemctl(&["restart", "argus-containers"])?;
    }
    systemctl(&["restart", "argus-agent"])
}

fn systemctl(arguments: &[&str]) -> Result<()> {
    let done = Command::new("systemctl")
        .arg("--quiet")
        .args(arguments)
        .status()
        .context("can't run systemctl")?;
    if !done.success() {
        bail!(
            "the settings are saved, but this failed: systemctl {}",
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
        };
        assert_eq!(
            summary(&config),
            "Remotes:     192.168.50.52\n\
             Power:       restart, power off\n\
             Containers:  adguardhome: restart\n             jellyfin: start, stop, restart\n"
        );
    }
}
