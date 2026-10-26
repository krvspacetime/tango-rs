# Using tango-rs in another project

This is the workflow for a project that is *not* this repository: a small repo
of its own that depends on the tango crates, adds its own tables and possibly its
own endpoints, and updates by moving a version tag. Nothing gets cloned and
nothing gets deleted, which is the whole point - the copy-paste-and-prune
workflow it replaces is a fork on day one and stops receiving fixes on day two.

The tool itself does not change: the harvester binary comes from this
repository, and configuration stays the `.env` the project owns. What changes is
how the code is reached.

## The shape

```text
project-3/
  .env               the project's database and yt-dlp settings
  Cargo.toml         tango-core (and tango-api) as dependencies
  src/main.rs        optionally: a server with the project's own endpoints
  migrations/        optionally: the project's own tables
```

A working version of exactly this is
[`templates/project/`](../templates/project/) in this repository: copy it,
rename the package, and fill in the `.env`. It is a workspace member so `cargo
check --workspace` compiles it, and CI additionally builds it as a package of
its own, with its path dependencies rewritten to the tag dependencies a copy
would use, so it cannot rot without failing a build. The rest of this document
is the reasoning behind what is in it.

The binaries are installed once, from this repository or a release:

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
| `tango-core` | Reading the entities, calling search, running migrations yourself, resolving the shared `.env`/profile. A project with its own server gets it through `tango-api` and can list it directly for the parts it calls |
| `tango-api` | Serving HTTP. Either the stock routes, or the stock routes plus the project's own. Depends on `tango-core` only |
| `tango-harvest` | Optional. Only if the project wants to call harvest pipelines in-process instead of running the `tango-rs` binary. The API never needs it |

The supported way to harvest is still the installed binary. It keeps the heavy
backends and the process/HTTP clients out of a project that only wants to read
the corpus, and it keeps the CLI's resumable, idempotent behaviour as the one
implementation. `tango-harvest` exists as a library because the CLI is a thin
shell over it; linking it is allowed, not required.

## The project's own tables

tango-rs owns these tables and only these:

```text
channels, videos, playlists, playlist_videos,
video_transcripts, video_transcript_documents
```

plus `seaql_migrations`, the ledger of applied migrations. Anything else in the
database is the project's, and tango-rs never reads or writes it. The rules
that make that a promise rather than a habit:

- **You may reference the tango tables** - a foreign key from `notes` to
  `videos` is fine.
- **tango-rs never renames or drops them.** It does add columns and indexes in
  release versions, which is why a downstream migration must not assume the
  column list of a tango table is the one it was written against.
- **Do not `ALTER` a tango table.** Add a side table instead. A nullable column
  will not break tango's reads, but it is invisible to tango's entities and can
  collide with a column a later release adds. The side table is the stable
  version of the same idea.
- **Your migrations run after `tango-rs migrate`.** The order is the command
  line, not a mechanism: the tool does not know your migrations exist.

### Side tables, not new columns

If a project needs per-video data tango does not model:

```sql
CREATE TABLE project_notes (
  video_id text PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
  note     text NOT NULL
);
```

Tango never reads it and never writes it. It survives every tango upgrade, and
tango can add columns to `videos` forever without a migration collision. A
project that wants a new YouTube field that tango *should* populate is asking
for an upstream change, not a downstream column: add it to the entity, the
backend mapping, the migration, and the API model in this repository.

### Migrations: keep the ledgers separate

The clean arrangement is two ledgers in one database:

- `seaql_migrations` belongs to tango and is written by `tango-rs migrate`.
- The project's migrations use their own ledger (`_sqlx_migrations`,
  `project_migrations`, whatever the project's migrator uses) and touch only
  project-owned tables.

That removes the two failure modes of a shared ledger: a name collision silently
skipping one migration, and `down` reverting "the most recently applied
migrations" over a ledger that contains names the migrator does not know.

If the project uses `sea-orm-migration` anyway, it will share `seaql_migrations`.
That still applies correctly - each migrator only looks at its own names - but
prefix names (`project_0001_...`) and treat `down` as a testing tool, not an
operation.

