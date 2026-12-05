# tango-rs

`tango-rs` is a Rust CLI for harvesting public YouTube **metadata** into
PostgreSQL. It shells out to [yt-dlp](https://github.com/yt-dlp/yt-dlp) or talks
to the YouTube Data API, normalizes what comes back into a relational model, and
keeps PostgreSQL full-text-search vectors in sync automatically.

It is a metadata-ingestion tool, not a downloader. It records video details,
caption availability and transcripts, chapters, playlists, channels, playlist
membership, and which tab (videos, Shorts, live) a video came from. It does not
download media or caption files.

> ### Project status
>
> **Two backends.** `ytdlp` (default) works for videos, playlists, and every
> channel tab, and is the only one that can tell a Short from an ordinary
> upload. `v3` (the YouTube Data API) is implemented for channel harvests and
> is dramatically faster — 60 videos in under three seconds against roughly
> 10-17s each for yt-dlp — and is the only source for `video_count`,
> `view_count`, `uploads_playlist_id`, real playlist positions, and
> `playlist_item_id`. It needs `YOUTUBE_API_KEY`.
>
> A channel can be fully harvested, the database knows whether a harvest was
> complete, an interrupted run resumes where it stopped, and metadata and
> transcripts are both searchable.
>
> Not yet: automatic fallback to yt-dlp when the daily API quota runs out, and
> concurrent yt-dlp extraction. See [Roadmap](#roadmap).

## Documentation

| Document | Contents |
| --- | --- |
| **README.md** (this file) | Install, quick start, commands, using tango-rs in another project, design, limitations |
| **[docs/setup.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md)** | Full setup: Rust, PostgreSQL, schema, yt-dlp, `.env`, verification, troubleshooting |
| **[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md)** | Every command and flag, what it persists, FTS queries, recipes |
| **[docs/api.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/api.md)** | The HTTP API: every endpoint, its parameters, and the semantics that are easy to get wrong |
| **[docs/rpc.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/rpc.md)** | The SQL function contract for querying the database without Rust |
| **[CHANGELOG.md](https://github.com/krvspacetime/tango-rs/blob/main/CHANGELOG.md)** | Release notes, including migration and contract-version changes |
| **[tango-core/src/migration/](https://github.com/krvspacetime/tango-rs/tree/main/tango-core/src/migration)** | Versioned schema migrations, applied by `tango-rs migrate` or `tango-api migrate`, frozen at release by `migrations.lock` |

## Requirements

- **Rust** edition 2024 (1.85+) with Cargo
- **PostgreSQL** — any current release; only standard SQL plus `tsvector`/`GIN`
- **yt-dlp** — must be reasonably current; YouTube changes often
- **`psql`** — for setup and querying only, not by the app itself

No YouTube API key is needed for the default yt-dlp backend. `--backend v3` needs
`YOUTUBE_API_KEY`.

## Profiles and environments

`--profile <name>` picks which database a command talks to. It resolves to the
`DB_URL_<PROFILE>` environment variable, uppercased:

```dotenv
DB_URL=postgresql://tango:…@localhost:5432/tango
DB_URL_STAGING=postgresql://tango:…@staging.example/tango
DB_URL_PROD=postgresql://tango:…@prod.example/tango
```

```powershell
cargo run -- status                      # the default database
cargo run -- --profile staging status    # DB_URL_STAGING
```

A convention rather than a config file, on purpose: the only thing that differs
between environments is the connection string, so a `tango-rs.yaml` would hold a
list of environment-variable names, which is what this is. If profiles ever need
more than a URL, a file starts earning its place.

**This does not copy data between databases.** To get a second environment, use
the tools that already do this well:

```bash
# clone dev into staging, data and schema together
pg_dump "$DB_URL" | psql "$DB_URL_STAGING"

# a fresh environment is one migration away from usable
cargo run -- --profile staging migrate
```

`tango-api` takes the same profiles through `TANGO_PROFILE`, so the two can be
pointed at different databases — worth knowing when the API and the CLI are on
dev and staging respectively.

## Install

```powershell
cargo install tango-rs
```

That builds the CLI from crates.io. The [GitHub releases](https://github.com/krvspacetime/tango-rs/releases)
page carries prebuilt `tango-rs` and `tango-api` binaries for Windows, Linux, and
macOS.

This README writes commands as `cargo run -- ...`, which is what you use inside a
checkout. With an installed binary, drop that prefix: `tango-rs bootstrap`.

## Quick start

### 1. `tango-rs bootstrap`

One command does the setup, and says what is still missing when it cannot:

```powershell
cargo run -- bootstrap
```

It writes a `.env` if there is not one, connects, applies the schema, and then
reports every layer through `doctor`. It deliberately does not create a database
or a role — that needs a superuser this tool does not have — and prints the SQL
to run when the connection fails. See
[docs/setup.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md#1a-tango-rs-bootstrap).

### 2. PostgreSQL

If you would rather do it by hand:

```sql
CREATE ROLE tango WITH LOGIN PASSWORD 'replace-this-password';
CREATE DATABASE tango OWNER tango;
```

### 3. Schema

The schema is applied by the built-in migrator, not by hand:

```powershell
cargo run -- migrate
```

```text
[migrate] applying 27 migration(s):
  - m20260101_000001_create_schema
  - m20260101_000002_channel_metadata_and_source_tab
  ...
  - m20260101_000027_video_chapters
[migrate] done
```

This creates the corpus tables, the search indexes, the transcript and chapter
tables, and the SQL functions, then records what it applied in
`seaql_migrations`. Each migration runs in its own transaction, and re-running
is safe.

Check the state at any time, or revert the most recent migration:

```powershell
cargo run -- migrate --status
cargo run -- migrate --down 1
```

To rebuild from scratch, drop the database and run `migrate` again.

### 4. yt-dlp

Place the executable in the repository root, which is the default lookup path:

```powershell
Invoke-WebRequest https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe -OutFile .\yt-dlp.exe
.\yt-dlp.exe --version
```

Keep it updated — a stale yt-dlp is the most common cause of sudden total
failure:

```powershell
.\yt-dlp.exe --update
```

### 5. Configuration

Create `.env` in the repository root. It is gitignored; never commit it.

```dotenv
DB_URL=postgresql://tango:replace-this-password@localhost:5432/tango
YTDLP_PATH=yt-dlp.exe
```

| Variable | Required | Default |
| --- | --- | --- |
| `DB_URL` | yes | — |
| `YTDLP_PATH` | no | `yt-dlp.exe` in the current directory |
| `YOUTUBE_API_KEY` | only for `--backend v3` | — |

`DB_URL` is the whole connection string and the only database setting there is.
The individual `DB_USERNAME` / `DB_PASSWORD` / `DB_HOST` / `DB_NAME` /
`DB_PORT` / `DB_SSLMODE` settings were removed: they assembled a URL out of
parts a managed provider cannot be configured with, because it needs
`?sslmode=require` on the end and there was nowhere to put it except the URL
itself — which is what every provider hands you. `YTDLP_PATH` may be absolute, or
relative to the **current working directory**; tango-rs does not search `PATH`,
so a global yt-dlp install must be referenced explicitly.

**Pointing at a different database** — Aiven, Neon, Supabase, anything managed:
paste the URL the provider gave you, including its `?sslmode=require`, then run
`cargo run -- migrate`. Walkthrough in
[docs/setup.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md#24-managed-postgresql-aiven-neon-supabase-rds-fly).

Configuration loads *before* CLI parsing, so a valid `.env` is needed even for
`--help`.

### 6. Build and run

```powershell
cargo build
cargo run -- --help
```

Or download the archive from the [releases
page](https://github.com/krvspacetime/tango-rs/releases): `tango-rs.exe` and
`tango-api.exe` built from the tag, with no toolchain needed. Windows for now.

### 7. Verify

```powershell
cargo run -- video "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
```

```sql
SELECT id, title, ts_rank(title_fts, websearch_to_tsquery('never gonna')) AS rank
FROM videos
WHERE title_fts @@ websearch_to_tsquery('never gonna')
ORDER BY rank DESC;
```

A non-empty result means the whole stack is wired correctly. A more complete
verification checklist, including connectivity tests and layered failure
isolation, is in [docs/setup.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md#verifying-the-installation).

## Commands

```text
tango-rs [--backend <backend>] [--timeout <s>] [--profile <name>] <command> [options]
```

Commands: `video`, `playlist`, `channel`, `categorize`, `search`,
`search-transcripts`, `transcript`, `chapters`, `status`, `bootstrap`,
`migrate`, `doctor`.

`--backend ytdlp` is the default (`yt-dlp` is accepted as a synonym).
`--backend v3` needs `YOUTUBE_API_KEY` and is implemented for channel harvests.

### Backends

```powershell
# Data API. Fast, fills every channel statistic, needs YOUTUBE_API_KEY.
cargo run -- --backend v3 channel "@example" --limit 500

# yt-dlp. No key, the only backend that identifies Shorts, good for refreshes.
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 10
```

The two cover different ground. The Data API is the practical choice for a
first full harvest; yt-dlp handles incremental refreshes and takes over when
the daily quota is spent. The full comparison is in
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#backends).

Each v3 page commits on its own and the resume point is stored on the channel,
so a run that stops on exhausted quota continues where it left off instead of
re-spending the units for pages already written. A rejected API key exits
non-zero and says so, rather than looking like a missing channel.

## Harvest a video

```powershell
cargo run -- video "https://www.youtube.com/watch?v=VIDEO_ID"
```

Writes to the database and upserts into `videos`. Also derives caption
availability into `subtitle_availability.manual_langs` and `.auto_langs` — the
latter filtered to native tracks only, with machine translations excluded —
and stores it, which is what makes it possible to ask later which transcripts a
video has without re-harvesting it.

Only the yt-dlp backend can do this. The Data API cannot see caption tracks
without a separate quota-costing call per video, so a v3-only harvest leaves the
column `NULL` — which means *unknown*, not *none*.

`--output` is **opt-in**. Without it nothing is written to disk and nothing is
buffered in memory.

### Harvest a channel

```powershell
# The whole videos tab - no --limit means no cap.
cargo run -- channel "https://www.youtube.com/@example"

# One tab, capped.
cargo run -- channel "https://www.youtube.com/@example" --limit 10

# Several tabs, ten from each.
cargo run -- channel "https://www.youtube.com/@example" --tab videos --tab shorts --limit 10

# All four tabs in one run.
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 10

# Playlists, and their videos.
cargo run -- channel "https://www.youtube.com/@example" `
  --all-tabs --limit 10 --collect-videos --video-limit 10
```

| Option | Default | Notes |
| --- | --- | --- |
| `--limit` | none | Hard cap when given. **Per tab.** Page size for yt-dlp; stopping count for v3. |
| `--tab` | `videos` | `videos`, `shorts`, `live`, `playlists`. Repeatable. yt-dlp only. |
| `--all-tabs` | off | All four tabs in one run. yt-dlp only. |
| `--collect-playlists` | off | Equivalent to adding `playlists` to the tab list |
| `--playlist-limit` | none | |
| `--collect-videos` | off | Videos per discovered playlist |
| `--video-limit` | none | |
| `--skip-existing` | off | Resume mode: skip videos already stored. Harvests are incremental by default; this is the older explicit spelling. |
| `--full` | off | Re-fetch everything, ignoring what is already stored |
| `--skip-channel-refresh` | off | Skip the `/about` metadata fetch |
| `--output` | none | Opt-in. Per-tab files when several tabs are harvested. |

Each run also records which tab every video came from, and stamps
`channels.last_full_sync_at` when every tab was harvested to the end:

```text
[channel] UCHnyfMqiRRG1u-2MsSQLbXA (@veritasium) - 21300000 subscribers
[summary] tab videos: 25 harvested, 0 failed, 0 skipped, 25 linked to uploads playlist
[summary] channel sync: complete - last_full_sync_at updated
```

Without `--limit` a tab is harvested **to the end**, so the harvest is bounded
by the channel rather than by a default nobody asked for. Pass `--limit` for a
cheap trial run or a bounded refresh.

Ctrl+C stops a run rather than killing it: the in-flight yt-dlp call is
abandoned, the queued writes are drained, `last_full_sync_at` is left alone, and
the process exits `130`. Re-running the same command continues from what is
stored. A second Ctrl+C exits immediately. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#stopping-a-run-with-ctrlc).

Harvests are **incremental by default**: a v3 run stops once a page is entirely
older than `channels.latest_published_at`, and a yt-dlp run skips videos already
stored — before the extraction, so the 10–17s call is skipped too. Pass `--full`
to re-fetch everything. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#incremental-is-the-default).

An **existing database** needs a one-time migration before these columns exist —
see [docs/setup.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/setup.md#3-database-schema).

### Harvest a playlist

```powershell
cargo run -- playlist "https://www.youtube.com/playlist?list=PLAYLIST_ID" `
  --collect-videos --video-limit 20
```

Without `--collect-videos` no video records exist, so `--output` writes nothing
even if you pass it.

## Shorts and chapters

```powershell
cargo run -- categorize "@example"
```

Marks a channel's Shorts. The Data API cannot tell a Short from an ordinary
upload, so this lists the channel's Shorts tab with yt-dlp — one flat call, not
one per video — and records the answer. Run it after a harvest. A channel with no
Shorts tab is a no-op success, not a failed run. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#mark-shorts).

```powershell
cargo run -- chapters "@example" --limit 100
```

Backfills chapter lists for already-harvested videos. The Data API has no chapter
field, so this is the only pass that can fill them on a v3-harvested corpus. A
yt-dlp harvest can also store them with `--with-chapters`. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#chapters).

## Transcripts

```powershell
cargo run -- transcript "@example" --limit 5
cargo run -- transcript "@example" --limit 5 --lang "en:en-orig" --dry-run
```

Fetches and indexes transcripts for videos already in the database, writing
per-cue rows for click-to-seek and a deduplicated body for whole-transcript
search. It is its own command rather than part of a harvest, because transcripts
cost a yt-dlp call per video and a `--backend v3` run that quietly shelled out to
yt-dlp would make the backend choice a lie.

Videos the Data API already reported as having no captions are skipped, and
whatever the run learns about which languages a video has — including the signed
download URL for each track — is stored, so a later run does not pay for
discovery again. A request that cannot be satisfied stays unresolved rather than
being quietly filled with a different language. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#transcript).

## Search

Searches video and playlist **metadata** — title, description, and tags — from
the database. Full-text hits rank above fuzzy title matches, and every hit says
which field matched. Transcripts have their own command (see above).

```powershell
cargo run -- search "spider web"
cargo run -- search "quantum computr" --no-fuzzy    # full-text only
cargo run -- search "spider web" --in title,description
cargo run -- search "web slingin" --substring --in description
cargo run -- search "spider" --sort-by published_at # newest first
cargo run -- search "spider web" --channel UCHnyfMqiRRG1u-2MsSQLbXA
cargo run -- search "spider web" --json
```

`--in` chooses which text is searched — `title`, `description`, `tags`, all
three by default — and `--substring` matches it literally instead of through the
full-text index. A video whose title and description both match is one result,
reporting the stronger field, so every hit carries a `matched_field`.
`--sort-by` takes `relevance` (default), `published_at` or `title`; sorting by
anything but relevance discards the tier ordering, which is what "the newest of
whatever matched" means. The API takes the same parameters: `?in=`,
`?substring=true`, `?sort_by=`, `?desc=`.

The fuzzy tier matches **whole words** within `pg_trgm.strict_word_similarity_threshold`
(0.5), so a typo like `spder man` still finds Spider-Man while `podracing` no
longer matches every video whose title contains the word "Podcast". `--no-fuzzy`
is still worth it for a precise query. Details in
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#search).

## Diagnose an install

```powershell
cargo run -- doctor
```

```text
  ok     yt-dlp    2026.06.09
  ok     api key   set
  ok     database  connected
  ok     schema    27 migrations applied
  ok     data      110 videos, 1 playlists, 1 channels
  ok     search    search_content is callable
```

Checks each layer in turn and exits non-zero if anything is broken, so it can
gate a deploy or a cron job. Read-only, and it never contacts YouTube beyond
asking yt-dlp for its version. A missing API key is a warning, not a failure,
because the yt-dlp backend does not need one. See
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#doctor).

## The HTTP API

`tango-api` serves the same database read-only, with no credentials of its own:

```powershell
cargo run -p tango-api            # 127.0.0.1:3000
cargo run -p tango-api -- migrate # apply pending migrations
curl "http://127.0.0.1:3000/search?q=spider+web&in=title,description"
```

It has videos, channels, playlists, transcript and search endpoints, and the
search one calls the same library function the CLI does, so a result ranks
identically in both. `migrate` is available here too, because the API reads a
database it does not create and serving a corpus harvested elsewhere should not
require installing the harvester. Full reference in
[docs/api.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/api.md).

## Using tango-rs in another project

A project can depend on the tango crates without forking this repository: it
keeps its own tables and endpoints, and updates by moving a version requirement
or tag.

```text
project/
  .env               the project's database and yt-dlp settings
  Cargo.toml         tango-core (and tango-api) as dependencies
  src/main.rs        optionally: a server with the project's own endpoints
  migrations/        optionally: the project's own tables
```

`templates/project/` is a complete, compiled example of exactly this shape:
copy it, rename the package, and fill in the `.env`. It is a workspace member,
so `cargo check --workspace` builds it and it cannot rot silently.

### Depend on the crates

Path dependencies while the project and the tool move together:

```toml
[dependencies]
tango-core = { path = "../tango-rs/tango-core" }
tango-api  = { path = "../tango-rs/tango-api" }
```

Published versions from crates.io — updating is changing the requirement and
running `cargo update`:

```toml
[dependencies]
tango-core = "0.3"
tango-api  = "0.3"
```

Git tags pin the exact release when a tag is what the project tracks:

```toml
[dependencies]
tango-core = { git = "https://github.com/krvspacetime/tango-rs", tag = "v0.3.1" }
tango-api  = { git = "https://github.com/krvspacetime/tango-rs", tag = "v0.3.1" }
```

| Crate | Needed for |
| --- | --- |
| `tango-core` | entities, the search contract, migrations, and the shared `.env`/profile resolution. A project with its own server gets it through `tango-api` |
| `tango-api` | serving HTTP: the stock routes, or the stock routes plus the project's own. Depends on `tango-core` only |
| `tango-harvest` | optional; only if the project calls harvest pipelines in-process instead of running the `tango-rs` binary. The API never needs it |

The crates are published to crates.io. A version requirement takes compatible
updates; a tag pins the exact commit. The supported way to harvest is still the
installed binary: it keeps the heavy backends and HTTP clients out of a project
that only wants to read the corpus, and keeps the CLI's resumable, idempotent
behaviour as the one implementation.

### The project's own tables

tango-rs owns these tables and only these:

```text
channels, videos, playlists, playlist_videos,
video_transcripts, video_transcript_documents, video_chapters
```

plus `seaql_migrations`, the ledger of applied migrations. Anything else in the
database is the project's, and tango-rs never reads or writes it.

- **You may reference the tango tables** — a foreign key from `notes` to
  `videos` is fine.
- **tango-rs never renames or drops them.** It does add columns and indexes in
  release versions, so a downstream migration must not assume the column list of
  a tango table is the one it was written against.
- **Do not `ALTER` a tango table.** Add a side table instead. A nullable column
  will not break tango's reads, but it is invisible to tango's entities and can
  collide with a column a later release adds.

```sql
CREATE TABLE project_notes (
  video_id text PRIMARY KEY REFERENCES videos(id) ON DELETE CASCADE,
  note     text NOT NULL
);
```

A project that wants a new YouTube field that tango *should* populate is asking
for an upstream change, not a downstream column.

### Keep the migration ledgers separate

- `seaql_migrations` belongs to tango and is written by `tango-rs migrate`.
- The project's migrations use their own ledger (`project_migrations`,
  `_sqlx_migrations`, whatever the project's migrator uses) and touch only
  project-owned tables.

A `tango-rs` upgrade applies only the migrations the database has not seen; the
project's tables are untouched. The ordering rule is real: run `tango-rs migrate`
before the project's migrator, because a project migration that adds a foreign
key to `videos` needs the tango schema to exist first.

### The project's own endpoints

`tango-api` is a library as well as a binary. A project with its own endpoints
depends on it, merges its routes into `tango_api::router()`, and shares the
configuration walk, the pool, the `{"error": "..."}` envelope, and the
query-string extractor with the stock handlers — rather than copying handlers,
which is how the two come to disagree.

The router is generic over the project's state: wrap `tango_api::AppState`,
implement one `FromRef`, and project handlers can extract their own fields while
the stock handlers keep working. The complete program is
[`tango-api/examples/custom_api.rs`](https://github.com/krvspacetime/tango-rs/blob/main/tango-api/examples/custom_api.rs), compiled
by the workspace so it cannot rot.

Two rules keep the stock API generic: do not add project endpoints to
`tango-api`, and do not fork its handlers. A single API that serves several
projects is a gateway, which is a separate service composing these routers.

### Updating a project

1. Move the tag in `Cargo.toml` (or nothing, with path dependencies) and run
   `cargo update`.
2. Run `tango-rs migrate`.
3. Run `tango-rs doctor` to confirm the schema and search surface.

Released migrations are frozen: `tango-core/migrations.lock` records a hash of
every SQL file at release time, and a test fails when one changes. The SQL
surface is versioned too — `tango_contract_version()` says which semantics a
server has, so a change arrives as a clear failure rather than different
results. Additive changes (new columns, indexes, migrations) arrive in any
version; renames and removals are major versions.

### One database per project

The supported tenancy model is one database per project, selected by profile:

```dotenv
DB_URL=postgresql://tango:...@localhost:5432/project_3
```

The CLI's `--profile` and the API's `TANGO_PROFILE` resolve `DB_URL_<PROFILE>`,
so a project can keep dev and staging apart without a config file. Separate
databases keep migrations, backups, and upgrades independent. The SQL is written
against `public`, so several independent corpora in one database would need
schema support that does not exist yet - use one database per corpus. Two
frontends over the *same* corpus are the other case: one database, several API
binaries.

### Releasing tango-rs

The release checklist is short, and one item is not optional:

1. Bump `version` in `[workspace.package]` and add the entry to `CHANGELOG.md`.
   A minor or major bump also moves the two versions in
   `[workspace.dependencies]` (`tango-core`, `tango-harvest`) with it.
2. `cargo fmt --all -- --check` and `cargo test --workspace`.
3. `scripts/lock-migrations.ps1 -Update` — **only at tag time.** Between tags a
   new migration may still change; editing one already in the lock will fail the
   test.
4. Bump the contract version if the SQL surface changed (see
   [docs/rpc.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/rpc.md)).
5. Tag `v<version>` with an annotated message listing migrations added, the
   contract version, and breaking changes. Push the branch first, then the tag:
   the tag runs `.github/workflows/release.yml`, which builds the Windows
   binaries and attaches them to a GitHub Release whose notes are the tag
   message.

## How it works

```text
CLI (argh) -> Event -> App dispatcher -> YoutubeBackend -> yt-dlp subprocess
                                                        -> Rust models
                                                        -> JSON snapshot
                                                        -> bounded queue -> PostgreSQL
```

1. Configuration loads from the environment and `.env`.
2. CLI arguments become a runtime `Event`.
3. yt-dlp runs as a subprocess with JSON output, no downloads, a 30-second
   socket timeout, and `--ignore-config`.
4. The JSON is deserialized into source-shaped models, and caption availability
   is derived.
5. Harvested video records are written to the requested JSON path, when
   `--output` is given.
6. Database actions go through an in-process bounded queue (capacity 200) to a
   single background writer, which is drained before the process exits.

The database is the normalized long-lived store; JSON output is a per-run
snapshot.

### Layout

```text
tango-core/     the stable platform: schema, entities, migrations, search contract
tango-harvest/  the harvester: backends, harvest pipelines, transcripts, doctor
tango-api/      the read-only HTTP view: library and stock binary
src/            the tango-rs binary: argument parsing and output
templates/project/  a downstream project to copy: own tables, own endpoints
```

One repository, four crates, one lockfile. The API and the harvester have to
agree about the schema, about what a search field means, and about what a valid
query is — and a disagreement there is silent, because both answers look like
plausible results. The code they share lives in `tango-core` rather than being
written twice: the `search_content` call, the field-list parsing and the query
validation were all duplicated in the API, and each was a place for the two to
drift.

The dependency direction is one-way: `tango-harvest` depends on `tango-core`,
and `tango-api` depends on `tango-core` only. Serving the corpus therefore never
compiles a harvester, and a downstream project that only reads the database does
not either. `cargo build --workspace` and `cargo test --workspace` cover all
four.

`tango-api` is a library with a thin binary on top, so a *different* project
merges its own endpoints into `tango_api::router()` instead of forking this one
- see [Using tango-rs in another project](#using-tango-rs-in-another-project).
The router is generic over the project's state, so the project can carry its own
clients and configuration alongside the shared pool. `templates/project/` is a
complete, compiled project of that shape to copy: its own `.env`, its own side
table, and its own endpoints next to the stock ones.

### Data model

```text
channels 1---* videos
channels 1---* playlists
playlists *---* videos   via playlist_videos (with position)
videos  1---* video_transcript_documents   (one body per language and source)
videos  1---* video_transcripts            (per-utterance cues with spans)
videos  1---* video_chapters               (ordered chapter list)
```

`videos.title_fts`, `videos.description_fts`, `videos.tags_fts` and the two
`playlists` equivalents are `GENERATED ALWAYS AS ... STORED` tsvectors, one per
searchable field, so PostgreSQL keeps them current on every write and tango-rs
never updates them directly. GIN indexes on each are created by the schema. One
vector per field rather than a single weighted one because a search has to be
able to say *which* field it should read — see
[docs/commands.md](https://github.com/krvspacetime/tango-rs/blob/main/docs/commands.md#which-text-a-search-reads).

Two caveats on data fidelity, both current behaviour rather than misconfiguration:

- **Channel statistics depend on the backend.** A v3 harvest fills every
  column. The yt-dlp path fills the handle, title, description, thumbnails, and
  subscriber count from `/about`, but `video_count`, lifetime `view_count`, and
  `hidden_subscriber_count` need the Data API.
- **Uploads membership is videos-tab only.** yt-dlp reports the same playlist id
  for the shorts and live tabs, so membership is not fabricated for them.

## Development

```powershell
cargo check      # fast loop
cargo build      # full build
cargo test       # 268 tests, all offline
```

The tests are all offline and need neither a database nor a network: they cover
yt-dlp argument construction, URL and tab normalization, retry classification,
JSON parsing against recorded payloads, the v3 parsing layer, transcript and
chapter normalization, config URL building, and that a released migration has
not changed (`tests/migration_lock.rs`, checked against `migrations.lock`). The
yt-dlp argument tests exist because a single wrong `--ies` value once broke
every playlist fetch in the project without any test noticing.

Not yet covered: anything touching PostgreSQL. Upsert behaviour, the search
function, and the migrations would need a disposable instance in CI.

## Known limitations

Beyond the status note at the top:

- **Exit codes are unreliable on the yt-dlp path.** The process nearly always
  exits `0`, even when extraction or persistence failed. Each run prints
  `[summary]` lines with harvested, failed, and skipped counts — assert on those
  rather than on `$?`. The two exceptions are a v3 run that stopped on an API
  error and a run stopped with Ctrl+C, which exits `130`. The v3 path does exit
  non-zero on an API error.
- **Extraction is sequential.** Each video is a separate subprocess at roughly
  10-17s, bounded by a 120s timeout and retried up to 3 times. That is fine for
  incremental updates, which re-fetch a known set; a first full harvest of a
  large channel is expected to use the Data API v3 backend.
- **Four of seven tabs.** `videos`, `shorts`, `live`, and `playlists` are
  harvestable in one run. `posts` and `community` are not implemented — `/about`
  is used only for channel metadata, not as a data source.
- **Channel statistics are partial.** yt-dlp supplies the handle, title,
  description, thumbnails, and subscriber count. `video_count`, lifetime
  `view_count`, and `hidden_subscriber_count` need the v3 backend.
- **Uploads membership is videos-tab only.** yt-dlp reports the same playlist id
  for the shorts and live tabs, so membership is not fabricated for them.
- **No auto-migration on startup.** Migrations are applied explicitly with
  `tango-rs migrate`, never when a harvest runs.
- **`duration_seconds` can differ by a second** depending on which backend last
  wrote a row: yt-dlp's display string truncates where the Data API rounds.
- **`--ignore-config` is always passed,** so a personal `yt-dlp.conf` is never
  read. Private or age-gated content is not reachable without a code change.

## Roadmap

- **Automatic fallback to yt-dlp on quota exhaustion.** A v3 run reports the
  quota error and stores its resume token, but a re-run on the same day still
  needs an operator to switch backends.
- **Bounded concurrent extraction.** yt-dlp runs one video at a time; the Data
  API is the current answer for a first full harvest.
- **PostgreSQL integration tests in CI.** Upserts, the search functions, and the
  migrations are not exercised by the offline suite yet.
- **Posts and community tabs.** yt-dlp can list them; tango-rs does not model
  them, and no roadmap date is set.

## License

MIT OR Apache-2.0, at your option. The full texts are in
[`LICENSE-MIT`](https://github.com/krvspacetime/tango-rs/blob/main/LICENSE-MIT) and [`LICENSE-APACHE`](https://github.com/krvspacetime/tango-rs/blob/main/LICENSE-APACHE), at the
repository root and beside each crate so a published package carries the text
it names.
