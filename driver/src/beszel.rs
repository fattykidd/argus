//! Asks a Beszel hub how a PC is doing. The hub keeps an eye on it, and this only looks.

use std::collections::BTreeMap;
use std::error::Error as _;
use std::sync::Arc;
use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest::{Client, RequestBuilder, StatusCode};
use rustls::{ClientConfig, RootCertStore};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::agent::encode;

const TIMEOUT: Duration = Duration::from_secs(5);
/// The port a hub listens on, unless it was changed.
const PORT: u16 = 8090;

/// Where the hub is, and the account to look with.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hub {
    pub address: String,
    pub email: String,
    pub password: String,
}

/// One of the things to show about a PC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    Processor,
    Memory,
    Temperature,
    GraphicsCard,
    Network,
    SystemDrive,
    FullestDrive,
    SystemUpdates,
    Services,
    Containers,
}

impl Kind {
    pub const ALL: [Self; 10] = [
        Self::Processor,
        Self::Memory,
        Self::Temperature,
        Self::GraphicsCard,
        Self::Network,
        Self::SystemDrive,
        Self::FullestDrive,
        Self::SystemUpdates,
        Self::Services,
        Self::Containers,
    ];

    /// The Remote remembers its tiles by this, so it never changes.
    pub fn id(self) -> &'static str {
        match self {
            Self::Processor => "processor",
            Self::Memory => "memory",
            Self::Temperature => "temperature",
            Self::GraphicsCard => "graphics-card",
            Self::Network => "network",
            Self::SystemDrive => "system-drive",
            Self::FullestDrive => "fullest-drive",
            Self::SystemUpdates => "system-updates",
            Self::Services => "services",
            Self::Containers => "containers",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Processor => "Processor",
            Self::Memory => "Memory",
            Self::Temperature => "Temperature",
            Self::GraphicsCard => "Graphics card",
            Self::Network => "Network",
            Self::SystemDrive => "System drive",
            Self::FullestDrive => "Fullest drive",
            Self::SystemUpdates => "System updates",
            Self::Services => "Services",
            Self::Containers => "All containers",
        }
    }

    /// Whether the last figure still means something when the PC is off.
    fn lasts(self) -> bool {
        matches!(self, Self::SystemDrive | Self::FullestDrive | Self::SystemUpdates)
    }
}

/// A PC, as the hub knows it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct System {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub host: String,
    /// "up", "down", "paused" or "pending"
    pub status: String,
    #[serde(default)]
    info: Info,
    /// Asked for separately, because the summary leaves it out
    #[serde(skip)]
    graphics_temperature: Option<f64>,
}

/// The hub's summary of a PC. It leaves out what the PC doesn't report.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
struct Info {
    /// The version of Beszel on the PC. Empty if the hub never heard from it.
    #[serde(rename = "v")]
    version: String,
    #[serde(rename = "cpu")]
    processor: f64,
    #[serde(rename = "mp")]
    memory: f64,
    #[serde(rename = "dt")]
    temperature: Option<f64>,
    #[serde(rename = "g")]
    graphics_card: Option<f64>,
    #[serde(rename = "bb")]
    bytes_per_second: f64,
    #[serde(rename = "dp")]
    system_drive: f64,
    #[serde(rename = "rdn")]
    system_drive_name: Option<String>,
    #[serde(rename = "efs")]
    other_drives: Option<BTreeMap<String, f64>>,
    /// All of them, then those for security
    #[serde(rename = "pu")]
    updates: Option<Vec<u32>>,
    /// All of them, then the failed ones
    #[serde(rename = "sv")]
    services: Option<Vec<u32>>,
    /// The running ones, then those with a problem
    #[serde(rename = "cn")]
    containers: Option<Vec<u32>>,
}

impl System {
    pub fn text(&self, kind: Kind) -> String {
        if self.status != "up" && !kind.lasts() {
            return match self.status.as_str() {
                "paused" => "Paused in Beszel",
                "pending" => "Checking",
                _ => "The PC is off",
            }
            .to_owned();
        }
        self.figure(kind).unwrap_or_else(|| "Not reported".to_owned())
    }

