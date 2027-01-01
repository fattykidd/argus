//! The second press that a risky action needs.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

/// How long a press waits for the second one.
const CONFIRM_WITHIN: Duration = Duration::from_secs(5);
/// A second press sooner than this is a bouncing button or a repeated message.
const TOO_SOON: Duration = Duration::from_millis(400);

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
pub struct Confirmation<A> {
    waiting: Mutex<Option<(A, Instant)>>,
}

impl<A> Default for Confirmation<A> {
    fn default() -> Self {
        Self {
            waiting: Mutex::new(None),
        }
    }
}

impl<A: PartialEq> Confirmation<A> {
    pub fn press(&self, action: A, needs_second_press: bool, now: Instant) -> Press {
        let mut waiting = self
            .waiting
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ask_again = Press::PressAgain {
            within_seconds: CONFIRM_WITHIN.as_secs(),
        };

        // Any other press calls off the one that was waiting.
        let first = waiting.take().filter(|(waiting_for, _)| *waiting_for == action);
        if !needs_second_press {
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

#[cfg(test)]
mod tests {
    use super::*;

    const AGAIN: Press = Press::PressAgain { within_seconds: 5 };

    fn after(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn a_harmless_action_needs_one_press() {
        let confirmation = Confirmation::default();
        assert_eq!(
            confirmation.press("sleep", false, Instant::now()),
            Press::Accepted
        );
    }

    #[test]
    fn a_risky_action_needs_two_presses_in_time() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press("restart", true, start), AGAIN);
        assert_eq!(
            confirmation.press("restart", true, after(start, 2000)),
            Press::Accepted
        );
        // The next one starts over
        assert_eq!(confirmation.press("restart", true, after(start, 3000)), AGAIN);
    }

    #[test]
    fn a_late_second_press_starts_over() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press("off", true, start), AGAIN);
        assert_eq!(confirmation.press("off", true, after(start, 5001)), AGAIN);
        assert_eq!(
            confirmation.press("off", true, after(start, 7000)),
            Press::Accepted
        );
    }

    #[test]
    fn a_bouncing_button_does_not_confirm() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press("restart", true, start), AGAIN);
        assert_eq!(confirmation.press("restart", true, after(start, 50)), AGAIN);
        assert_eq!(
            confirmation.press("restart", true, after(start, 1500)),
            Press::Accepted
        );
    }

    #[test]
    fn a_different_press_calls_off_the_first() {
        let (confirmation, start) = (Confirmation::default(), Instant::now());
        assert_eq!(confirmation.press("restart", true, start), AGAIN);
        assert_eq!(confirmation.press("off", true, after(start, 1000)), AGAIN);
        assert_eq!(confirmation.press("restart", true, after(start, 2000)), AGAIN);
        assert_eq!(
            confirmation.press("sleep", false, after(start, 2500)),
            Press::Accepted
        );
        assert_eq!(confirmation.press("restart", true, after(start, 3000)), AGAIN);
    }
}
