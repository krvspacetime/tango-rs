//! The read-only HTTP API over the database `tango-rs` writes.
//!
//! Both halves of this crate exist for different consumers. The `tango-api`
//! binary is the stock server: it loads configuration, applies the standard
//! trace and timeout layers, and binds a listener. This library is the part a
//! *different* project depends on, so that project can keep its own endpoints
//! next to the stock ones instead of copying handlers out of here - a copy
//! stops receiving fixes the moment it is made.
//!
//! A downstream project builds the same `AppState`, merges its routes into
//! `router()`, and gets the stock configuration walk, error envelope, and
//! query-string extractor for its own handlers by using the same modules:
//!
//! ```ignore
//! tango_api::config::load_env();
//! let config = tango_api::config::Config::load();
//! let pool = tango_api::db::connect(&config).await?;
//! let app = tango_api::router()
//!     .merge(users::router())
//!     .with_state(Arc::new(tango_api::AppState { pool }));
//! ```
//!
//! `docs/projects.md` has the full workflow; `examples/custom_api.rs` is the
//! same program, compiled by this workspace so the documentation cannot rot.

pub mod config;
pub mod db;
pub mod errors;
pub mod extract;
pub mod models;
pub mod routes;
pub mod services;

use std::sync::Arc;

use axum::Router;
use sea_orm::DatabaseConnection;

/// Shared state for every handler, stock and downstream.
///
/// The pool is shared and wrapped in an `Arc` so every handler clones a handle
/// rather than opening a connection - which is what exhausts a managed
/// instance's connection limit.
///
/// A downstream project constructs the same value (`Arc::new(AppState { pool })`)
/// and passes it to `.with_state`, which is what lets its handlers extract
/// `State<Arc<AppState>>` exactly like the stock ones do. Extra downstream
/// state, if a project needs any, travels as an axum layer or extension rather
/// than a second state type: a router has exactly one.
#[derive(Clone)]
pub struct AppState {
    pub pool: DatabaseConnection,
}

/// The stock read-only API, as a `Router` rather than a running server.
///
/// The binary applies its own trace and timeout layers and binds a listener; a
/// downstream project merges its routes into this value:
///
/// ```ignore
/// let app = tango_api::router()
///     .merge(users::router())
///     .with_state(Arc::new(tango_api::AppState { pool }));
/// ```
///
/// A project that wants only part of the stock surface can merge an individual
/// route module instead, e.g. `tango_api::routes::search::router()`.
pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .merge(routes::videos::router())
        .merge(routes::channels::router())
        .merge(routes::playlists::router())
        .merge(routes::search::router())
}