    pub fn reports(&self, kind: Kind) -> bool {
        self.figure(kind).is_some()
    }

    fn figure(&self, kind: Kind) -> Option<String> {
        let info = &self.info;
        if info.version.is_empty() {
            return None;
        }
        let pair = |counts: &Option<Vec<u32>>| {
            let counts = counts.as_ref()?;
            Some((*counts.first()?, counts.get(1).copied().unwrap_or_default()))
        };
        Some(match kind {
            Kind::Processor => percent(info.processor),
            Kind::Memory => percent(info.memory),
            Kind::Temperature => degrees(info.temperature?),
            Kind::GraphicsCard => {
                let usage = percent(info.graphics_card?);
                match self.graphics_temperature {
                    Some(temperature) => format!("{usage}, {}", degrees(temperature)),
                    None => usage,
                }
            }
            Kind::Network => speed(info.bytes_per_second),
            Kind::SystemDrive => format!("{} full", percent(info.system_drive)),
            Kind::FullestDrive => {
                let (name, used) = self.fullest_drive();
                format!("{name} is {} full", percent(used))
            }
            Kind::SystemUpdates => match pair(&info.updates)? {
                (0, _) => "Up to date".to_owned(),
                (all, 0) => format!("{all} ready"),
                (all, security) => format!("{all} ready, {security} for security"),
            },
            Kind::Services => match pair(&info.services)? {
                (_, 0) => "None failed".to_owned(),
                (_, failed) => format!("{failed} failed"),
            },
            Kind::Containers => match pair(&info.containers)? {
                (running, 0) => format!("{running} running"),
                (_, 1) => "1 has a problem".to_owned(),
                (_, problems) => format!("{problems} have a problem"),
            },
        })
    }

    fn fullest_drive(&self) -> (&str, f64) {
        let info = &self.info;
        let system_name = info.system_drive_name.as_deref().unwrap_or("System drive");
        let others = info
            .other_drives
            .iter()
            .flatten()
            .map(|(name, used)| (name.as_str(), *used));
        others.fold((system_name, info.system_drive), |fullest, drive| {
            if drive.1 > fullest.1 { drive } else { fullest }
        })
    }
}

fn percent(value: f64) -> String {
    format!("{value:.0} %")
}

fn degrees(value: f64) -> String {
    format!("{value:.0} °C")
}

