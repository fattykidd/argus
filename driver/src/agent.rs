//! Talks to the Briareos agent on a PC.

use std::error::Error as _;
use std::time::Duration;

use reqwest::{Client, Method, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::pin::{Fingerprint, client_config};

const TIMEOUT: Duration = Duration::from_secs(3);

/// What the agent says about its PC.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Status {
    pub name: String,
    pub uptime_seconds: u64,
    #[serde(default)]
    pub mac_addresses: Vec<String>,
}

/// What the agent says about a container.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Container {
    pub name: String,
    /// Docker's own word, or "missing".
    pub state: String,
    /// "3 days", while it runs.
    pub up_for: Option<String>,
    #[serde(default)]
    pub unhealthy: bool,
    /// What is being done to it right now.
    pub busy: Option<ContainerAction>,
    /// What the PC's settings allow.
    pub actions: Vec<ContainerAction>,
    /// `None` if it may not be updated, or if nothing is known about that.
    pub has_update: Option<bool>,
    /// Whether an update is being looked for.
    #[serde(default)]
    pub is_checking: bool,
}

impl Container {
    pub fn may_update(&self) -> bool {
        self.actions.contains(&ContainerAction::Update)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContainerAction {
    Start,
    Stop,
    Restart,
    Update,
}

impl ContainerAction {
    /// "stop", as in "Press again to stop jellyfin"
    pub fn name(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Update => "update",
        }
    }
}

/// What the agent says about the PC's desktop.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Desktop {
    /// Whether someone is logged in, with the screen unlocked.
    pub is_ready: bool,
    pub apps: Vec<App>,
    /// The app in front, if it's one of these.
    pub front: Option<String>,
    /// Whether the PC's settings allow pressing keys, and typing.
    #[serde(default)]
    pub can_press: bool,
    #[serde(default)]
    pub can_type: bool,
    #[serde(default)]
    pub can_point: bool,
}

/// An app that the PC's settings allow.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct App {
    pub id: String,
    pub name: String,
    /// `None` if this desktop doesn't say.
    pub is_open: Option<bool>,
}

/// The agent's answer to a press of a button.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(tag = "result", rename_all = "kebab-case")]
pub enum Press {
    Accepted,
    PressAgain { within_seconds: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Sleep,
    Restart,
    PowerOff,
}

impl Action {
    fn path(self) -> &'static str {
        match self {
            Self::Sleep => "v1/power/sleep",
            Self::Restart => "v1/power/restart",
            Self::PowerOff => "v1/power/power-off",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgentError {
    /// Off, asleep, or not on the network.
    #[error("no answer")]
    NoAnswer,
    #[error("the fingerprint doesn't match")]
    WrongFingerprint,
    #[error("the token is wrong")]
    WrongToken,
    #[error("not allowed in the agent's settings")]
    NotAllowed,
    /// The screen is locked, or nobody is logged in.
    #[error("nobody is logged in")]
    NobodyThere,
    /// Keys and the like only go to the allowed apps.
    #[error("another app is in front")]
    OtherInFront,
    #[error("the agent answered {0}")]
    Other(String),
}

#[derive(Clone, Debug)]
pub struct Agent {
    client: Client,
    address: String,
    token: String,
}

impl Agent {
    /// `address` is an IP address or a name, with the port.
    pub fn new(address: &str, token: &str, fingerprint: Fingerprint) -> Result<Self, AgentError> {
        let other = |error: &dyn std::fmt::Display| AgentError::Other(error.to_string());
        let client = Client::builder()
            .tls_backend_preconfigured(client_config(fingerprint).map_err(|e| other(&e))?)
            .timeout(TIMEOUT)
            .no_proxy()
            // A connection from before a sleep is dead, so don't keep any.
            .pool_max_idle_per_host(0)
            .build()
            .map_err(|e| other(&e))?;
        Ok(Self {
            client,
            address: address.to_owned(),
            token: token.to_owned(),
        })
    }

    pub async fn status(&self) -> Result<Status, AgentError> {
        self.ask(Method::GET, "v1/status").await
    }

    pub async fn press(&self, action: Action) -> Result<Press, AgentError> {
        self.ask(Method::POST, action.path()).await
    }

    /// The containers that the PC's settings allow.
    pub async fn containers(&self) -> Result<Vec<Container>, AgentError> {
        self.ask(Method::GET, "v1/containers").await
    }

    pub async fn press_container(&self, name: &str, action: ContainerAction) -> Result<Press, AgentError> {
        let path = format!("v1/containers/{name}/{}", action.name());
        self.ask(Method::POST, &path).await
    }

    pub async fn desktop(&self) -> Result<Desktop, AgentError> {
        self.ask(Method::GET, "v1/apps").await
    }

    /// Open an app, or bring it to the front.
    pub async fn open(&self, app: &str) -> Result<Press, AgentError> {
        self.ask(Method::POST, &format!("v1/apps/{}/open", encode(app)))
            .await
    }

    /// Press a key in the app in front, a few times if its button is held.
    pub async fn press_key(&self, key: &str, times: u32) -> Result<Press, AgentError> {
        let times = times.clamp(1, 10);
        self.ask(Method::POST, &format!("v1/desktop/keys/{key}/{times}"))
            .await
    }

    /// Type a text in the app in front.
    pub async fn type_text(&self, text: &str) -> Result<Press, AgentError> {
        #[derive(Serialize)]
        struct Typed<'a> {
            text: &'a str,
        }
        let request = self.request(Method::POST, "v1/desktop/type");
        answer(request.json(&Typed { text })).await
    }

    /// Go to the "next" or "previous" window of the app in front.
    pub async fn other_window(&self, direction: &str) -> Result<Press, AgentError> {
        self.ask(Method::POST, &format!("v1/desktop/windows/{direction}"))
            .await
    }

    /// Close the window in front, on the second press.
    pub async fn close_window(&self) -> Result<Press, AgentError> {
        self.ask(Method::POST, "v1/desktop/close").await
    }

    /// Look for updates of the containers. The list says when that's done.
    pub async fn check_for_updates(&self) -> Result<(), AgentError> {
        let _: Press = self.ask(Method::POST, "v1/containers/check").await?;
        Ok(())
    }

    async fn ask<T: DeserializeOwned>(&self, method: Method, path: &str) -> Result<T, AgentError> {
        answer(self.request(method, path)).await
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let url = format!("https://{}/{path}", self.address);
        self.client.request(method, url).bearer_auth(&self.token)
    }
}

async fn answer<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, AgentError> {
    let answer = request.send().await.map_err(|error| explain(&error))?;
    match answer.status() {
        StatusCode::OK => answer
            .json()
            .await
            .map_err(|error| AgentError::Other(error.to_string())),
        StatusCode::UNAUTHORIZED => Err(AgentError::WrongToken),
        StatusCode::FORBIDDEN => Err(AgentError::NotAllowed),
        StatusCode::CONFLICT => Err(AgentError::NobodyThere),
        StatusCode::PRECONDITION_FAILED => Err(AgentError::OtherInFront),
        other => Err(AgentError::Other(other.to_string())),
    }
}

/// A text as one part of a path, whatever is in it.
pub fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => char::from(byte).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Tell a wrong certificate apart from a PC that is off.
fn explain(error: &reqwest::Error) -> AgentError {
    let mut cause = error.source();
    while let Some(inner) = cause {
        // The refusal of pin.rs arrives as text inside an I/O error.
        if inner.to_string().contains("ApplicationVerificationFailure") {
            return AgentError::WrongFingerprint;
        }
        cause = inner.source();
    }
    AgentError::NoAnswer
}
