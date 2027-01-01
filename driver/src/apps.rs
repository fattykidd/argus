//! The app screen: buttons for the apps and for what goes to the one in front, and a line that
//! says what is open.

use std::time::{Duration, Instant};

use ucr_integration::entity::ui::{ButtonMapping, Item, Page, PhysicalButton, UserInterface};

use crate::agent::{AgentError, Desktop, Press};
use crate::config::{Pc, PcApp};

/// Two buttons next to each other, six rows.
const ON_A_PAGE: usize = 12;
/// How long to say what just happened.
const NEWS: Duration = Duration::from_secs(5);

/// What a button of the screen does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Open(PcApp),
    /// By the agent's name for the key
    Key(&'static str),
    Type(char),
    /// "next" or "previous"
    Window(&'static str),
    Close,
}

/// A button: the command behind it, what it says, and what it does.
///
/// The Remote stores the commands on its buttons, so they have to stay the same.
#[derive(Clone, Debug)]
pub struct Key {
    pub command: String,
    label: String,
    pub action: Action,
}

impl Key {
    fn new(command: impl Into<String>, label: impl Into<String>, action: Action) -> Self {
        Self {
            command: command.into(),
            label: label.into(),
            action,
        }
    }

    fn at(&self, x: u32, y: u32, width: u32) -> Item {
        Item::text(&self.label)
            .command(self.command.as_str())
            .at(x, y)
            .size(width, 1)
    }
}

/// The whole screen of a PC.
pub struct Screen {
    pub keys: Vec<Key>,
    pages: Vec<Page>,
    buttons: Vec<ButtonMapping>,
}

impl Screen {
    pub fn new(pc: &Pc) -> Self {
        let mut screen = Self {
            keys: Vec::new(),
            pages: Vec::new(),
            buttons: Vec::new(),
        };
        let shown: Vec<PcApp> = pc.apps.iter().filter(|app| app.is_shown).cloned().collect();
        screen.add_apps(&shown);
        screen.add_control(pc.can_press);
        if pc.can_press && pc.can_type {
            screen.add_numbers();
            screen.add_letters();
        }
        screen
    }

    pub fn pages(&self) -> UserInterface {
        self.pages
            .iter()
            .cloned()
            .fold(UserInterface::new(), UserInterface::page)
    }

    /// The real buttons of the Remote.
    pub fn buttons(&self) -> Vec<ButtonMapping> {
        self.buttons.clone()
    }

    fn add_apps(&mut self, apps: &[PcApp]) {
        let keys: Vec<Key> = commands(apps)
            .into_iter()
            .map(|(command, app)| Key::new(command, &app.name, Action::Open(app.clone())))
            .collect();
        for (number, keys) in keys.chunks(ON_A_PAGE).enumerate() {
            let name = if number == 0 {
                "Apps".to_owned()
            } else {
                format!("Apps {}", number + 1)
            };
            let page = Page::new(format!("apps-{}", number + 1), name).grid(4, 6);
            self.pages.push((0..).zip(keys).fold(page, |page, (place, key)| {
                page.item(key.at(place % 2 * 2, place / 2, 2))
            }));
        }
        self.keys.extend(keys);
    }

    /// Put a row of keys on a page, each as wide as it says.
    fn row(&mut self, page: Page, y: u32, keys: Vec<(Key, u32)>) -> Page {
        let mut x = 0;
        keys.into_iter().fold(page, |page, (key, width)| {
            let page = page.item(key.at(x, y, width));
            x += width;
            // Enter and a few more are on several pages.
            if self.keys.iter().all(|known| known.command != key.command) {
                self.keys.push(key);
            }
            page
        })
    }

    fn add_control(&mut self, can_press: bool) {
        let mut page = Page::new("control", "Control").grid(6, 6);
        let mut y = 0;
        if can_press {
            let pad = [
                (key("UP", "Up", "up"), 2, 0),
                (key("LEFT", "Left", "left"), 0, 1),
                (key("ENTER", "Enter", "enter"), 2, 1),
                (key("RIGHT", "Right", "right"), 4, 1),
                (key("DOWN", "Down", "down"), 2, 2),
            ];
            for (key, x, y) in pad {
                page = page.item(key.at(x, y, 2));
                self.keys.push(key);
            }
            let fields = vec![
                (key("PREVIOUS_FIELD", "Previous field", "previous-field"), 2),
                (key("NEXT_FIELD", "Next field", "next-field"), 2),
                (key("NEXT_SECTION", "Next section", "next-section"), 2),
            ];
            page = self.row(page, 3, fields);
            y = 4;
            for (button, command) in [
                (PhysicalButton::DpadUp, "KEY_UP"),
                (PhysicalButton::DpadDown, "KEY_DOWN"),
                (PhysicalButton::DpadLeft, "KEY_LEFT"),
                (PhysicalButton::DpadRight, "KEY_RIGHT"),
                (PhysicalButton::DpadMiddle, "KEY_ENTER"),
            ] {
                self.buttons.push(ButtonMapping::new(button).short_press(command));
            }
        }
        if can_press {
            // Held, it's always Escape: to close a menu in Files, for example.
            self.buttons.push(
                ButtonMapping::new(PhysicalButton::Back)
                    .short_press("KEY_BACK")
                    .long_press("KEY_ESCAPE"),
            );
        }
        let next = Key::new("WINDOW_NEXT", "Next window", Action::Window("next"));
        let previous = Key::new("WINDOW_PREVIOUS", "Previous window", Action::Window("previous"));
        let close = Key::new("WINDOW_CLOSE", "Close", Action::Close);
        page = self.row(page, y, vec![(previous, 3), (next, 3)]);
        page = if can_press {
            let escape = key("ESCAPE", "Escape", "escape");
            let back = key("BACK", "Back", "back");
            self.row(page, y + 1, vec![(back, 2), (escape, 2), (close, 2)])
        } else {
            self.row(page, y + 1, vec![(close, 6)])
        };
        self.pages.push(page);
        for (button, command) in [
            (PhysicalButton::ChannelUp, "WINDOW_NEXT"),
            (PhysicalButton::ChannelDown, "WINDOW_PREVIOUS"),
        ] {
            self.buttons.push(ButtonMapping::new(button).short_press(command));
        }
    }

    fn add_numbers(&mut self) {
        let mut page = Page::new("numbers", "Numbers").grid(4, 6);
        for (y, row) in (0..).zip(["789/", "456*", "123-", "0.%+"]) {
            page = self.row(page, y, row.chars().map(|sign| (letter(sign), 1)).collect());
        }
        let brackets = vec![
            (letter('('), 1),
            (letter(')'), 1),
            (key("BACKSPACE", "Backspace", "backspace"), 2),
        ];
        page = self.row(page, 4, brackets);
        let end = vec![
            (key("ESCAPE", "Escape", "escape"), 2),
            (key("ENTER", "Enter =", "enter"), 2),
        ];
        page = self.row(page, 5, end);
        self.pages.push(page);
    }

    fn add_letters(&mut self) {
        let mut page = Page::new("letters", "Letters").grid(6, 7);
        for (y, row) in (0..).zip(["abcdef", "ghijkl", "mnopqr", "stuvwx", "yz.@-'"]) {
            page = self.row(page, y, row.chars().map(|sign| (letter(sign), 1)).collect());
        }
        let middle = vec![
            (key("FIND", "Find", "find"), 2),
            (letter(' '), 2),
            (key("BACKSPACE", "Backspace", "backspace"), 2),
        ];
        page = self.row(page, 5, middle);
        let end = vec![
            (key("ESCAPE", "Escape", "escape"), 3),
            (key("ENTER", "Enter", "enter"), 3),
        ];
        page = self.row(page, 6, end);
        self.pages.push(page);
    }
}

fn key(command: &str, label: &str, name: &'static str) -> Key {
    Key::new(format!("KEY_{command}"), label, Action::Key(name))
}

/// A button that types one letter or sign.
fn letter(sign: char) -> Key {
    let (name, label) = match sign {
        ' ' => ("SPACE", "Space"),
        '.' => ("PERIOD", "."),
        '%' => ("PERCENT", "%"),
        '+' => ("PLUS", "+"),
        '-' => ("MINUS", "-"),
        '*' => ("TIMES", "×"),
        '/' => ("DIVIDE", "÷"),
        '(' => ("OPEN_BRACKET", "("),
        ')' => ("CLOSE_BRACKET", ")"),
        '@' => ("AT", "@"),
        '\'' => ("APOSTROPHE", "'"),
        other => {
            let name = other.to_ascii_uppercase();
            return Key::new(format!("TYPE_{name}"), other, Action::Type(other));
        }
    };
    Key::new(format!("TYPE_{name}"), label, Action::Type(sign))
}

/// The command behind each app's button. "My Game" -> "OPEN_MY_GAME"
fn commands(apps: &[PcApp]) -> Vec<(String, &PcApp)> {
    let mut commands: Vec<(String, &PcApp)> = Vec::new();
    for app in apps {
        let words: Vec<String> = app
            .name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_uppercase)
            .collect();
        let name = if words.is_empty() {
            "APP".to_owned()
        } else {
            words.join("_")
        };
        let base: String = format!("OPEN_{name}").chars().take(50).collect();
        // Two apps can have the same name.
        let command = std::iter::once(base.clone())
            .chain((2..).map(|number| format!("{base}_{number}")))
            .find(|command| commands.iter().all(|(other, _)| other != command))
            .unwrap_or(base);
        commands.push((command, app));
    }
    commands
}

