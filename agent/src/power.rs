//! Sleep, restart and power off, through the system's own login service (logind).
//!
//! The agent has no rights of its own to do this. The polkit rule in
//! packaging/50-briareos.rules allows its user these three things only.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use zbus::proxy;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Sleep,
    Restart,
    PowerOff,
}

impl Action {
    pub fn needs_second_press(self) -> bool {
        // Power on undoes a sleep, so that one is harmless.
        self != Action::Sleep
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
    use std::sync::{Arc, Mutex};

    use super::*;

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
