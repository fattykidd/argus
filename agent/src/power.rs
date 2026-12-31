//! Sleep, restart and power off, through the system's own login service (logind).
//!
//! The agent has no rights of its own to do this. The polkit rule in
//! packaging/50-argus.rules allows its user these three things only.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use zbus::proxy;

/// How long a restart or power off waits for the second press.
const CONFIRM_WITHIN: Duration = Duration::from_secs(5);
/// A second press sooner than this is a bouncing button or a repeated message.
const TOO_SOON: Duration = Duration::from_millis(400);

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Sleep,
    Restart,
    PowerOff,
}

impl Action {
    fn needs_second_press(self) -> bool {
        // Power on undoes a sleep, so that one is harmless.
        self != Action::Sleep
    }
}

/// What came of a press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum Press {
    /// Go ahead.
    Accepted,
    /// Nothing happens unless the same press comes again in time.
    PressAgain { within_seconds: u64 },
}

/// Remembers the first press until the second one comes, or time runs out.
#[derive(Default)]
pub struct Confirmation {
    waiting: Mutex<Option<(Action, Instant)>>,
}

impl Confirmation {
    pub fn press(&self, action: Action, now: Instant) -> Press {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ask_again = Press::PressAgain {
            within_seconds: CONFIRM_WITHIN.as_secs(),
        };

        // Any other press calls off the one that was waiting.
        let first = waiting.take().filter(|(waiting_for, _)| *waiting_for == action);
        if !action.needs_second_press() {
            return Press::Accepted;
        }
        match first.map(|(_, since)| (since, now.duration_since(since))) {
            Some((since, passed)) if passed < TOO_SOON => {
                *waiting = Some((action, since));
                ask_again
            }
            Some((_, passed)) if passed <= CONFIRM_WITHIN => Press::Accepted,
            _ => {
                *waiting = Some((action, now));
                ask_again
            }
        }
    }
}

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Logind {
    // `interactive` asks for a password on the screen. Nobody is there to type one.
    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
}

pub async fn carry_out(action: Action) -> Result<()> {
    ask_logind(&zbus::Connection::system().await?, action).await
}

async fn ask_logind(connection: &zbus::Connection, action: Action) -> Result<()> {
    let logind = LogindProxy::new(connection).await?;
    match action {
        Action::Sleep => logind.suspend(false).await?,
        Action::Restart => logind.reboot(false).await?,
        Action::PowerOff => logind.power_off(false).await?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    const AGAIN: Press = Press::PressAgain { within_seconds: 5 };

    fn after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn sleep_needs_one_press() {
        assert_eq!(
            Confirmation::default().press(Action::Sleep, Instant::now()),
            Press::Accepted
        );
    }

    #[test]
    fn restart_needs_two_presses_in_time() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press(Action::Restart, start), AGAIN);
        assert_eq!(
            confirmation.press(Action::Restart, after(start, 2000)),
            Press::Accepted
        );
        // The next one starts over
        assert_eq!(confirmation.press(Action::Restart, after(start, 3000)), AGAIN);
    }

    #[test]
    fn a_late_second_press_starts_over() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press(Action::PowerOff, start), AGAIN);
        assert_eq!(confirmation.press(Action::PowerOff, after(start, 5001)), AGAIN);
        assert_eq!(
            confirmation.press(Action::PowerOff, after(start, 7000)),
            Press::Accepted
        );
    }

    #[test]
    fn a_bouncing_button_does_not_confirm() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press(Action::Restart, start), AGAIN);
        assert_eq!(confirmation.press(Action::Restart, after(start, 50)), AGAIN);
        assert_eq!(
            confirmation.press(Action::Restart, after(start, 1500)),
            Press::Accepted
        );
    }

    #[test]
    fn a_different_press_calls_off_the_first() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press(Action::Restart, start), AGAIN);
        assert_eq!(confirmation.press(Action::PowerOff, after(start, 1000)), AGAIN);
        assert_eq!(confirmation.press(Action::Restart, after(start, 2000)), AGAIN);
    }

    /// Stands in for logind, so the tests don't restart the PC they run on.
    struct FakeLogind(Arc<Mutex<Vec<&'static str>>>);

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogind {
        fn suspend(&self, _interactive: bool) {
            self.0.lock().unwrap().push("suspend");
        }
        fn reboot(&self, _interactive: bool) {
            self.0.lock().unwrap().push("reboot");
        }
        fn power_off(&self, _interactive: bool) {
            self.0.lock().unwrap().push("power off");
        }
    }

    #[tokio::test]
    async fn each_action_asks_logind_for_the_right_thing() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (ours, theirs) = tokio::net::UnixStream::pair().unwrap();
        let fake = zbus::connection::Builder::unix_stream(theirs)
            .server(zbus::Guid::generate())
            .unwrap()
            .p2p()
            .serve_at("/org/freedesktop/login1", FakeLogind(calls.clone()))
            .unwrap()
            .build();
        let agent = zbus::connection::Builder::unix_stream(ours).p2p().build();
        let (_fake, agent) = tokio::try_join!(fake, agent).unwrap();

        for action in [Action::Sleep, Action::Restart, Action::PowerOff] {
            ask_logind(&agent, action).await.unwrap();
        }
        assert_eq!(*calls.lock().unwrap(), ["suspend", "reboot", "power off"]);
    }
}