#[derive(Debug, Default)]
pub struct Apps {
    reading: Option<Result<Desktop, AgentError>>,
    /// What just happened, and until when to say so.
    news: Option<(String, Instant)>,
}

impl Apps {
    pub fn read(&mut self, reading: Result<Desktop, AgentError>) {
        self.reading = Some(reading);
    }

    pub fn opened(&mut self, name: &str, now: Instant) {
        self.news = Some((format!("Opened {name}"), now + NEWS));
    }

    pub fn closed(&mut self, press: Press, now: Instant) {
        let name = self.name_in_front().unwrap_or("this window");
        self.news = Some(match press {
            Press::Accepted => (format!("Closed {name}"), now + NEWS),
            Press::PressAgain { within_seconds } => (
                format!("Press again to close {name}"),
                now + Duration::from_secs(within_seconds),
            ),
        });
    }

    pub fn refused(&mut self, error: &AgentError, now: Instant) {
        if *error == AgentError::OtherInFront {
            self.news = Some(("Another app is in front".to_owned(), now + NEWS));
        }
    }

    fn name_in_front(&self) -> Option<&str> {
        let desktop = self.reading.as_ref()?.as_ref().ok()?;
        let front = desktop.front.as_ref()?;
        let app = desktop.apps.iter().find(|app| app.id == *front)?;
        Some(&app.name)
    }

