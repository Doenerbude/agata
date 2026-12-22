mod api;
mod cli;
mod config;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

use config::Config;

#[derive(Parser)]
#[command(name = "agata", version, about = "Agata – BPMN/DMN workflow engine")]
struct Cli {
    #[command(flatten)]
    config: ConfigArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

/// Only for the server. The environment variable is not read by clap, which
/// would do so for every command and show its value in the help.
#[derive(clap::Args)]
struct ConfigArgs {
    /// Config file (optional; AGATA_* environment variables override it)
    /// [env: AGATA_CONFIG] [default: agata.toml]
    #[arg(long, short)]
    config: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the engine and HTTP server (default)
    Serve(ConfigArgs),
    /// Apply database migrations and exit
    Migrate(ConfigArgs),
    /// Check a BPMN model and its FEEL expressions
    Check(cli::CheckArgs),
    /// Evaluate a FEEL expression
    Feel(cli::FeelArgs),
}

fn main() -> anyhow::Result<ExitCode> {
    let args: Vec<_> = std::env::args_os().collect();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) if error.use_stderr() => return Ok(cli::usage_error::<Cli>(&args)),
        // Help and version.
        Err(error) => error.exit(),
    };
    match cli.command {
        // These need neither a configuration nor a database.
        Some(Command::Check(args)) => Ok(cli::check(&args)),
        Some(Command::Feel(args)) => Ok(cli::feel(&args)),
        Some(Command::Serve(args)) => run_server(&config_file(args, cli.config), true),
        Some(Command::Migrate(args)) => run_server(&config_file(args, cli.config), false),
        None => run_server(&config_file(cli.config, ConfigArgs { config: None }), true),
    }
}

/// The option after the command, the one before it, the environment variable
/// if it is not empty, or the default.
fn config_file(after: ConfigArgs, before: ConfigArgs) -> PathBuf {
    let variable = || std::env::var_os("AGATA_CONFIG").filter(|value| !value.is_empty());
    after
        .config
        .or(before.config)
        .or_else(|| variable().map(PathBuf::from))
        .unwrap_or_else(|| "agata.toml".into())
}

/// Serves, or only migrates the database.
#[tokio::main]
async fn run_server(config: &Path, serving: bool) -> anyhow::Result<ExitCode> {
    let cfg = Config::load(config).context("loading configuration")?;
    init_tracing(&cfg.log_format);
    if serving {
        serve(cfg).await?;
    } else {
        migrate(&cfg).await?;
    }
    Ok(ExitCode::SUCCESS)
}

async fn migrate(cfg: &Config) -> anyhow::Result<()> {
    let engine_cfg = cfg.engine();
    let pool = agata_store_pg::connect(&agata_store_pg::StoreConfig {
        database_url: engine_cfg.database_url,
        schema: engine_cfg.schema.clone(),
        max_connections: 2,
    })
    .await?;
    agata_store_pg::migrate(&pool, &engine_cfg.schema).await?;
    Ok(())
}

async fn serve(cfg: Config) -> anyhow::Result<()> {
    let engine = agata_engine::Engine::start(cfg.engine())
        .await
        .context("starting engine")?;

    let app = api::router(engine)
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::permissive()); // TODO(M7): restrict once auth lands

    let listener = tokio::net::TcpListener::bind(cfg.bind)
        .await
        .with_context(|| format!("binding {}", cfg.bind))?;
    tracing::info!(addr = %cfg.bind, "agata listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

fn init_tracing(format: &str) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,sqlx=warn,tower_http=info"));
    let builder = tracing_subscriber::fmt().with_env_filter(filter);
    if format == "json" {
        builder.json().init();
    } else {
        builder.init();
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutting down");
}
