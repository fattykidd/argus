//! The app screen: a button for every app, and a line that says what is open.

use std::time::{Duration, Instant};

use ucr_integration::entity::ui::{Item, Page, UserInterface};

use crate::agent::{AgentError, Desktop};
use crate::config::PcApp;

/// Two buttons next to each other, six rows.
const ON_A_PAGE: usize = 12;
/// How long to say what was just opened.
const NEWS: Duration = Duration::from_secs(5);

/// The command behind each app's button. "My Game" -> "OPEN_MY_GAME"
///
/// The Remote stores them on the buttons, so they have to stay the same.
pub fn commands(apps: &[PcApp]) -> Vec<(String, &PcApp)> {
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

/// Pages of buttons, as many as it takes.
pub fn pages(commands: &[(String, &PcApp)]) -> UserInterface {
    commands
        .chunks(ON_A_PAGE)
        .enumerate()
        .fold(UserInterface::new(), |screen, (number, commands)| {
            let name = if number == 0 {
                "Apps".to_owned()
            } else {
                format!("Apps {}", number + 1)
            };
            let page = Page::new(format!("apps-{}", number + 1), name).grid(4, 6);
            screen.page((0..).zip(commands).fold(page, |page, (place, (command, app))| {
                page.item(
                    Item::text(&app.name)
                        .command(command.as_str())
                        .at(place % 2 * 2, place / 2)
                        .size(2, 1),
                )
            }))
        })
}

#[derive(Debug, Default)]
pub struct Apps {
    reading: Option<Result<Desktop, AgentError>>,
    /// The name of the app that was just opened, and until when to say so.
    opened: Option<(String, Instant)>,
}

impl Apps {
    pub fn read(&mut self, reading: Result<Desktop, AgentError>) {
        self.reading = Some(reading);
    }

    pub fn opened(&mut self, name: &str, now: Instant) {
        self.opened = Some((name.to_owned(), now + NEWS));
    }

    pub fn is_busy(&self, now: Instant) -> bool {
        self.opened.as_ref().is_some_and(|(_, until)| now < *until)
    }

    /// `shown` are the apps on the Remote. What else is open is nobody's business.
    pub fn text(&self, shown: &[PcApp], now: Instant) -> String {
        if let Some((name, _)) = self.opened.as_ref().filter(|(_, until)| now < *until) {
            return format!("Opened {name}");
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
}
