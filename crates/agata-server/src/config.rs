//! Configuration: defaults ← `agata.toml` ← `AGATA_*` environment variables (NFR-9).
//! Only `database_url` normally needs to be set.

use std::fmt;
use std::net::SocketAddr;
use std::path::Path;
use std::str::FromStr;

use agata_engine::feel::DefaultZone;
use agata_engine::model::diagnostics::quote;
use agata_engine::retry::{RetryCycle, RetryCycleError};
use agata_engine::runtime::{CommandOptions, DeploymentOptions};
use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

use crate::http::origin::{Allowed, AllowedError};

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub database_url: String,
    pub schema: String,
    pub max_connections: u32,
    pub auto_migrate: bool,
    pub bind: SocketAddr,
    /// Listen on an address that others can reach, although nobody has to sign in
    /// (ADR-0069).
    pub allow_unauthenticated: bool,
    /// Names of this server in the `Host` header, besides `localhost` and addresses.
    pub allowed_hosts: Vec<String>,
    /// Other websites that can use the API, such as `https://app.example.com`.
    pub allowed_origins: Vec<String>,
    /// The zone of due and follow-up dates without an offset, and of `now()`, in
    /// definitions that this node deploys from now on (ADR-0047).
    pub time_zone: TimeZone,
    /// The retry cycle of the jobs that this node creates for elements without one
    /// (ADR-0066).
    pub default_retry_cycle: DefaultRetryCycle,
    pub node_id: Option<String>,
    /// `pretty` or `json`
    pub log_format: String,
}

/// A name of the time zone database, such as `Europe/Berlin`, or `UTC`. Not an offset,
/// which does not follow daylight saving time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct TimeZone(DefaultZone);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("'{}' is not a known time zone: use UTC or a name such as Europe/Berlin", quote(.0))]
pub struct UnknownTimeZone(String);

impl FromStr for TimeZone {
    type Err = UnknownTimeZone;

    fn from_str(text: &str) -> Result<Self, UnknownTimeZone> {
        // The default is the offset `Z`, which is not the same in FEEL as the name.
        if text.eq_ignore_ascii_case("UTC") {
            return Ok(Self::default());
        }
        match text.parse() {
            Ok(zone) if text != "Z" && !text.starts_with(['+', '-']) => Ok(Self(zone)),
            _ => Err(UnknownTimeZone(text.to_owned())),
        }
    }
}

impl TryFrom<String> for TimeZone {
    type Error = UnknownTimeZone;

    fn try_from(text: String) -> Result<Self, UnknownTimeZone> {
        text.parse()
    }
}

impl From<TimeZone> for String {
    fn from(zone: TimeZone) -> Self {
        zone.to_string()
    }
}

/// The text that [`FromStr`] reads.
impl fmt::Display for TimeZone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if *self == Self::default() {
            f.write_str("UTC")
        } else {
            self.0.fmt(f)
        }
    }
}

/// A retry cycle as an element has it, but no expression (ADR-0066).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct DefaultRetryCycle(RetryCycle);

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DefaultRetryCycleError {
    #[error(
        "'{}' is an expression: the default retry cycle is a fixed value, such as R3/PT5M \
         or PT10S,PT1M",
        quote(.0)
    )]
    Expression(String),
    #[error("'{}' is not a retry cycle: {problem}", quote(text))]
    Unreadable {
        text: String,
        problem: RetryCycleError,
    },
}

impl DefaultRetryCycle {
    /// The text that it was made of.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// What [`RetryCycle::changes`] says about it.
    pub fn changes(&self) -> impl Iterator<Item = &'static str> {
        self.0.changes()
    }
}

impl FromStr for DefaultRetryCycle {
    type Err = DefaultRetryCycleError;

    fn from_str(text: &str) -> Result<Self, DefaultRetryCycleError> {
        if text.trim_start().starts_with('=') || text.contains("${") || text.contains("#{") {
            return Err(DefaultRetryCycleError::Expression(text.to_owned()));
        }
        text.parse()
            .map(Self)
            .map_err(|problem| DefaultRetryCycleError::Unreadable {
                text: text.to_owned(),
                problem,
            })
    }
}

impl TryFrom<String> for DefaultRetryCycle {
    type Error = DefaultRetryCycleError;

    fn try_from(text: String) -> Result<Self, DefaultRetryCycleError> {
        text.parse()
    }
}

impl From<DefaultRetryCycle> for String {
    fn from(cycle: DefaultRetryCycle) -> Self {
        cycle.as_str().to_owned()
    }
}

/// Leaves out the database URL.
impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            database_url: _,
            schema,
            max_connections,
            auto_migrate,
            bind,
            allow_unauthenticated,
            allowed_hosts,
            allowed_origins,
            time_zone,
            default_retry_cycle,
            node_id,
            log_format,
        } = self;
        f.debug_struct("Config")
            .field("schema", schema)
            .field("max_connections", max_connections)
            .field("auto_migrate", auto_migrate)
            .field("bind", bind)
            .field("allow_unauthenticated", allow_unauthenticated)
            .field("allowed_hosts", allowed_hosts)
            .field("allowed_origins", allowed_origins)
            .field("time_zone", time_zone)
            .field("default_retry_cycle", &default_retry_cycle.as_str())
            .field("node_id", node_id)
            .field("log_format", log_format)
            .finish_non_exhaustive()
    }
}

