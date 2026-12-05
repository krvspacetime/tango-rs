//! The read-only HTTP API over the database `tango-rs` writes.
//!
//! Both halves of this crate exist for different consumers. The `tango-api`
//! binary is the stock server: it loads configuration, applies the standard
//! trace and timeout layers, and binds a listener. This library is the part a
//! *different* project depends on, so that project can keep its own endpoints
//! next to the stock ones instead of copying handlers out of here - a copy
//! stops receiving fixes the moment it is made.
//!
//! A downstream project builds its own state, implements `FromRef` for the
//! stock `AppState`, merges its routes into `router()`, and gets the stock
//! configuration walk, error envelope, and query-string extractor for its own
//! handlers by using the same modules:
//!
//! ```ignore
//! #[derive(Clone)]
//! struct ProjectState {
//!     tango: Arc<tango_api::AppState>,
//!     // the project's own clients, configuration, etc.
//! }
//!
//! impl FromRef<ProjectState> for Arc<tango_api::AppState> {
//!     fn from_ref(state: &ProjectState) -> Self {
//!         state.tango.clone()
//!     }
//! }
//!
//! let app = tango_api::router::<ProjectState>()
//!     .merge(users::router())
//!     .with_state(project_state);
//! ```
//!
//! The README's "Using tango-rs in another project" section has the full
//! workflow; `examples/custom_api.rs` is the same program, compiled by this
//! workspace so the documentation cannot rot.

pub mod config;
pub mod db;
pub mod errors;
pub mod extract;
pub mod models;
pub mod routes;
pub mod services;

use std::sync::Arc;

use axum::{Router, extract::FromRef};
use sea_orm::DatabaseConnection;

/// Shared state for every handler, stock and downstream.
///
/// The pool is shared and wrapped in an `Arc` so every handler clones a handle
/// rather than opening a connection - which is what exhausts a managed
/// instance's connection limit.
///
/// A downstream project wraps this in its own state and implements
/// `FromRef<ProjectState> for Arc<AppState>`; the stock handlers then extract
/// `State<Arc<AppState>>` from the project's state exactly as they do from the
/// stock one. That is what lets a project carry its own clients and
/// configuration without a second state type or an untyped extension.
///
/// The struct is `#[non_exhaustive]` and has a constructor so a field added
/// here is not a breaking change for every downstream project.
#[derive(Clone)]
#[non_exhaustive]
pub struct AppState {
    pub pool: DatabaseConnection,
}

impl AppState {
    pub fn new(pool: DatabaseConnection) -> Self {
        Self { pool }
    }
}

/// The stock read-only API, as a `Router` rather than a running server.
///
/// The binary applies its own trace and timeout layers and binds a listener; a
/// downstream project merges its routes into this value:
///
/// ```ignore
/// let app = tango_api::router::<ProjectState>()
///     .merge(users::router())
///     .with_state(project_state);
/// ```
///
/// The generic state is what makes the merge work for a project with more than
/// a pool. `S` is the project's state; `Arc<AppState>` must be extractable from
/// it, which is the one `FromRef` impl a project writes. The stock binary uses
/// `S = Arc<AppState>` and needs no impl at all.
///
/// A project that wants only part of the stock surface can merge an individual
/// route module instead, e.g. `tango_api::routes::search::router()`.
pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<AppState>: FromRef<S>,
{
    Router::new()
        .merge(routes::videos::router())
        .merge(routes::channels::router())
        .merge(routes::playlists::router())
        .merge(routes::search::router())
}
