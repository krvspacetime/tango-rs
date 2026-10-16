//! A project's own endpoints next to the stock ones, end to end.
//!
//! This is the shape `docs/projects.md` describes, as a program this workspace
//! compiles: depend on `tango-api` as a library, build the stock `AppState`
//! from the shared configuration, merge your own routes into `router()`, and
//! serve it. A downstream project replaces `users_router` with its real
//! endpoints; nothing else changes.
//!
//! Run it against a database that `tango-rs migrate` has set up, the same way
//! as the stock binary:
//!
//! ```text
//! $env:PORT = '3100'; cargo run -p tango-api --example custom_api
//! ```
//!
//! The compiler check is the point of this file existing: an example that
//! cannot compile is a document that lies, and the first thing to rot when the
//! library's API moves is code in a README.

use std::sync::Arc;

use axum::{Json, Router, extract::State, routing::get};
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde_json::{Value, json};

use tango_api::{AppState, config, db, errors::ApiError, router};

/// The project's own routes.
///
/// The state type is the stock `Arc<AppState>`, which is what makes the merge
/// below a merge rather than a second server: a router has exactly one state
/// type, and a project that invented its own would have to duplicate the stock
/// routes to give them a pool.
fn users_router() -> Router<Arc<AppState>> {
    Router::new().route("/users/health", get(users_health))
}

/// The stock error envelope, used by a custom handler.
///
/// Returning `ApiError` here means a database failure answers with the same
/// `{"error": "..."}` shape and status codes as every stock endpoint - a
/// project that collected its own error type instead would have two error
/// dialects on one server, decided by which endpoint the client happened to
/// call.
async fn users_health(State(state): State<Arc<AppState>>) -> Result<Json<Value>, ApiError> {
    // Reaching the shared pool, which is the other half of what merging buys:
    // one pool, one connection limit, one place the database is configured.
    let answer = state
        .pool
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT 1".to_owned(),
        ))
        .await?;

    Ok(Json(json!({ "ok": answer.is_some() })))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // The stock walk up from the working directory, so the project's `.env` is
    // found from wherever the binary is started - the same rule the CLI and
    // `tango-api` itself follow.
    config::load_env();
    let config = config::Config::load();
    let pool = db::connect(&config).await?;

    let app = router()
        .merge(users_router())
        .with_state(Arc::new(AppState { pool }));

    let addr: std::net::SocketAddr = config.server_addr().parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("custom_api listening on {addr}");

    axum::serve(listener, app).await?;
    Ok(())
}
