//! What the container tiles show. No network here, so it's easy to test.

use std::time::{Duration, Instant};

use crate::agent::{AgentError, Container, ContainerAction, Press};

/// The last answer of the agent about its containers.
pub type Reading = Result<Vec<Container>, AgentError>;

#[derive(Debug, Default)]
pub struct Containers {
    reading: Option<Reading>,
    /// The press that waits for a second one, and until when.
    waiting: Option<(String, ContainerAction, Instant)>,
}

impl Containers {
    pub fn read(&mut self, reading: Reading) {
        self.reading = Some(reading);
    }

    pub fn pressed(&mut self, name: &str, action: ContainerAction, press: Press, now: Instant) {
        self.waiting = match press {
            Press::PressAgain { within_seconds } => {
                Some((name.to_owned(), action, now + Duration::from_secs(within_seconds)))
            }
            Press::Accepted => None,
        };
        // The next answer of the agent says the same. This is for the moment until then.
        if press == Press::Accepted
            && let Some(Ok(containers)) = &mut self.reading
            && let Some(container) = containers.iter_mut().find(|c| c.name == name)
        {
            container.busy = Some(action);
        }
    }

    pub fn checking(&mut self) {
        // As with a press: the next answer of the agent says the same.
        if let Some(Ok(containers)) = &mut self.reading {
            for container in containers.iter_mut().filter(|c| c.may_update()) {
                container.is_checking = true;
            }
        }
    }

    /// One line about all the updates there are.
    pub fn updates_text(&self) -> String {
        let containers = match &self.reading {
            None => return "Checking".to_owned(),
            Some(Err(AgentError::NoAnswer)) => return "The PC is off".to_owned(),
            Some(Err(_)) => return "No word from Docker".to_owned(),
            Some(Ok(containers)) => containers,
        };
        let known: Vec<_> = containers.iter().filter_map(|c| c.has_update).collect();
        if containers.iter().any(|c| c.is_checking) {
            return "Checking".to_owned();
        }
        match (
            known.len(),
            known.iter().filter(|has_update| **has_update).count(),
        ) {
            (0, _) => "No word from WUD".to_owned(),
            (_, 0) => "Up to date".to_owned(),
            (_, 1) => "1 update ready".to_owned(),
            (_, count) => format!("{count} updates ready"),
        }
    }

    /// Whether something is going on that deserves a closer look.
    pub fn is_busy(&self, now: Instant) -> bool {
        self.waiting.as_ref().is_some_and(|(_, _, until)| now < *until)
            || matches!(&self.reading, Some(Ok(all)) if all.iter().any(|c| c.busy.is_some() || c.is_checking))
    }

    pub fn text(&self, name: &str, now: Instant) -> String {
        if let Some((_, action, _)) = self
            .waiting
            .as_ref()
            .filter(|(waiting_for, _, until)| waiting_for == name && now < *until)
        {
            return format!("Press again to {} {name}", action.name());
        }
        match &self.reading {
            None => "Checking".to_owned(),
            Some(Err(AgentError::NoAnswer)) => "The PC is off".to_owned(),
            Some(Err(_)) => "No word from Docker".to_owned(),
            Some(Ok(containers)) => containers
                .iter()
                .find(|container| container.name == name)
                .map_or_else(|| "Not allowed on the PC".to_owned(), describe),
        }
    }
}

fn describe(container: &Container) -> String {
    match container.busy {
        Some(ContainerAction::Start) => return "Starting".to_owned(),
        Some(ContainerAction::Stop) => return "Stopping".to_owned(),
        Some(ContainerAction::Restart) => return "Restarting".to_owned(),
        Some(ContainerAction::Update) => return "Updating".to_owned(),
        None => {}
    }
    let state = state(container);
    match container.has_update {
        Some(true) => format!("{state}. Update ready"),
        _ => state,
    }
}

