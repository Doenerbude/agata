//! Configuration: defaults ← `agata.toml` ← `AGATA_*` environment variables (NFR-9).
//! Only `database_url` normally needs to be set.

use std::fmt;
use std::net::SocketAddr;
use std::path::Path;

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    pub database_url: String,
    pub schema: String,
    pub max_connections: u32,
    pub auto_migrate: bool,
    pub bind: SocketAddr,
    pub node_id: Option<String>,
    /// `pretty` or `json`
    pub log_format: String,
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
            node_id,
            log_format,
        } = self;
        f.debug_struct("Config")
            .field("schema", schema)
            .field("max_connections", max_connections)
            .field("auto_migrate", auto_migrate)
            .field("bind", bind)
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
            bind: SocketAddr::from(([0, 0, 0, 0], 8080)),
            node_id: None,
            log_format: "pretty".into(),
        }
    }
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

    pub fn engine(&self) -> agata_engine::EngineConfig {
        agata_engine::EngineConfig {
            database_url: self.database_url.clone(),
            schema: self.schema.clone(),
            max_connections: self.max_connections,
            auto_migrate: self.auto_migrate,
            node_id: self.node_id.clone(),
            ..agata_engine::EngineConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Config;

    #[test]
    fn debug_output_leaves_out_the_database_url() {
        let text = format!("{:?}", Config::default());
        assert!(
            text.contains("schema") && !text.contains("postgres:"),
            "{text}"
        );
    }
}