impl Default for Config {
    fn default() -> Self {
        let engine = agata_engine::EngineConfig::default();
        Self {
            database_url: engine.database_url,
            schema: engine.schema,
            max_connections: engine.max_connections,
            auto_migrate: engine.auto_migrate,
            bind: SocketAddr::from(([127, 0, 0, 1], 8080)),
            allow_unauthenticated: false,
            allowed_hosts: Vec::new(),
            allowed_origins: Vec::new(),
            time_zone: TimeZone::default(),
            default_retry_cycle: DefaultRetryCycle::default(),
            node_id: None,
            log_format: "pretty".into(),
        }
    }
}

/// Why the server does not start.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error(
        "the address {0} can be reached from other computers, and Agata has no sign-in yet: \
         everybody who reaches it could deploy, start and cancel processes. Use 127.0.0.1, or \
         set allow_unauthenticated = true (AGATA_ALLOW_UNAUTHENTICATED=true) if only people \
         you trust can reach this address"
    )]
    Unauthenticated(SocketAddr),
    #[error(transparent)]
    Allowed(#[from] AllowedError),
}

/// Who can use the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    pub allowed: Allowed,
    /// Whether other computers can reach it, so that the log has to warn.
    pub is_open: bool,
}

impl Config {
    pub fn load(file: &Path) -> Result<Self, Box<figment::Error>> {
        Figment::new()
            .merge(Serialized::defaults(Config::default()))
            .merge(Toml::file(file))
            .merge(Env::prefixed("AGATA_"))
            .extract()
            .map_err(Box::new)
    }

    /// Checks who can use the server, before it does anything (ADR-0069).
    ///
    /// # Errors
    ///
    /// If others could reach it and nobody has allowed that, or a setting is wrong.
    pub fn access(&self) -> Result<Access, AccessError> {
        let is_open = !self.bind.ip().to_canonical().is_loopback();
        if is_open && !self.allow_unauthenticated {
            return Err(AccessError::Unauthenticated(self.bind));
        }
        let allowed = Allowed::new(&self.allowed_hosts, &self.allowed_origins)?;
        Ok(Access { allowed, is_open })
    }

    pub fn engine(&self) -> agata_engine::EngineConfig {
        let mut deployments = DeploymentOptions::default();
        deployments.expressions.default_zone = self.time_zone.0.clone();
        let mut commands = CommandOptions::default();
        commands.limits.default_retry_cycle = self.default_retry_cycle.0.clone();
        agata_engine::EngineConfig {
            database_url: self.database_url.clone(),
            schema: self.schema.clone(),
            max_connections: self.max_connections,
            auto_migrate: self.auto_migrate,
            node_id: self.node_id.clone(),
            deployments,
            commands,
            ..agata_engine::EngineConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use agata_engine::feel::DefaultZone;

    use super::{AccessError, Config};

    fn at(bind: &str, allow_unauthenticated: bool) -> Config {
        Config {
            bind: bind.parse().expect("an address"),
            allow_unauthenticated,
            ..Config::default()
        }
    }

    #[test]
    fn debug_output_leaves_out_the_database_url() {
        let text = format!("{:?}", Config::default());
        assert!(
            text.contains("schema") && !text.contains("postgres:"),
            "{text}"
        );
    }

    #[test]
    fn only_this_computer_can_reach_the_server_without_a_permission() {
        assert_eq!(Config::default().bind.to_string(), "127.0.0.1:8080");
        for own in [
            "127.0.0.1:1",
            "127.0.0.2:1",
            "[::1]:1",
            "[::ffff:127.0.0.1]:1",
        ] {
            for permission in [false, true] {
                let access = at(own, permission).access().expect("it starts");
                assert!(!access.is_open, "{own}");
            }
        }
        for open in ["0.0.0.0:1", "[::]:1", "192.168.1.5:1", "[::ffff:0.0.0.0]:1"] {
            let refused = at(open, false).access();
            assert!(
                matches!(refused, Err(AccessError::Unauthenticated(_))),
                "{open}"
            );
            assert!(at(open, true).access().expect("allowed").is_open, "{open}");
        }
    }

    #[test]
    fn the_engine_gets_the_time_zone() {
        let zone = |config: &Config| config.engine().deployments.expressions.default_zone;
        assert_eq!(zone(&Config::default()), DefaultZone::default());
        // As by default: `now()` has the offset `Z`, not the name of a zone.
        let utc = Config {
            time_zone: "utc".parse().expect("a zone"),
            ..Config::default()
        };
        assert_eq!(zone(&utc), DefaultZone::default());
        let berlin = Config {
            time_zone: "Europe/Berlin".parse().expect("a zone"),
            ..Config::default()
        };
        assert_eq!(zone(&berlin), "Europe/Berlin".parse().expect("a zone"));
    }

    #[test]
    fn the_engine_gets_the_default_retry_cycle() {
        let cycle = |config: &Config| {
            let cycle = config.engine().commands.limits.default_retry_cycle;
            (cycle.attempts(), cycle.as_str().to_owned())
        };
        assert_eq!(cycle(&Config::default()), (3, "PT10S,PT1M".into()));
        let other = Config {
            default_retry_cycle: " R5/PT1H ".parse().expect("a cycle"),
            ..Config::default()
        };
        assert_eq!(cycle(&other), (5, "R5/PT1H".into()));
    }

    #[test]
    fn a_wrong_name_is_an_error() {
        let config = Config {
            allowed_hosts: vec!["http://a".into()],
            ..Config::default()
        };
        assert!(matches!(config.access(), Err(AccessError::Allowed(_))));
    }
}
