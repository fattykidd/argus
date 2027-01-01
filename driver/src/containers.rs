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

    /// Whether something is going on that deserves a closer look.
    pub fn is_busy(&self, now: Instant) -> bool {
        self.waiting.as_ref().is_some_and(|(_, _, until)| now < *until)
            || matches!(&self.reading, Some(Ok(all)) if all.iter().any(|c| c.busy.is_some()))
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
        None => {}
    }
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
            actions: ContainerAction::ALL.to_vec(),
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
}