fn speed(bytes: f64) -> String {
    if bytes >= 1_000_000.0 {
        format!("{:.1} MB/s", bytes / 1_000_000.0)
    } else {
        format!("{:.0} KB/s", bytes / 1000.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum HubError {
    #[error("no answer")]
    NoAnswer,
    #[error("the certificate isn't trusted")]
    Certificate,
    #[error("it forwards to {0}")]
    Elsewhere(String),
    #[error("the login was refused")]
    WrongLogin,
    /// It allows ten a minute.
    #[error("too many logins")]
    TooManyLogins,
    #[error("the account isn't verified")]
    NotVerified,
    /// Gone from the hub, or not shared with this account. The hub doesn't say which.
    #[error("the PC isn't shared with this account")]
    NotShared,
    #[error("the hub answered {0}")]
    Other(String),
}

impl HubError {
    /// What the tiles say instead of a figure.
    pub fn text(&self) -> &'static str {
        match self {
            Self::WrongLogin | Self::NotVerified => "Beszel refused the login",
            Self::NotShared => "Not shared in Beszel",
            _ => "No word from Beszel",
        }
    }

    /// Whether only a person can fix it. No use in asking every moment then.
    pub fn needs_someone(&self) -> bool {
        matches!(self, Self::WrongLogin | Self::NotVerified | Self::NotShared)
    }
}

#[derive(Deserialize)]
struct List<T> {
    items: Vec<T>,
}

/// A hub, with the login to it.
pub struct Connection {
    client: Client,
    hub: Hub,
    /// The pass that the hub gave for the login. It runs out after a while.
    pass: Option<String>,
}

impl Connection {
    pub fn new(hub: Hub) -> Result<Self, HubError> {
        let other = |error: &dyn std::fmt::Display| HubError::Other(error.to_string());
        let client = Client::builder()
            .tls_backend_preconfigured(client_config().map_err(|e| other(&e))?)
            .timeout(TIMEOUT)
            .no_proxy()
            // The password goes to the address that was entered, and nowhere else.
            .redirect(Policy::none())
            .build()
            .map_err(|e| other(&e))?;
        Ok(Self {
            client,
            hub,
            pass: None,
        })
    }

    /// Every PC that is shared with the account.
    pub async fn systems(&mut self) -> Result<Vec<System>, HubError> {
        let path = "api/collections/systems/records?perPage=500&sort=name&fields=id,name,host,status,info";
        let systems: List<System> = self.ask(path).await?;
        Ok(systems.items)
    }

    pub async fn system(&mut self, id: &str, with_graphics_card: bool) -> Result<System, HubError> {
        let id = encode(id);
        let path = format!("api/collections/systems/records/{id}?fields=id,name,host,status,info");
        let mut system: System = self.ask(&path).await?;
        if with_graphics_card && system.status == "up" && system.info.graphics_card.is_some() {
            system.graphics_temperature = self.graphics_temperature(&id).await?;
        }
        Ok(system)
    }

    /// The warmest graphics card. The hub lists them among all temperatures, by their name.
    async fn graphics_temperature(&mut self, system: &str) -> Result<Option<f64>, HubError> {
        #[derive(Deserialize)]
        struct Record {
            stats: Stats,
        }
        #[derive(Deserialize)]
        struct Stats {
            #[serde(default, rename = "g")]
            cards: BTreeMap<String, Card>,
            #[serde(default, rename = "t")]
            temperatures: BTreeMap<String, f64>,
        }
        #[derive(Deserialize)]
        struct Card {
            #[serde(rename = "n")]
            name: String,
        }
        let filter = encode(&format!("system='{system}' && type='1m'"));
        let path = format!(
            "api/collections/system_stats/records?perPage=1&skipTotal=1&sort=-created&fields=stats&filter={filter}"
        );
        let records: List<Record> = self.ask(&path).await?;
        let Some(Record { stats }) = records.items.into_iter().next() else {
            return Ok(None);
        };
        let temperatures = stats
            .cards
            .values()
            .filter_map(|card| stats.temperatures.get(&card.name));
        Ok(temperatures.copied().reduce(f64::max))
    }

    async fn ask<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, HubError> {
        let url = format!("{}/{path}", self.hub.address);
        if let Some(pass) = &self.pass {
            let answer = answer(self.client.get(&url).header("Authorization", pass)).await;
            // That's also what a hub says when the pass ran out.
            if !matches!(answer, Err(HubError::WrongLogin | HubError::NotShared)) {
                return answer;
            }
        }
        self.pass = None;
        let pass = self.log_in().await?;
        let answer = answer(self.client.get(&url).header("Authorization", &pass)).await;
        self.pass = Some(pass);
        answer
    }

    async fn log_in(&self) -> Result<String, HubError> {
        #[derive(Serialize)]
        struct Login<'a> {
            identity: &'a str,
            password: &'a str,
        }
        #[derive(Deserialize)]
        struct Pass {
            token: String,
        }
        let url = format!("{}/api/collections/users/auth-with-password", self.hub.address);
        let login = Login {
            identity: &self.hub.email,
            password: &self.hub.password,
        };
        let pass: Pass = answer(self.client.post(url).json(&login)).await?;
        Ok(pass.token)
    }
}

async fn answer<T: DeserializeOwned>(request: RequestBuilder) -> Result<T, HubError> {
    let answer = request.send().await.map_err(|error| explain(&error))?;
    match answer.status() {
        StatusCode::OK => answer
            .json()
            .await
            .map_err(|_| HubError::Other("something that isn't from Beszel".to_owned())),
        StatusCode::BAD_REQUEST | StatusCode::UNAUTHORIZED => Err(HubError::WrongLogin),
        StatusCode::FORBIDDEN => Err(HubError::NotVerified),
        StatusCode::TOO_MANY_REQUESTS => Err(HubError::TooManyLogins),
        StatusCode::NOT_FOUND => Err(HubError::NotShared),
        status if status.is_redirection() => {
            let to = answer.headers().get("Location").and_then(|to| to.to_str().ok());
            Err(HubError::Elsewhere(to.unwrap_or("another address").to_owned()))
        }
        other => Err(HubError::Other(other.to_string())),
    }
}

fn explain(error: &reqwest::Error) -> HubError {
    let mut cause = error.source();
    while let Some(inner) = cause {
        if inner.to_string().contains("invalid peer certificate") {
            return HubError::Certificate;
        }
        cause = inner.source();
    }
    HubError::NoAnswer
}

/// The usual encryption settings, with the same list of authorities that Firefox trusts.
fn client_config() -> Result<ClientConfig, rustls::Error> {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    Ok(ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// Complete an address as someone types it. Only what has no http or https gets the usual port.
pub fn full_address(address: &str) -> String {
    let address = address.trim().trim_end_matches('/');
    if address.starts_with("http://") || address.starts_with("https://") {
        address.to_owned()
    } else if address.contains(':') {
        format!("http://{address}")
    } else {
        format!("http://{address}:{PORT}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As a hub of version 0.22 sends it
    fn server(status: &str) -> System {
        let json = r#"{"id": "a", "name": "Server", "host": "192.168.50.148", "status": "up", "info": {
            "v": "0.22.0", "la": [0.06, 0.03, 0], "ct": 1, "t": 2, "u": 152, "cpu": 11.7, "mp": 41.2,
            "dp": 38.1, "bb": 2412000, "dt": 54.3, "g": 0, "efs": {"Movies1": 71.5, "Movies4": 94.2},
            "pu": [12, 3], "sv": [180, 0], "cn": [38, 1]}}"#;
        System {
            status: status.to_owned(),
            graphics_temperature: Some(47.0),
            ..serde_json::from_str(json).unwrap()
        }
    }

    #[test]
    fn words_every_figure() {
        let texts = Kind::ALL.map(|kind| server("up").text(kind));
        assert_eq!(
            texts,
            [
                "12 %",
                "41 %",
                "54 °C",
                "0 %, 47 °C",
                "2.4 MB/s",
                "38 % full",
                "Movies4 is 94 % full",
                "12 ready, 3 for security",
                "None failed",
                "1 has a problem",
            ]
        );
    }

    #[test]
    fn keeps_only_what_lasts_when_the_pc_is_off() {
        let off = server("down");
        assert_eq!(off.text(Kind::Processor), "The PC is off");
        assert_eq!(off.text(Kind::Containers), "The PC is off");
        assert_eq!(off.text(Kind::FullestDrive), "Movies4 is 94 % full");
        assert_eq!(server("paused").text(Kind::Memory), "Paused in Beszel");
    }

    #[test]
    fn says_what_a_pc_does_not_report() {
        let json = r#"{"id": "b", "name": "Debbie", "status": "up",
            "info": {"v": "0.22.0", "cpu": 3, "mp": 20, "dp": 50, "rdn": "Debian", "efs": null, "bb": 900}}"#;
        let debbie: System = serde_json::from_str(json).unwrap();
        assert_eq!(debbie.text(Kind::GraphicsCard), "Not reported");
        assert!(!debbie.reports(Kind::SystemUpdates));
        assert!(debbie.reports(Kind::Processor));
        assert_eq!(debbie.text(Kind::FullestDrive), "Debian is 50 % full");
        assert_eq!(debbie.text(Kind::Network), "1 KB/s");
        // Never heard from: the zeros in it mean nothing
        let json = r#"{"id": "c", "name": "New", "status": "down", "info": {"v": "", "cpu": 0, "dp": 0}}"#;
        let new: System = serde_json::from_str(json).unwrap();
        assert_eq!(new.text(Kind::SystemDrive), "Not reported");
    }

    #[test]
    fn completes_an_address() {
        for (typed, full) in [
            ("192.168.50.148", "http://192.168.50.148:8090"),
            (" 192.168.50.148:8091/ ", "http://192.168.50.148:8091"),
            ("https://beszel.example.com/", "https://beszel.example.com"),
        ] {
            assert_eq!(full_address(typed), full);
        }
    }
}
