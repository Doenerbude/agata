mod api;
mod config;

use std::path::PathBuf;

use anyhow::Context;
use clap::{Parser, Subcommand};
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

use config::Config;

#[derive(Parser)]
#[command(name = "agata", version, about = "Agata – BPMN/DMN workflow engine")]
struct Cli {
    /// Config file (optional; AGATA_* environment variables override it)
    #[arg(
        long,
        short,
        global = true,
        default_value = "agata.toml",
        env = "AGATA_CONFIG"
    )]
    config: PathBuf,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the engine and HTTP server (default)
    Serve,
    /// Apply database migrations and exit
    Migrate,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let cfg = Config::load(&cli.config).context("loading configuration")?;
    init_tracing(&cfg.log_format);

    match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => serve(cfg).await,
        Command::Migrate => {
            let mut engine_cfg = cfg.engine();
            engine_cfg.auto_migrate = false;
            let pool = agata_store_pg::connect(&agata_store_pg::StoreConfig {
                database_url: engine_cfg.database_url,
                schema: engine_cfg.schema.clone(),
                max_connections: 2,
            })
            .await?;
            agata_store_pg::migrate(&pool, &engine_cfg.schema).await?;
            Ok(())
        }
    }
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