    pub fn is_busy(&self, now: Instant) -> bool {
        self.news.as_ref().is_some_and(|(_, until)| now < *until)
    }

    /// `shown` are the apps on the Remote. What else is open is nobody's business.
    pub fn text(&self, shown: &[PcApp], now: Instant) -> String {
        if let Some((news, _)) = self.news.as_ref().filter(|(_, until)| now < *until) {
            return news.clone();
        }
        let desktop = match &self.reading {
            None => return "Checking".to_owned(),
            Some(Err(AgentError::NoAnswer)) => return "The PC is off".to_owned(),
            Some(Err(_)) => return "No word from the desktop".to_owned(),
            Some(Ok(desktop)) if !desktop.is_ready => return "Locked, or nobody is logged in".to_owned(),
            Some(Ok(desktop)) => desktop,
        };
        // Not every desktop says what is open.
        if desktop.apps.iter().all(|app| app.is_open.is_none()) {
            return "Ready".to_owned();
        }
        let open: Vec<&str> = shown
            .iter()
            .filter(|shown| {
                desktop
                    .apps
                    .iter()
                    .any(|app| app.id == shown.id && app.is_open == Some(true))
            })
            .map(|app| app.name.as_str())
            .collect();
        if open.is_empty() {
            "None open".to_owned()
        } else {
            format!("Open: {}", open.join(", "))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::App;

    fn app(name: &str) -> PcApp {
        PcApp {
            id: format!("{name}.desktop"),
            name: name.to_owned(),
            is_shown: true,
        }
    }

    #[test]
    fn makes_a_command_for_every_app() {
        let apps = ["Files", "My Game: 2", "Files", "計算機", "VLC media player"].map(app);
        let commands: Vec<_> = commands(&apps).into_iter().map(|(command, _)| command).collect();
        assert_eq!(
            commands,
            [
                "OPEN_FILES",
                "OPEN_MY_GAME_2",
                "OPEN_FILES_2",
                "OPEN_APP",
                "OPEN_VLC_MEDIA_PLAYER"
            ]
        );
    }

    #[test]
    fn says_what_is_open() {
        let (shown, now) = ([app("Files"), app("Firefox")], Instant::now());
        let desktop = |is_ready, open: [Option<bool>; 3]| {
            let names = ["Files", "Firefox", "Secret"];
            Ok(Desktop {
                is_ready,
                apps: names
                    .into_iter()
                    .zip(open)
                    .map(|(name, is_open)| App {
                        id: format!("{name}.desktop"),
                        name: name.to_owned(),
                        is_open,
                    })
                    .collect(),
                front: Some("Files.desktop".to_owned()),
                can_press: true,
                can_type: true,
                can_point: true,
            })
        };
        let mut apps = Apps::default();
        assert_eq!(apps.text(&shown, now), "Checking");
        for (reading, text) in [
            (
                desktop(true, [Some(true), Some(false), Some(true)]),
                "Open: Files",
            ),
            (desktop(true, [Some(true); 3]), "Open: Files, Firefox"),
            (desktop(true, [Some(false); 3]), "None open"),
            (desktop(true, [None; 3]), "Ready"),
            (desktop(false, [None; 3]), "Locked, or nobody is logged in"),
            (Err(AgentError::NoAnswer), "The PC is off"),
        ] {
            apps.read(reading);
            assert_eq!(apps.text(&shown, now), text);
        }
        apps.opened("Firefox", now);
        assert_eq!(apps.text(&shown, now), "Opened Firefox");
        assert!(!apps.is_busy(now + NEWS));
    }

    #[test]
    fn asks_before_it_closes() {
        let now = Instant::now();
        let mut apps = Apps::default();
        apps.read(Ok(Desktop {
            is_ready: true,
            apps: vec![App {
                id: "f".to_owned(),
                name: "Files".to_owned(),
                is_open: Some(true),
            }],
            front: Some("f".to_owned()),
            ..Desktop::default()
        }));
        apps.closed(Press::PressAgain { within_seconds: 5 }, now);
        assert_eq!(apps.text(&[], now), "Press again to close Files");
        apps.closed(Press::Accepted, now);
        assert_eq!(apps.text(&[], now), "Closed Files");
        apps.refused(&AgentError::OtherInFront, now);
        assert_eq!(apps.text(&[], now), "Another app is in front");
    }

    fn pc(can_press: bool, can_type: bool) -> Pc {
        Pc {
            id: "pc".to_owned(),
            name: "PC".to_owned(),
            address: String::new(),
            token: String::new(),
            fingerprint: String::new(),
            mac_addresses: Vec::new(),
            containers: Vec::new(),
            apps: (0..14).map(|number| app(&format!("App {number}"))).collect(),
            can_press,
            can_type,
            can_point: false,
            beszel: None,
        }
    }

    #[test]
    fn has_only_the_pages_that_are_allowed() {
        for (can_press, can_type, pages, keys, buttons) in [
            (false, false, 3, 17, 2),
            (true, false, 3, 27, 8),
            (true, true, 5, 76, 8),
        ] {
            let screen = Screen::new(&pc(can_press, can_type));
            assert_eq!(
                (screen.pages.len(), screen.keys.len(), screen.buttons.len()),
                (pages, keys, buttons)
            );
            let mut commands: Vec<_> = screen.keys.iter().map(|key| &key.command).collect();
            commands.sort();
            commands.dedup();
            assert_eq!(commands.len(), keys, "every command is there once");
        }
    }
}
