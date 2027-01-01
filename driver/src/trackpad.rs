//! The trackpad: a page that the PC itself serves, and the Remote shows.

use ucr_integration::entity::ui::PhysicalButton;
use ucr_integration::entity::{Entity, Webview, WebviewAuth, WebviewButtonAction, WebviewKey};

use crate::agent::encode;
use crate::config::Pc;

/// The Remote loads the page over the same encrypted connection as the driver: with the token, and
/// only from the PC with the right fingerprint.
pub fn page(pc: &Pc) -> Entity<Webview> {
    let url = format!("https://{}/trackpad?name={}", pc.address, encode(&pc.name));
    let fingerprint: String = pc.fingerprint.chars().filter(char::is_ascii_hexdigit).collect();
    let page = Webview::entity(
        format!("webview.{}.trackpad", pc.id),
        format!("{} trackpad", pc.name),
        url,
    )
    .with_auth(WebviewAuth::bearer(&pc.token))
    .with_certificate(fingerprint)
    .with_background_color("#000000")
    .with_button(PhysicalButton::VolumeUp, WebviewButtonAction::Pass)
    .with_button(PhysicalButton::VolumeDown, WebviewButtonAction::Pass)
    .with_button(PhysicalButton::ChannelUp, WebviewKey::ChannelUp.into())
    .with_button(PhysicalButton::ChannelDown, WebviewKey::ChannelDown.into());
    if !pc.can_press {
        // Then Back closes the page, as it does everywhere.
        return page;
    }
    [
        (PhysicalButton::DpadUp, WebviewKey::ArrowUp),
        (PhysicalButton::DpadDown, WebviewKey::ArrowDown),
        (PhysicalButton::DpadLeft, WebviewKey::ArrowLeft),
        (PhysicalButton::DpadRight, WebviewKey::ArrowRight),
        (PhysicalButton::DpadMiddle, WebviewKey::Enter),
        (PhysicalButton::Back, WebviewKey::Escape),
    ]
    .into_iter()
    .fold(page, |page, (button, key)| page.with_button(button, key.into()))
}