A plain `.sql` file applied with `psql` is enough for a small project, and the
template files are written to be re-runnable, but a file that has been applied
somewhere must never be edited: its content is not read again, so a change to it
is invisible until the day a fresh database is built from it. The template
therefore has a ledger of its own - `project_migrations`, one row per applied
file, written in the same transaction as the file - which is roughly thirty
lines and enough for a project of any size that only adds tables. A
`sqlx::migrate!` runner is the next step up when ordering, reversibility, or
checksums start to matter:

```rust
// src/bin/migrate.rs - the project's own tables, run after `tango-rs migrate`
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pool = sqlx::PgPool::connect(&std::env::var("DB_URL")?).await?;
    sqlx::migrate!("./migrations").run(&pool).await?;
    Ok(())
}
```

```powershell
cargo install --path ../tango-rs          # once
tango-rs migrate                          # the tango tables
cargo run --bin migrate                   # + the project's, with DB_URL it reads itself
```

The one ordering rule is real: a project migration that adds a foreign key to
`videos` needs the tango schema to exist first. Run `tango-rs migrate` before the
project's migrator in deployment, not the other way around.

## The project's own endpoints

`tango-api` is a library as well as a binary. A project with its own endpoints
depends on it, merges its routes into the stock router, and shares
configuration, the pool, the `{"error": "..."}` envelope, and the query-string
extractor with the stock handlers - rather than copying handlers, which is how
the two come to disagree.

The router is generic over the project's state. The project wraps the stock
`AppState`, implements one `FromRef`, and can then carry its own clients and
configuration without a second state type or an untyped extension.

The complete program is
[`tango-api/examples/custom_api.rs`](../tango-api/examples/custom_api.rs),
compiled by this workspace so it cannot rot. The shape of it:

```rust
use std::sync::Arc;
use axum::{Json, Router, extract::{FromRef, State}, routing::get};
use tango_api::{AppState, config, db, errors::ApiError, router};

#[derive(Clone)]
struct ProjectState {
    tango: Arc<AppState>,
    // mailer, cache, project config, ...
}

impl FromRef<ProjectState> for Arc<AppState> {
    fn from_ref(state: &ProjectState) -> Self {
        state.tango.clone()
    }
}

fn users_router() -> Router<ProjectState> {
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

    let state = ProjectState { tango: Arc::new(AppState::new(pool)) };
    let app = router::<ProjectState>()
        .merge(users_router())
        .with_state(state);

    let addr: std::net::SocketAddr = config.server_addr().parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
```

Three details that matter:

- **One router, one state type.** The stock handlers extract
  `State<Arc<AppState>>`; the project's state provides it through `FromRef`.
  Project handlers extract `State<ProjectState>` for their own fields.
- **The stock binary's trace and 30-second timeout layers are its own choice.**
  They are applied in `tango-api/src/main.rs`, not in `router()`, so a custom
  server adds whatever layers it wants.
- **Do not add project endpoints to `tango-api`.** The stock crate stays a
  generic read view. A single API that serves several projects is a gateway,
  which is a separate service that composes these routers.

`config::Config::load()` panics when `DB_URL` is missing, which is the right
failure for a binary that has nothing to do without a database. A project that
already has a configuration of its own - a file, flags, a secret manager - has
three other doors, so it does not have to put a URL into the process environment
just to reach the pool:

```rust
// The database is mine; HOST and PORT still come from the environment.
let config = config::Config::with_db(DbConfig::from_url(url))?;

// Both are mine; nothing is read from the environment.
let config = config::Config::new(DbConfig::from_url(url), "0.0.0.0", 8080);

// Reading the environment, but reporting the failure instead of panicking.
let config = config::Config::try_load()?;
```

This matters beyond tidiness: `db::connect` owns the pool size and the two
connect timeouts, tuned for a managed instance. A project that builds its own
`ConnectOptions` to keep its URL to itself inherits none of that.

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

