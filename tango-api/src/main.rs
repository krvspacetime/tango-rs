use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use sea_orm::DatabaseConnection;
use tokio::signal;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

mod config;
mod db;
mod errors;
mod models;
mod routes;
mod services;

/// A read-only HTTP view of the database `tango-rs` writes.
///
/// The pool is shared and wrapped in an `Arc` so every handler clones a handle
/// rather than opening a connection - which is what exhausts a managed
/// instance's connection limit.
#[derive(Clone)]
pub struct AppState {
    pub pool: DatabaseConnection,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Loads the project's .env by walking up from here. See `load_env`.
    load_env();
    let config = config::Config::load();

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

    let state = Arc::new(AppState { pool });

    let app = Router::new()
        .merge(routes::videos::router())
        .merge(routes::channels::router())
        .merge(routes::playlists::router())
        .merge(routes::search::router())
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

    // Printed before the listener, so a log line is never ambiguous about which
    // database answered it.
    match config.profile_name() {
        Some(name) => tracing::info!("tango-api listening on {addr}, profile {name}"),
        None => tracing::info!("tango-api listening on {addr}, default database"),
    }

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

/// Loads the first `.env` found walking up from the working directory.
///
/// `dotenvy::dotenv()` reads only the current directory, and this API lives in a
/// subdirectory of the project that owns the `.env`. Without the walk, running
/// `cargo run` from `tango-api/` - the obvious thing to do - cannot see the
/// database the CLI writes, and fails with "DB_USERNAME must be set" while the
/// value is sitting one directory up.
///
/// The CLI does the same, so one `.env` configures both as documented.
fn load_env() {
    let mut dir = std::env::current_dir().ok();
    while let Some(candidate) = dir {
        let path = candidate.join(".env");
        if path.is_file() {
            // Not swallowed: a malformed .env is the most likely reason the
            // database settings are missing, and failing quietly here is what
            // makes that hard to see.
            if let Err(e) = dotenvy::from_path(&path) {
                eprintln!("[config] could not read {}: {e}", path.display());
            } else {
                eprintln!("[config] loaded {}", path.display());
            }
            return;
        }
        dir = candidate.parent().map(|p| p.to_path_buf());
    }

    // Nothing found, which is not an error on its own: every setting can also
    // come from the real environment, and the resulting message is about a
    // missing DB_URL rather than a missing file, which is more useful.
    let _ = dotenvy::dotenv();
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
