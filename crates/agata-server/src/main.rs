mod cli;

use std::path::{Path, PathBuf};
use std::pin::pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use agata_server::config::Config;
use agata_server::http::limits::Limits;
use agata_server::{api, http};
use anyhow::Context;
use axum::Router;
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::time::timeout;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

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
    /// Deploy BPMN files to a server
    Deploy(cli::DeployArgs),
    /// Start a process instance on a server
    Start(cli::StartArgs),
    /// Send a message to the process instance of a server that waits for it
    Message(cli::MessageArgs),
    /// List the process instances of a server
    Instances(cli::InstancesArgs),
    /// Show a process instance and what it waits for
    Instance(cli::InstanceArgs),
    /// List the user tasks of a server that wait
    Tasks(cli::TasksArgs),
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
        // These use the REST API of a server.
        Some(Command::Deploy(args)) => Ok(cli::deploy(&args)),
        Some(Command::Start(args)) => Ok(cli::start(&args)),
        Some(Command::Message(args)) => Ok(cli::message(&args)),
        Some(Command::Instances(args)) => Ok(cli::instances(&args)),
        Some(Command::Instance(args)) => Ok(cli::instance(&args)),
        Some(Command::Tasks(args)) => Ok(cli::tasks(&args)),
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
fn run_server(config: &Path, serving: bool) -> anyhow::Result<ExitCode> {
    run(serve_or_migrate(config, serving))?
}

/// Runs a future in a runtime that does not wait for threads that still compute when
/// it has ended.
fn run<T>(future: impl Future<Output = T>) -> std::io::Result<T> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(future);
    runtime.shutdown_timeout(Duration::from_secs(1));
    Ok(result)
}

async fn serve_or_migrate(config: &Path, serving: bool) -> anyhow::Result<ExitCode> {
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
    agata_store_pg::migrate(&agata_store_pg::StoreConfig {
        database_url: engine_cfg.database_url,
        schema: engine_cfg.schema,
        max_connections: engine_cfg.max_connections,
    })
    .await?;
    Ok(())
}

/// How long requests and commands may take after the signal. Docker and Kubernetes
/// kill a process after 10 s and 30 s, unless they are told otherwise.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(25);

async fn serve(cfg: Config) -> anyhow::Result<()> {
    // Before anything else happens: nobody must reach the server by mistake.
    let access = cfg.access()?;
    if access.is_open {
        tracing::warn!(
            addr = %cfg.bind,
            "there is no sign-in yet, and other computers can reach this address: everybody who does can deploy, start and cancel processes"
        );
    }
    tracing::info!(
        time_zone = %cfg.time_zone,
        "definitions deployed by this node read dates without an offset in this time zone"
    );
    tracing::info!(
        default_retry_cycle = %cfg.default_retry_cycle.as_str(),
        "jobs that this node creates for elements without a retry cycle get this one"
    );
    for change in cfg.default_retry_cycle.changes() {
        tracing::warn!(setting = "default_retry_cycle", "{change}");
    }
    let engine = agata_engine::Engine::start(cfg.engine())
        .await
        .context("starting engine")?;
    let limits = Arc::new(Limits::default());
    // Clients cause most errors, so only the engine logs its own.
    let trace = TraceLayer::new_for_http().on_failure(());
    let app = api::router(engine.clone(), access.allowed, limits.clone()).layer(trace);
    let listener = TcpListener::bind(cfg.bind)
        .await
        .with_context(|| format!("binding {}", cfg.bind))?;
    let addr = listener.local_addr().context("the own address")?;
    tracing::info!(%addr, "agata listening");
    serve_until(
        shutdown_signal(),
        listener,
        app,
        limits,
        async move { engine.shutdown().await },
        SHUTDOWN_LIMIT,
    )
    .await;
    Ok(())
}

/// Serves until `signal`. Then `finish` runs while the requests end, because they
/// can wait for the commands that it stops.
async fn serve_until(
    signal: impl Future<Output = ()>,
    listener: TcpListener,
    app: Router,
    limits: Arc<Limits>,
    finish: impl Future<Output = ()>,
    limit: Duration,
) {
    let (stop, stopped) = oneshot::channel::<()>();
    let mut server = pin!(http::serve(listener, app, limits, async {
        let _ = stopped.await;
    }));
    tokio::select! {
        () = &mut server => return,
        () = signal => {}
    }
    let _ = stop.send(());
    if timeout(limit, async { tokio::join!(server, finish) })
        .await
        .is_err()
    {
        tracing::warn!("requests or commands were still running at the end");
    }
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use axum::Router;
    use axum::routing::get;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::sync::Notify;

    use super::{Limits, serve_until};

    /// Only a mistake takes this long.
    const PATIENT: Duration = Duration::from_secs(60);

    /// Sends the signal while a request waits for `finished`, and returns the answer.
    /// Commands end only if `finishes`.
    async fn stop_during_a_request(finishes: bool, limit: Duration) -> String {
        let (asked, finished) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        let (in_request, end) = (asked.clone(), finished.clone());
        let handler = get(move || async move {
            in_request.notify_one();
            end.notified().await;
            "done"
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("a port");
        let address = listener.local_addr().expect("an address");
        let client = tokio::spawn(async move {
            let mut client = TcpStream::connect(address).await.expect("a connection");
            let request = b"GET / HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n";
            client.write_all(request).await.expect("sent");
            let mut answer = String::new();
            let _ = client.read_to_string(&mut answer).await;
            answer
        });
        let finish = async move {
            if finishes {
                finished.notify_one();
            }
        };
        let signal = async move { asked.notified().await };
        let app = Router::new().route("/", handler);
        let served = serve_until(
            signal,
            listener,
            app,
            Arc::new(Limits::default()),
            finish,
            limit,
        );
        let served = tokio::time::timeout(PATIENT, served).await;
        served.expect("it ends");
        if finishes {
            client.await.expect("no panic")
        } else {
            client.abort();
            String::new()
        }
    }

    #[tokio::test]
    async fn commands_are_stopped_while_requests_still_wait_for_them() {
        let answer = stop_during_a_request(true, PATIENT * 2).await;
        assert!(answer.ends_with("done"), "{answer}");
    }

    #[test]
    fn a_thread_that_computes_does_not_stop_the_end() {
        let begin = Instant::now();
        let (started, wait) = std::sync::mpsc::channel();
        super::run(async move {
            tokio::task::spawn_blocking(move || {
                started.send(()).expect("somebody waits");
                std::thread::sleep(PATIENT);
            });
            wait.recv().expect("it computes");
        })
        .expect("a runtime");
        assert!(begin.elapsed() < PATIENT);
    }

    #[tokio::test]
    async fn a_request_that_never_ends_does_not_stop_the_shutdown() {
        stop_during_a_request(false, Duration::from_millis(50)).await;
    }
}