## One database per project

The supported tenancy model is one database per project, selected by profile:

```dotenv
DB_URL=postgresql://tango:...@localhost:5432/project_3
```

The CLI's `--profile` and the API's `TANGO_PROFILE` already resolve
`DB_URL_<PROFILE>`, so a project can keep dev and staging apart without a config
file. Separate databases keep migrations, backups, permissions, and upgrades
independent, and they avoid the table-name collisions that a shared corpus
would create.

Two projects that are *frontends over the same corpus* are the other case: one
database, several API binaries. That is still one corpus, not two.

Many independent corpora in one database would need Postgres schema support
(`tango.*`), which the SQL currently does not have - it is written against
`public`. Do not emulate it with table prefixes; use a database per corpus until
schema support exists.

## Maintaining tango-rs for downstream projects

The release checklist is short, and one item is not optional:

1. Bump `version` in `[workspace.package]` and add the entry to `CHANGELOG.md`.
   Members write `version.workspace = true`, so that one line renames them all. A
   **minor or major** bump also needs the two versions in
   `[workspace.dependencies]` (`tango-core`, `tango-harvest`) moved with it: a
   member's `tango-core.workspace = true` carries the version from there, cargo
   requires it to match the path beside it, and `^0.1.2` accepts `0.1.3` but not
   `0.2.0`. Forgetting it fails the build (`path dependency ... does not match
   package version ...`) rather than the publish, which is the better direction,
   but it is still a tag that does not build. A patch bump is the one-line edit.
   The template under `templates/` keeps its own literal version and is not part
   of a release.
2. `cargo fmt --all -- --check` and `cargo test --workspace`.
3. `scripts/lock-migrations.ps1 -Update` - **only at tag time.** Between tags,
   a new migration may still change, and that is fine; editing one that is
   already in the lock is not, and the test will say so.
4. Bump the contract version if the SQL surface changed (see rpc.md).
5. Tag `v<version>` with an annotated message: migrations added, contract
   version, breaking changes. `CHANGELOG.md` is the long form a project reads
   before moving its tag. Pushing the tag runs
   `.github/workflows/release.yml`, which builds the Windows binaries from that
   commit and attaches them to a GitHub Release whose notes are this message -
   which is why the tag must be annotated, not just created.
   Before that: `git push` the branch first, so the tag points at a commit
   `main` also has. A tag on an unpushed commit still builds - the workflow
   checks out the tag - but the release would describe code nobody can read yet.

The lock exists because the failure it prevents is silent and delayed: a
database that applied a migration never reads it again, so an edit is invisible
until the day someone creates a fresh database and the two disagree with no
error anywhere.

One trap for new SQL: `DROP FUNCTION IF EXISTS` with a *changed* signature is a
silent no-op. Dropping an old overload takes the exact old parameter list - a
migration that "cleans up" with an approximate signature does nothing, and the
first caller to hit the old function gets the old behaviour.

## What does not exist yet

- **No published crates.** `v0.1.0` is a tag on this repository, so a project
  can depend on it by git tag today. Publishing to crates.io is possible - the
  license is decided, the per-crate license files are in place, and `cargo
  package` produces a complete archive for every crate - but nothing has been
  published, and a project does not need it: a tag is enough.
- **Windows binaries only.** A `v*` tag builds `tango-rs.exe` and `tango-api.exe`
  on `windows-latest` and attaches them, with the README and both licence files,
  to a GitHub Release whose notes are the annotated tag message
  (`.github/workflows/release.yml`). Linux and macOS builds are not there yet.
  Tags pushed before that workflow existed have no release; run the `Release`
  workflow by hand from `main` with the tag as input to backfill one.

Scaffolding is no longer on this list. [`templates/project/`](../templates/project/)
is the answer to "how do I start a project": a tested template, copied rather
than generated, because a template that CI compiles cannot rot the way generated
strings do. `tango-rs bootstrap` in an existing project directory does the other
useful half - `.env`, migrations, and `doctor`.
