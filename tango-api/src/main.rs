use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use tokio::signal;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

// The server is a thin shell around the library: everything a *different*
// project would also need - configuration, connection setup, the routes, the
// shared `AppState` - lives in `lib.rs`, and `router()` is the stock surface
// as a value a project can merge its own routes into. What remains here is
// what only the stock binary does: parse its two arguments, choose the
// trace/timeout layers, bind a listener.
use tango_api::{AppState, config, db, router};

const USAGE: &str = "\
tango-api - read-only HTTP view of the database tango-rs writes

USAGE:
    tango-api                      serve the API
    tango-api migrate              apply pending schema migrations
    tango-api migrate --status      list every migration and which are applied
    tango-api help

ENVIRONMENT:
    PORT, HOST                 where to listen (default 127.0.0.1:3000)
    DB_URL                     the database to read
    TANGO_PROFILE              selects DB_URL_<PROFILE>
    RUST_LOG                   log filter (default tango_api=info)
";

/// `migrate` and `migrate --status`.
///
/// A separate path through the same binary, because the API reads a database it
/// does not create. Someone who installs only `tango-api` - which is a
/// reasonable thing to want, to serve a corpus harvested elsewhere - would
/// otherwise have to install the harvester just to create the tables.
///
/// The migrations are the harvester's, from `tango-core`: the schema is the
/// contract between the two, and a second copy of it here is how they would
/// come to disagree.
async fn run_migrate(config: &config::Config) -> Result<(), Box<dyn std::error::Error>> {
    let pool = db::connect(config).await?;
    let status_only = std::env::args().any(|a| a == "--status");

    if status_only {
        let pending = tango_core::migration::pending(&pool).await?;
        for name in &tango_core::migration::all() {
            let state = if pending.iter().any(|p| p == name) {
                "pending"
            } else {
                "applied"
            };
            println!("{state:>8}  {name}");
        }
        if pending.is_empty() {
            println!("\nschema is up to date");
        } else {
            println!("\n{} pending: run `tango-api migrate`", pending.len());
        }
        return Ok(());
    }

    let pending = tango_core::migration::pending(&pool).await?;
    if pending.is_empty() {
        println!("[migrate] already up to date");
        return Ok(());
    }
    eprintln!("[migrate] applying {} migration(s):", pending.len());
    for name in &pending {
        eprintln!("  - {name}");
    }
    tango_core::migration::up(&pool).await?;
    eprintln!("[migrate] done");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Loads the project's .env by walking up from here. See `config::load_env`.
    config::load_env();
    let config = config::Config::load();

    // Checked before the logging setup, so a one-shot command does not
    // initialise a subscriber it will never use.
    match std::env::args().nth(1).as_deref() {
        Some("migrate") => return run_migrate(&config).await,
        Some("help") | Some("--help") | Some("-h") => {
            println!("{}", USAGE);
            return Ok(());
        }
        Some(other) => {
            return Err(format!("unknown argument {other:?}\n\n{USAGE}").into());
        }
        None => {}
    }

    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
                format!("{}=info,tower_http=info", env!("CARGO_CRATE_NAME")).into()
            }),
        )
        .with(tracing_subscriber::fmt::layer().without_time())
        .init();

    let pool = match db::connect(&config).await {
        Ok(pool) => pool,
        Err(e) => {
            // A clear failure at startup, rather than a server that binds a port
            // and then 500s every request.
            tracing::error!("could not connect to the database: {e}");
            return Err(format!("database connection failed: {e}").into());
        }
    };

    let state = Arc::new(AppState::new(pool));

    let app = router::<Arc<AppState>>()
        // A search across a large transcript corpus is not instant, and a client
        // that cannot tell a slow query from a dead server will retry into a
        // pile-up.
        .layer((
            TraceLayer::new_for_http(),
            TimeoutLayer::with_status_code(StatusCode::REQUEST_TIMEOUT, Duration::from_secs(30)),
        ))
        .with_state(state);

    let addr: std::net::SocketAddr = config
        .server_addr()
        .parse()
        .map_err(|e| format!("invalid address {}: {e}", config.server_addr()))?;

    // Bound before the log line, not after. This used to print "listening on
    // 127.0.0.1:3000" and only then call bind, so a port already in use
    // produced a line claiming the server was up and an error saying it was
    // not - and the first of those is the one a person reading a terminal
    // believes.
    let listener = tokio::net::TcpListener::bind(addr).await.map_err(|e| {
        format!(
            "could not bind {addr}: {e}. Another tango-api is probably already running: \
                 Get-NetTCPConnection -LocalPort {} -State Listen",
            addr.port()
        )
    })?;

    // After the bind, and still naming the database, so a log line is never
    // ambiguous about which one answered it.
    match config.profile_name() {
        Some(name) => tracing::info!("tango-api listening on {addr}, profile {name}"),
        None => tracing::info!("tango-api listening on {addr}, default database"),
    }

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install ctrl-c handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    tracing::info!("shutting down");
}