fn state(container: &Container) -> String {
    match container.state.as_str() {
        "running" => {
            let state = if container.unhealthy {
                "Unhealthy"
            } else {
                "Running"
            };
            match &container.up_for {
                Some(up_for) => format!("{state}, {up_for}"),
                None => state.to_owned(),
            }
        }
        "paused" => "Paused".to_owned(),
        // Docker's own doing, over and over, because it keeps failing
        "restarting" => "Keeps crashing".to_owned(),
        "missing" => "Not found".to_owned(),
        _ => "Stopped".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jellyfin(state: &str) -> Container {
        Container {
            name: "jellyfin".to_owned(),
            state: state.to_owned(),
            up_for: (state == "running").then(|| "3 days".to_owned()),
            unhealthy: false,
            busy: None,
            actions: vec![ContainerAction::Restart, ContainerAction::Update],
            has_update: Some(false),
            is_checking: false,
        }
    }

    #[test]
    fn words_the_state() {
        let now = Instant::now();
        let mut containers = Containers::default();
        assert_eq!(containers.text("jellyfin", now), "Checking");
        for (state, text) in [
            ("running", "Running, 3 days"),
            ("exited", "Stopped"),
            ("created", "Stopped"),
            ("restarting", "Keeps crashing"),
            ("missing", "Not found"),
        ] {
            containers.read(Ok(vec![jellyfin(state)]));
            assert_eq!(containers.text("jellyfin", now), text);
        }
        containers.read(Ok(vec![Container {
            unhealthy: true,
            ..jellyfin("running")
        }]));
        assert_eq!(containers.text("jellyfin", now), "Unhealthy, 3 days");
        assert_eq!(containers.text("radarr", now), "Not allowed on the PC");
        containers.read(Err(AgentError::NoAnswer));
        assert_eq!(containers.text("jellyfin", now), "The PC is off");
    }

    #[test]
    fn asks_for_a_second_press_by_name() {
        let now = Instant::now();
        let mut containers = Containers::default();
        containers.read(Ok(vec![
            jellyfin("running"),
            Container {
                name: "radarr".to_owned(),
                ..jellyfin("running")
            },
        ]));
        let again = Press::PressAgain { within_seconds: 5 };
        containers.pressed("jellyfin", ContainerAction::Stop, again, now);
        assert_eq!(containers.text("jellyfin", now), "Press again to stop jellyfin");
        assert_eq!(containers.text("radarr", now), "Running, 3 days");
        assert!(containers.is_busy(now));
        let later = now + Duration::from_secs(5);
        assert_eq!(containers.text("jellyfin", later), "Running, 3 days");
        assert!(!containers.is_busy(later));
    }

    #[test]
    fn says_at_once_what_is_being_done() {
        let now = Instant::now();
        let mut containers = Containers::default();
        containers.read(Ok(vec![jellyfin("running")]));
        containers.pressed("jellyfin", ContainerAction::Restart, Press::Accepted, now);
        assert_eq!(containers.text("jellyfin", now), "Restarting");
        assert!(containers.is_busy(now));
        containers.read(Ok(vec![jellyfin("running")]));
        assert!(!containers.is_busy(now));
    }

    #[test]
    fn counts_the_updates() {
        let now = Instant::now();
        let mut containers = Containers::default();
        let with = |name: &str, has_update| Container {
            name: name.to_owned(),
            has_update,
            ..jellyfin("running")
        };
        for (first, second, text) in [
            (None, None, "No word from WUD"),
            (None, Some(false), "Up to date"),
            (Some(true), Some(false), "1 update ready"),
            (Some(true), Some(true), "2 updates ready"),
        ] {
            containers.read(Ok(vec![with("jellyfin", first), with("vproc", second)]));
            assert_eq!(containers.updates_text(), text);
        }
        assert_eq!(containers.text("vproc", now), "Running, 3 days. Update ready");
        containers.checking();
        assert_eq!(containers.updates_text(), "Checking");
        assert!(containers.is_busy(now));
        containers.pressed("vproc", ContainerAction::Update, Press::Accepted, now);
        assert_eq!(containers.text("vproc", now), "Updating");
    }
}
