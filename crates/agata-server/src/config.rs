//! Configuration: defaults ← `agata.toml` ← `AGATA_*` environment variables (NFR-9).
//! Only `database_url` normally needs to be set.

use std::net::SocketAddr;
use std::path::Path;

use figment::Figment;
use figment::providers::{Env, Format, Serialized, Toml};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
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
        }
    }
}
