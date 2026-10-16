# Using tango-rs in another project

This is the workflow for a project that is *not* this repository: a small repo
of its own that depends on tango-rs, adds its own tables and possibly its own
endpoints, and updates by moving a version tag. Nothing gets cloned and nothing
gets deleted, which is the whole point - the copy-paste-and-prune workflow it
replaces is a fork on day one and stops receiving fixes on day two.

The tool itself does not change: the harvester binary comes from this
repository, and configuration stays the `.env` the project owns. What changes
is how the code is reached.

## The shape

```text
project-3/
  .env               the project's database and yt-dlp settings
  Cargo.toml         tango-core (and tango-api) as dependencies
  src/main.rs        optionally: a server with the project's own endpoints
  migrations/        optionally: the project's own tables
```

The binaries are installed once, from this repository:

```powershell
cargo install --path .           # the harvester: tango-rs
cargo install --path tango-api   # the stock API: tango-api
```

Both walk up from the working directory for the nearest `.env`, so run inside
`project-3/` and they use *its* database - one file configures the CLI and the
API for a project, exactly as it does in this repository.

## Depending on the crates

Two ways, both ordinary Cargo. Path dependencies while the project and the tool
move together (right during development, because updates arrive as soon as the
checkout does):

```toml
[dependencies]
tango-core = { path = "../tango-rs/tango-core" }
tango-api  = { path = "../tango-rs/tango-api" }
```

Git tags once the tool has released versions - updating is changing the tag and
running `cargo update`:

```toml
[dependencies]
tango-core = { git = "<repo-url>", tag = "v0.1.0" }
tango-api  = { git = "<repo-url>", tag = "v0.1.0" }
```

Which crates a project needs:

| Crate | Needed for |
| --- | --- |
| `tango-core` | Reading the entities, calling search, running migrations yourself. A project with its own server gets it through `tango-api` and can list it directly for the parts it calls |
| `tango-api` | Serving HTTP. Either the stock routes, or the stock routes plus the project's own |

There is no `tango-rs` library: the binary is argument parsing and printing,
and a project that needs to harvest does that by running the installed binary
rather than linking it.

## The project's own tables

tango-rs owns these tables and only these:

```text
channels, videos, playlists, playlist_videos,
video_transcripts, video_transcript_documents
```

plus `seaql_migrations`, the ledger of applied migrations. Anything else in the
database is the project's, and tango-rs never reads or writes it. The rules
that make that a promise rather than a habit:

- **You may reference the tango tables** - a foreign key from `users` to
  `videos` is fine.
- **tango-rs never renames or drops them.** It does add columns and indexes in
  release versions, which is why a downstream migration must not assume the
  column list of a tango table is the one it was written against.
- **Your migrations run after `tango-rs migrate`.** The order is the command
  line, not a mechanism: the tool does not know your migrations exist.

Any migrator works, including a plain `.sql` file applied with `psql`, because
the ledger is shared but entries are keyed by name: each migrator applies its
own pending names and ignores everyone else's. Two consequences worth knowing:

- **Name your migrations so they cannot collide**, e.g. `users_0001_...`.
  A collision would silently skip one of the two.
- **Plan forward-only.** `sea-orm`'s `down` reverts "the most recently applied
  migrations" over the whole shared ledger, and a migrator cannot revert a name
  it does not know - so reverts stop working the moment two migrators share a
  database. This repository treats `down` as a testing tool, not an operation,
  for the same reason.

A small `sea-orm` migrator binary in the project is enough:

```rust
// src/bin/migrate.rs - the project's own tables, run after `tango-rs migrate`
use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_table(
                Table::create()
                    .table(Alias::new("users"))
                    .col(ColumnDef::new(Alias::new("id")).integer().primary_key().auto_increment())
                    .col(ColumnDef::new(Alias::new("name")).text().not_null())
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Ok(())
    }
}
```

```powershell
cargo install --path ../tango-rs          # once
tango-rs migrate                          # the tango tables
cargo run --bin migrate                   # + the project's, with DB_URL it reads itself
```

## The project's own endpoints

`tango-api` is a library as well as a binary. A project with its own endpoints
depends on it, merges its routes into the stock router, and shares
configuration, the pool, the `{"error": "..."}` envelope, and the query-string
extractor with the stock handlers - rather than copying handlers, which is how
the two come to disagree.

