//! What the status line and the switch show. No network here, so it's easy to test.

use std::time::{Duration, Instant};

use crate::agent::{Action, AgentError, Press, Status};

/// The last answer of the agent.
pub type Reading = Result<Status, AgentError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Doing {
    PressAgain(Action),
    Waking,
    Going(Action),
}

/// Something that was just asked for, and how long to wait for it.
#[derive(Clone, Copy, Debug)]
struct Notice {
    doing: Doing,
    until: Instant,
}

#[derive(Debug)]
pub struct Display {
    /// What the PC is called on the Remote.
    name: String,
    reading: Option<Reading>,
    notice: Option<Notice>,
}

impl Display {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            reading: None,
            notice: None,
        }
    }

    /// Take in a new answer of the agent.
    pub fn read(&mut self, reading: Reading, now: Instant) {
        let was_up = self.uptime();
        self.reading = Some(reading);
        let Some(notice) = self.notice else { return };
        let arrived = match notice.doing {
            Doing::PressAgain(_) => false,
            Doing::Waking => self.is_on(),
            // A restart is done when the PC has been up for less time than before.
            Doing::Going(Action::Restart) => {
                matches!((was_up, self.uptime()), (Some(before), Some(after)) if after < before)
                    || (was_up.is_none() && self.is_on())
            }
            Doing::Going(_) => !self.is_on(),
        };
        if arrived || now >= notice.until {
            self.notice = None;
        }
    }

    pub fn woken(&mut self, now: Instant) {
        if !self.is_on() {
            self.set(Doing::Waking, Duration::from_secs(180), now);
        }
    }

    pub fn pressed(&mut self, action: Action, press: Press, now: Instant) {
        match press {
            Press::PressAgain { within_seconds } => {
                self.set(
                    Doing::PressAgain(action),
                    Duration::from_secs(within_seconds),
                    now,
                );
            }
            Press::Accepted => self.set(Doing::Going(action), Duration::from_secs(180), now),
        }
    }

    fn set(&mut self, doing: Doing, wait: Duration, now: Instant) {
        self.notice = Some(Notice {
            doing,
            until: now + wait,
        });
    }

    /// Whether something is going on that deserves a closer look.
    pub fn is_busy(&self, now: Instant) -> bool {
        self.notice.is_some_and(|notice| now < notice.until)
    }

    pub fn is_on(&self) -> bool {
        // An agent that refuses us is still a PC that is on.
        !matches!(self.reading, None | Some(Err(AgentError::NoAnswer)))
    }

    fn uptime(&self) -> Option<u64> {
        self.reading
            .as_ref()?
            .as_ref()
            .ok()
            .map(|status| status.uptime_seconds)
    }

    pub fn text(&self, now: Instant) -> String {
        if let Some(notice) = self.notice.filter(|notice| now < notice.until) {
            return match notice.doing {
                // Names the PC, so a button on the wrong page is noticed in time.
                Doing::PressAgain(Action::PowerOff) => format!("Press again to power off {}", self.name),
                Doing::PressAgain(_) => format!("Press again to restart {}", self.name),
                Doing::Waking => "Waking up".to_owned(),
                Doing::Going(Action::Sleep) => "Going to sleep".to_owned(),
                Doing::Going(Action::Restart) => "Restarting".to_owned(),
                Doing::Going(Action::PowerOff) => "Turning off".to_owned(),
            };
        }
        match &self.reading {
            None => "Checking".to_owned(),
            Some(Ok(status)) => format!("On, up {}", duration(status.uptime_seconds)),
            Some(Err(AgentError::NoAnswer)) => "Off".to_owned(),
            Some(Err(AgentError::WrongToken)) => "On, but the token is wrong".to_owned(),
            Some(Err(AgentError::WrongFingerprint)) => "On, but the fingerprint is wrong".to_owned(),
            Some(Err(AgentError::NotAllowed)) => "On, but this Remote isn't allowed".to_owned(),
            Some(Err(AgentError::NobodyThere | AgentError::OtherInFront | AgentError::Other(_))) => {
                "On, but the agent has a problem".to_owned()
            }
        }
    }
}

/// The biggest unit that fits: minutes, hours or days.
fn duration(seconds: u64) -> String {
    let (count, unit) = match seconds {
        0..3600 => (seconds / 60, "minute"),
        3600..86400 => (seconds / 3600, "hour"),
        _ => (seconds / 86400, "day"),
    };
    format!("{count} {unit}{}", if count == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn up(uptime_seconds: u64) -> Reading {
        Ok(Status {
            name: "debbie".to_owned(),
            uptime_seconds,
            mac_addresses: Vec::new(),
        })
    }

    fn after(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn words_the_uptime() {
        assert_eq!(duration(59), "0 minutes");
        assert_eq!(duration(60), "1 minute");
        assert_eq!(duration(7 * 3600 + 5), "7 hours");
        assert_eq!(duration(533_969), "6 days");
    }

    #[test]
    fn asks_for_a_second_press_and_then_forgets() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(up(7200), now);
        assert_eq!(display.text(now), "On, up 2 hours");
        display.pressed(Action::Restart, Press::PressAgain { within_seconds: 5 }, now);
        assert_eq!(display.text(after(now, 4)), "Press again to restart Debbie");
        assert_eq!(display.text(after(now, 5)), "On, up 2 hours");
        display.pressed(Action::PowerOff, Press::PressAgain { within_seconds: 5 }, now);
        assert_eq!(display.text(now), "Press again to power off Debbie");
    }

    #[test]
    fn follows_a_restart() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(up(7200), now);
        display.pressed(Action::Restart, Press::Accepted, now);
        // Still answering, on its way down
        display.read(up(7202), after(now, 2));
        assert_eq!(display.text(after(now, 2)), "Restarting");
        display.read(Err(AgentError::NoAnswer), after(now, 10));
        assert_eq!(display.text(after(now, 10)), "Restarting");
        display.read(up(20), after(now, 60));
        assert_eq!(display.text(after(now, 60)), "On, up 0 minutes");
    }

    #[test]
    fn follows_a_quick_restart_it_never_saw_go_down() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(up(7200), now);
        display.pressed(Action::Restart, Press::Accepted, now);
        display.read(up(15), after(now, 30));
        assert!(!display.is_busy(after(now, 30)));
    }

    #[test]
    fn follows_sleep_and_wake() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(up(7200), now);
        display.pressed(Action::Sleep, Press::Accepted, now);
        assert_eq!(display.text(now), "Going to sleep");
        display.read(Err(AgentError::NoAnswer), after(now, 5));
        assert_eq!(display.text(after(now, 5)), "Off");
        display.woken(after(now, 60));
        assert_eq!(display.text(after(now, 60)), "Waking up");
        display.read(Err(AgentError::NoAnswer), after(now, 62));
        assert_eq!(display.text(after(now, 62)), "Waking up");
        display.read(up(7260), after(now, 65));
        assert_eq!(display.text(after(now, 65)), "On, up 2 hours");
    }

    #[test]
    fn gives_up_waiting_for_a_pc_that_does_not_wake() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(Err(AgentError::NoAnswer), now);
        display.woken(now);
        assert_eq!(display.text(after(now, 180)), "Off");
    }

    #[test]
    fn waking_a_pc_that_is_on_changes_nothing() {
        let (mut display, now) = (Display::new("Debbie"), Instant::now());
        display.read(up(60), now);
        display.woken(now);
        assert_eq!(display.text(now), "On, up 1 minute");
    }
}
