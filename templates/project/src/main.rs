//! A downstream project: its own tables, its own endpoints, the stock routes.
//!
//! This file is the whole integration. It depends on nothing private, copies no
//! handler, and would compile against a released tag exactly as it does against
//! the checkout next to it. Run it after the schema exists:
//!
//! ```text
//! tango-rs migrate                       # the tango-owned tables
//! cargo run -- migrate                    # this project's own table
//! cargo run                               # serve: stock routes + /notes
//! ```
//!
//! Three things are shown here, and they are the three a real project does:
//!
//! 1. **Wrap the stock state.** `ProjectState` holds `Arc<AppState>` and adds
//!    whatever the project needs. One `FromRef` impl is the only glue the stock
//!    handlers require, so one router serves the shared pool *and* the project's
//!    clients.
//! 2. **Merge routes, do not fork them.** `tango_api::router()` is the stock
//!    read view; the project's own routes are merged into it. Copying a handler
//!    out of `tango-api` stops receiving fixes the moment it is copied.
//! 3. **Keep the tables and the ledgers separate.** The project's foreign key
//!    references `videos`, but the project's own migration is its own, applied
//!    by its own command - never an `ALTER` on a tango table.
//!
//! `docs/projects.md` in the tango-rs repository is the long form. This is the
//! compiled version of it.

use std::sync::Arc;

use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    routing::get,
};
use sea_orm::{ConnectionTrait, DatabaseBackend, EntityTrait, Statement};
use serde::{Deserialize, Serialize};

use tango_api::{AppState, config, db, errors::ApiError, router};

/// The project's own state: the stock state plus anything else it needs.
///
/// A real project adds fields here - a mailer, a cache, its own configuration -
/// and reaches them from its handlers with `State<ProjectState>`. The stock
/// handlers never see them: they extract `State<Arc<AppState>>`, which the
/// `FromRef` impl below provides out of this type.
#[derive(Clone)]
struct ProjectState {
    tango: Arc<AppState>,
}

impl FromRef<ProjectState> for Arc<AppState> {
    fn from_ref(state: &ProjectState) -> Self {
        state.tango.clone()
    }
}

/// The project's own routes, typed to the project's own state.
fn notes_router() -> Router<ProjectState> {
    Router::new()
        .route("/notes/health", get(notes_health))
        .route("/notes/{video_id}", get(get_note).put(put_note))
}

/// A note, as it is stored and returned.
///
/// The project's own response type. It is not in `tango-api` because it is not
/// tango's - the stock crate stays a generic read view over the corpus.
#[derive(Serialize)]
struct Note {
    video_id: String,
    note: String,
}

/// The request body for a write: only the field a client may set.
///
/// Separate from the response type so the server owns everything else - the id
/// comes from the path, and a client cannot conjure a timestamp.
#[derive(Deserialize)]
struct NoteBody {
    note: String,
}

/// Proves the shared pool is reachable, and nothing more.
///
/// `PUT /notes/{id}` needs the schema; this does not, so it is the endpoint to
/// hit when something is wrong and you want to know whether the pool or the
/// query is the problem.
async fn notes_health(
    State(state): State<Arc<AppState>>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let answer = state
        .pool
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT 1".to_owned(),
        ))
        .await?;

    Ok(Json(serde_json::json!({ "ok": answer.is_some() })))
}

/// Reads the project's note for a video, or a 404.
///
/// A raw statement because `project_notes` is the project's table and has no
/// entity in `tango-core`: tango does not know it exists. A project that grows
/// enough of these defines its own SeaORM entities in its own module - the same
/// `DeriveEntityModel` tango uses, pointed at the project's tables.
async fn get_note(
    State(state): State<Arc<AppState>>,
    Path(video_id): Path<String>,
) -> Result<Json<Note>, ApiError> {
    let row = state
        .pool
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT video_id, note FROM project_notes WHERE video_id = $1",
            [video_id.clone().into()],
        ))
        .await?;

    match row {
        Some(row) => Ok(Json(Note {
            video_id: row.try_get("", "video_id")?,
            note: row.try_get("", "note")?,
        })),
        None => Err(ApiError::NotFound(format!("no note for {video_id}"))),
    }
}

/// Writes the project's note for a video, creating it or replacing it.
///
/// Two things worth copying:
///
/// - The unknown-video check goes through `tango_core::entities::video`, the
///   entity tango owns. Typed access to a tango table from a project handler is
///   the intended use of depending on `tango-core` directly, and it turns what
///   would be a foreign-key `500` into an honest `404`.
/// - The handler returns `ApiError`, so a database failure comes back in the
///   same `{"error": "..."}` envelope as every stock endpoint. A second error
///   type would be a second dialect on one server, chosen by which endpoint the
///   client happened to call.
async fn put_note(
    State(state): State<Arc<AppState>>,
    Path(video_id): Path<String>,
    Json(body): Json<NoteBody>,
) -> Result<Json<Note>, ApiError> {
    let video = tango_core::entities::video::Entity::find_by_id(video_id.clone())
        .one(&state.pool)
        .await?;
    if video.is_none() {
        return Err(ApiError::NotFound(format!("no video {video_id}")));
    }

    state
        .pool
        .execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "INSERT INTO project_notes (video_id, note) VALUES ($1, $2) \
             ON CONFLICT (video_id) DO UPDATE \
             SET note = EXCLUDED.note, updated_at = now()",
            [video_id.clone().into(), body.note.clone().into()],
        ))
        .await?;

    Ok(Json(Note {
        video_id,
        note: body.note,
    }))
}

/// The project's own migration: its table, and only its table.
///
/// The ordering rule is the one thing that matters. The foreign key in
/// `project_notes` needs `videos` to exist, so this refuses to run until tango's
/// schema is current - which is more useful than a foreign-key error naming a
/// table the project did not create.
///
/// It then runs the one embedded statement. `include_str!` keeps a single copy
/// of the SQL, and `IF NOT EXISTS` makes a second run harmless. A project whose
/// migrations grow past one file switches to a real migrator with its own
/// ledger; the rule that does not change is that it touches only its own tables.
async fn migrate(pool: &sea_orm::DatabaseConnection) -> anyhow::Result<()> {
    let pending = tango_core::migration::pending(pool).await?;
    if !pending.is_empty() {
        anyhow::bail!(
            "{} tango migration(s) pending. Run `tango-rs migrate` (or `tango-api migrate`) \
             first: the tables in migrations/ reference `videos`.",
            pending.len()
        );
    }

    pool.execute_unprepared(include_str!("../migrations/0001_project_notes.sql"))
        .await?;

    println!("project schema up to date");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // The same walk up from the working directory that the CLI and the stock
    // API use, so this project's `.env` is found from wherever the binary is
    // started.
    config::load_env();
    let config = config::Config::load();
    let pool = db::connect(&config).await?;

    if std::env::args().nth(1).as_deref() == Some("migrate") {
        return migrate(&pool).await;
    }

    let state = ProjectState {
        tango: Arc::new(AppState::new(pool)),
    };

    let app = router::<ProjectState>()
        .merge(notes_router())
        .with_state(state);

    let addr: std::net::SocketAddr = config.server_addr().parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("project-template listening on {addr}");

    axum::serve(listener, app).await?;
    Ok(())
}