The complete program is
[`tango-api/examples/custom_api.rs`](../tango-api/examples/custom_api.rs),
compiled by this workspace so it cannot rot. The shape of it:

```rust
use std::sync::Arc;
use axum::{Json, Router, extract::State, routing::get};
use tango_api::{AppState, config, db, errors::ApiError, router};

fn users_router() -> Router<Arc<AppState>> {
    Router::new().route("/users/health", get(users_health))
}

async fn users_health(State(state): State<Arc<AppState>>) -> Result<Json<serde_json::Value>, ApiError> {
    // state.pool is the same shared pool the stock routes use.
    let _ = &state.pool; // query it like any sea-orm connection
    Ok(Json(serde_json::json!({ "ok": true })))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    config::load_env();                    // the walk up for the project's .env
    let config = config::Config::load();
    let pool = db::connect(&config).await?;

    let app = router()
        .merge(users_router())
        .with_state(Arc::new(AppState { pool }));

    let addr: std::net::SocketAddr = config.server_addr().parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

Two details that matter:

- **One pool, one state type.** The stock routes extract
  `State<Arc<AppState>>`, and handlers downstream of the merge extract the same
  value. A project that needs more than the pool should carry it in an axum
  layer or extension; two state types cannot meet in one router.
- **The stock binary's trace and 30-second timeout layers are its own choice.**
  They are applied in `tango-api/src/main.rs`, not in `router()`, so a custom
  server adds whatever layers it wants.

## Updating a project

1. Move the version: change the tag in `Cargo.toml` (or nothing, with path
   dependencies) and run `cargo update`.
2. Run `tango-rs migrate`. It applies only the migrations the database has not
   seen; the project's tables are untouched.
3. Run `tango-rs doctor` to confirm the schema and search surface.

What makes this safe rather than hopeful:

- **Released migrations are frozen.** `tango-core/migrations.lock` records a
  hash of every SQL file at release time, and a test fails when one changes -
  because the ledger stores a migration's *name* and never reads its content
  again, an edited release would otherwise make a fresh database replay to
  something no deployed database has. The guard is
  `scripts/lock-migrations.ps1` and `tango-core/tests/migration_lock.rs`.
- **The SQL surface is versioned.** The functions in [rpc.md](rpc.md) are the
  stable way to query from any language; `tango_contract_version()` says which
  semantics a server has, so a change arrives as a clear failure rather than as
  different results.
- **Additive changes are upgrades, renames are releases.** New columns,
  indexes, and migrations arrive in any version. Renaming or removing a column
  or a function, or changing a function's meaning, is a major version and the
  release notes say so; a project that resists the change can stay on its tag
  indefinitely, because already-applied migrations are never replayed.

If a bump breaks a compile, that is a genuine change to a table or function the
project used; [rpc.md](rpc.md) has the version table, and the release notes for
the tag name the replacements.

## Maintaining tango-rs for downstream projects

The release checklist is short, and one item is not optional:

1. `cargo fmt --check` and `cargo test --workspace`.
2. `scripts/lock-migrations.ps1 -Update` - **only at tag time.** Between tags,
   a new migration may still change, and that is fine; editing one that is
   already in the lock is not, and the test will say so.
3. Bump the contract version if the SQL surface changed (see rpc.md).
4. Tag, and write release notes: migrations added, contract version, breaking
   changes.

The lock exists because the failure it prevents is silent and delayed: a
database that applied a migration never reads it again, so an edit is invisible
until the day someone creates a fresh database and the two disagree with no
error anywhere.

One trap for new SQL: `DROP FUNCTION IF EXISTS` with a *changed* signature is a
silent no-op. Dropping an old overload takes the exact old parameter list - a
migration that "cleans up" with an approximate signature does nothing, and the
first caller to hit the old function gets the old behaviour.

## What does not exist yet

- **No tags yet.** Path dependencies are the way to start today; tags are a
  `git tag` away when this repository is pushed somewhere the projects can
  reach.
- **No published crates.** Internal git tags are enough for one machine or one
  organisation, and publishing is gated on the license decision, which is
  still open.
- **No scaffolding command.** `tango-rs init` (writing a project's `.env` and
  directories) is designed but not built; `bootstrap` in an existing project
  directory already does the useful half.
