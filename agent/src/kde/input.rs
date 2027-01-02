//! Keys and the mouse on KDE, through the same door that KDE Connect uses.
//!
//! This only passes things on. Whether they're allowed is decided before they get here.

use anyhow::{Context, Result, bail};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};

use self::protocol::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use crate::apps::{Key, MouseButton};

/// Made from KDE's own description, which comes along in fake-input.xml.
mod protocol {
    #![allow(missing_docs, clippy::all, clippy::pedantic)]
    use wayland_client;

    pub mod __interfaces {
        wayland_scanner::generate_interfaces!("src/kde/fake-input.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("src/kde/fake-input.xml");
}

/// From this version on it takes letters, and not only places on a keyboard.
const TAKES_LETTERS: u32 = 6;

const PRESSED: u32 = 1;
const RELEASED: u32 = 0;
const VERTICAL: u32 = 0;
const HORIZONTAL: u32 = 1;

/// The places on a keyboard, as Linux numbers them. These are the same in every language.
mod place {
    pub const ESCAPE: u32 = 1;
    pub const BACKSPACE: u32 = 14;
    pub const TAB: u32 = 15;
    pub const ENTER: u32 = 28;
    pub const CTRL: u32 = 29;
    pub const F: u32 = 33;
    pub const SHIFT: u32 = 42;
    pub const ALT: u32 = 56;
    pub const F6: u32 = 64;
    pub const UP: u32 = 103;
    pub const LEFT: u32 = 105;
    pub const RIGHT: u32 = 106;
    pub const DOWN: u32 = 108;
    pub const LEFT_BUTTON: u32 = 0x110;
    pub const RIGHT_BUTTON: u32 = 0x111;
}

struct Nothing;

impl Dispatch<WlRegistry, GlobalListContents> for Nothing {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Nothing: ignore OrgKdeKwinFakeInput);

pub struct Input {
    device: OrgKdeKwinFakeInput,
    queue: EventQueue<Nothing>,
}

impl Input {
    pub fn connect() -> Result<Self> {
        let connection = Connection::connect_to_env().context("can't reach the screen")?;
        let (globals, mut queue) = registry_queue_init::<Nothing>(&connection)?;
        let device: OrgKdeKwinFakeInput = globals
            .bind(&queue.handle(), 4..=TAKES_LETTERS, ())
            .context("KWin doesn't take keys from Briareos")?;
        device.authenticate(
            "Briareos".to_owned(),
            "To control this PC from a Remote".to_owned(),
        );
        queue.roundtrip(&mut Nothing)?;
        Ok(Self { device, queue })
    }

    pub fn press(&mut self, key: Key, times: u8) -> Result<()> {
        let places: &[u32] = match key {
            Key::Up => &[place::UP],
            Key::Down => &[place::DOWN],
            Key::Left => &[place::LEFT],
            Key::Right => &[place::RIGHT],
            Key::Enter => &[place::ENTER],
            Key::Escape | Key::Back => &[place::ESCAPE],
            Key::ParentFolder => &[place::ALT, place::UP],
            Key::PreviousPage => &[place::ALT, place::LEFT],
            Key::Backspace => &[place::BACKSPACE],
            Key::NextField => &[place::TAB],
            Key::PreviousField => &[place::SHIFT, place::TAB],
            Key::NextSection => &[place::F6],
            Key::Find => &[place::CTRL, place::F],
        };
        for _ in 0..times {
            for place in places {
                self.device.keyboard_key(*place, PRESSED);
            }
            for place in places.iter().rev() {
                self.device.keyboard_key(*place, RELEASED);
            }
        }
        self.finish()
    }

    pub fn type_text(&mut self, text: &str) -> Result<()> {
        if wayland_client::Proxy::version(&self.device) < TAKES_LETTERS {
            bail!("this version of KDE can't type from afar");
        }
        for letter in text.chars() {
            let symbol = symbol(letter);
            self.device.keyboard_keysym(symbol, PRESSED);
            self.device.keyboard_keysym(symbol, RELEASED);
        }
        self.finish()
    }

    pub fn move_by(&mut self, x: f64, y: f64) -> Result<()> {
        self.device.pointer_motion(x, y);
        self.finish()
    }

    pub fn move_to(&mut self, (x, y): (f64, f64)) -> Result<()> {
        self.device.pointer_motion_absolute(x, y);
        self.finish()
    }

    pub fn button(&mut self, button: MouseButton, is_down: bool) -> Result<()> {
        let button = match button {
            MouseButton::Left => place::LEFT_BUTTON,
            MouseButton::Right => place::RIGHT_BUTTON,
        };
        self.device
            .button(button, if is_down { PRESSED } else { RELEASED });
        self.finish()
    }

    pub fn scroll(&mut self, x: f64, y: f64) -> Result<()> {
        for (axis, distance) in [(HORIZONTAL, x), (VERTICAL, y)] {
            if distance != 0.0 {
                self.device.axis(axis, distance);
            }
        }
        self.finish()
    }

    /// Wait until KWin has done it all, so that what comes next sees the result.
    fn finish(&mut self) -> Result<()> {
        self.queue
            .roundtrip(&mut Nothing)
            .context("KWin doesn't listen any more")?;
        Ok(())
    }
}

/// The number of a letter or sign in the list that keyboards use.
fn symbol(letter: char) -> u32 {
    match u32::from(letter) {
        // The first ones are the same as everywhere.
        code @ (0x20..=0x7e | 0xa0..=0xff) => code,
        code => 0x0100_0000 | code,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_the_letters() {
        for (letter, number) in [
            ('a', 0x61),
            ('Z', 0x5a),
            ('@', 0x40),
            ('é', 0xe9),
            ('€', 0x0100_20ac),
        ] {
            assert_eq!(symbol(letter), number);
        }
    }
}
