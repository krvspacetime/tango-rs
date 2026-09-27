# Setup guide

Everything needed to get `tango-rs` from a clean clone to a working harvest.

> **Read this first:** the project does **not** currently run end to end for
> channels. `video` and `channel --limit N` (videos tab) work. `playlist` and
> `channel --collect-playlists` are broken by a known bug — see
> [Known blockers](#known-blockers-that-stop-an-end-to-end-channel-harvest).
> Setup below gets you to a state where the working commands run; it does not
> fix those bugs.

## Contents

- [Requirements](#requirements)
- [1. Rust toolchain](#1-rust-toolchain)
- [2. PostgreSQL](#2-postgresql)
- [3. Database schema](#3-database-schema)
- [4. yt-dlp](#4-yt-dlp)
- [5. Environment configuration](#5-environment-configuration)
- [6. Build and verify](#6-build-and-verify)
- [Verifying the installation](#verifying-the-installation)
- [Routine operations](#routine-operations)
- [Troubleshooting](#troubleshooting)

## Requirements

| Requirement | Version used in testing | Notes |
| --- | --- | --- |
| Rust | edition 2024 toolchain | `edition = "2024"` in `Cargo.toml`, so you need a toolchain from Rust 1.85 onwards |
| PostgreSQL | 18.x | Any currently supported release should work; only standard SQL plus `tsvector`/`GIN` is used |
| yt-dlp | 2026.06.09 | Must be recent — see [yt-dlp](#4-yt-dlp) |
| `psql` client | bundled with PostgreSQL 18 | Not required by the app itself, only for setup and querying |

Network access to YouTube is required at run time. tango-rs does not use the
YouTube Data API, so no API key is needed.

## 1. Rust toolchain

```powershell
rustup update stable
rustc --version
cargo --version
```

If the build fails with an edition-related error, `rustup update` will fix it.

## 2. PostgreSQL

### 2.1 Install

Install PostgreSQL 18 and make sure the service is running. On Windows the
installer registers a service; check it with:

```powershell
Get-Service *postgres* | Format-Table Status, Name, DisplayName
```

If the status is not `Running`, start it:

```powershell
Start-Service postgresql-x64-18
```

### 2.2 Locate `psql`

`psql` is often not on `PATH`. The bundled binary usually lives at:

```text
C:\Program Files\PostgreSQL\18\bin\psql.exe
```

If you prefer `psql` on `PATH` for the rest of this document, either add that
directory to `PATH` for the session, or set a shorthand variable.

```powershell
# PowerShell, current session only
$env:Path += ";C:\Program Files\PostgreSQL\18\bin"
```

In the examples below, `psql` is used as shorthand. Substitute the full path if
it is not on your `PATH`.

### 2.3 Create the role and database

Connect as the superuser. On a fresh install the `postgres` role has no usable
password on some platforms, so connecting over the local socket or trusting
`localhost` auth may be required — use whatever your install expects.

```powershell
psql -U postgres -d postgres
```

```sql
CREATE ROLE tango WITH LOGIN PASSWORD 'replace-this-password';
CREATE DATABASE tango OWNER tango;
\q
```

Replace the role name, password, and database name with your own. Keep track of
what you chose: those exact values go into `.env` in the next-but-one step.

> If you use a role name other than `tango`/`postgres`, remember it. The
> `DB_USERNAME` value is used verbatim in the connection string.

## 3. Database schema

The canonical schema is [`docs/initial_schema.sql`](initial_schema.sql). It is
executable and applies cleanly in the order written.

### 3.1 Create a fresh database (recommended)

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/postgres" `
  -c "CREATE DATABASE tango;"
```

### 3.2 Apply the schema

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/tango" `
  -v ON_ERROR_STOP=1 `
  -f docs/initial_schema.sql
```

`-v ON_ERROR_STOP=1` matters: without it `psql` can exit 0 after a failed
statement, and you will believe the schema applied when it did not.

Every statement is `IF NOT EXISTS`, so re-running is safe. It will **not**
migrate an existing database, and it will not repair a drifted one.

### 3.3 Confirm the schema landed

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/tango" -c "\dt"
```

Expect six tables:

```text
channels, playlist_videos, playlists, video_transcript_documents, video_transcripts, videos
```

Confirm the full-text-search columns and indexes exist:

```sql
SELECT table_name, data_type
FROM information_schema.columns
WHERE column_name = 'fts';

SELECT indexname FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexname;
```

The first query must return rows for `videos` and `playlists` with data type
`tsvector`. The second must include `videos_fts_idx` and `playlists_fts_idx` —
the GIN indexes are what keep `fts @@ tsquery` fast.

### 3.4 Clean rebuild

To start completely fresh, drop and recreate rather than re-applying:

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/postgres" `
  -c "DROP DATABASE IF EXISTS tango;" `
  -c "CREATE DATABASE tango OWNER tango;"
```

Close any other sessions connected to the database first, or the `DROP` will
fail.

### 3.5 Upgrading an existing database

If you created the database before channel metadata and harvest-tab tracking
were added, apply the incremental migration. Without it, harvest runs fail with
`column "source_tab" of relation "videos" does not exist`.

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/tango" `
  -v ON_ERROR_STOP=1 `
  -f docs/migrations/0002_channel_metadata_and_source_tab.sql
```

It is safe to re-run, and it backfills `source_tab` for existing rows from data
already stored. The backfill is an inference: a video of 60 seconds or less is
labelled `shorts`, anything flagged as a live broadcast is labelled `live`, and
everything else `videos`. A later harvest overwrites it with the real tab.

`last_full_sync_at` is deliberately left `NULL` by the migration. It means "this
channel is known to be completely harvested", which is not true of any database
that was harvested with a `--limit`: a truncated run and a complete one are
indistinguishable after the fact. The next complete run sets it.

### 3.6 Upgrading an existing database further

Apply the incremental migrations in order after `0002`:

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/tango" `
  -v ON_ERROR_STOP=1 -f docs/migrations/0003_duration_seconds.sql
```

`0003` replaces the ambiguous `duration` text column with
`duration_seconds integer`. It backfills from either format already stored -
ISO 8601 from the Data API or a display string from yt-dlp - leaves anything
unrecognised as `NULL` rather than guessing, and drops the old column. Safe to
re-run.

### 3.7 About migrations

There is no migration runner and no schema versioning. `docs/initial_schema.sql`
plus the scripts in `docs/migrations/` are the whole story. If you change the
schema, you are on your own for migrating existing databases — see item 8 in
[todo.md](todo.md).

## 4. yt-dlp

tango-rs shells out to yt-dlp. It is **not** a Rust dependency and not managed
by cargo.

### 4.1 Install

The simplest arrangement is the official Windows executable in the repository
root, which is already the default lookup path:

```powershell
Invoke-WebRequest https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe -OutFile .\yt-dlp.exe
.\yt-dlp.exe --version
```

`yt-dlp.exe` is in `.gitignore`, so this file is not committed — every developer
downloads their own.

Alternatively install it globally:

```powershell
winget install yt-dlp.yt-dlp
```

> A global install is **not** sufficient on its own. tango-rs never searches
> `PATH`; it resolves the executable from `YTDLP_PATH`, or falls back to
> `yt-dlp.exe` in the current working directory. If you install globally, point
> `YTDLP_PATH` at the installed binary.

### 4.2 Keep it current

This matters more than usual. YouTube changes frequently, and a stale yt-dlp
starts failing with confusing extractor errors. The version matters here in
practice: the build tested against `2026.06.09`.

```powershell
.\yt-dlp.exe --version
.\yt-dlp.exe --update
.\yt-dlp.exe --version
```

yt-dlp also prints a loud warning when its version is more than 90 days old.
tango-rs passes `--no-warnings`, which suppresses that message, so **check
`--version` manually** rather than relying on run output.

If `--update` does not work for your installation method, update through that
method instead (`winget upgrade yt-dlp.yt-dlp`, a package manager, or replacing
the downloaded binary with the latest release).

### 4.3 Configuration and authentication

tango-rs always passes `--ignore-config`, so a personal yt-dlp config file is
never read. Consequences:

- Options you would normally set in `yt-dlp.conf` (proxy, rate limit, output
  template, cookies file) have no effect.
- To authenticate, the cookie arguments would have to be added to the argument
  lists in `src/services/youtube/ytdlp.rs`. There is no config surface for it
  today.

This keeps normal public runs reproducible, at the cost of making private or
age-gated content unreachable without a code change.

## 5. Environment configuration

### 5.1 Create `.env`

Create `.env` in the repository root, next to `Cargo.toml`. It is gitignored —
never commit it.

Using a single connection URL:

```dotenv
DB_URL=postgresql://tango:replace-this-password@localhost:5432/tango
YTDLP_PATH=yt-dlp.exe
```

Or the individual settings:

```dotenv
DB_USERNAME=tango
DB_PASSWORD=replace-this-password
DB_NAME=tango
DB_HOST=localhost
DB_PORT=5432
YTDLP_PATH=yt-dlp.exe
```

### 5.2 Variables

| Variable | Required | Default | Purpose |
| --- | --- | --- | --- |
| `DB_URL` | conditional | — | Full PostgreSQL connection URL. **Takes precedence** over everything below when set. |
| `DB_USERNAME` | yes, unless `DB_URL` | — | Role name. Required — startup fails without it. |
| `DB_PASSWORD` | no | — | Omitted from the URL when unset; you will be prompted by `psql` but sea-orm is not interactive. |
| `DB_NAME` | yes, unless `DB_URL` | — | Database name. Required — startup fails without it. |
| `DB_HOST` | no | `localhost` | |
| `DB_PORT` | no | omitted | Omitted from the URL when unset; libpq then uses 5432. |
| `YTDLP_PATH` | no | `yt-dlp.exe` in the current directory | Absolute, or relative to the **current working directory**, not the executable's location. |
| `YOUTUBE_API_KEY` | only for `--backend v3` | — | Data API key. Not needed for the yt-dlp backend. |

The connection string is assembled in `src/config.rs` as
`postgresql://USER:PASSWORD@HOST[:PORT]/DATABASE`.

### 5.3 Startup ordering gotcha

Configuration is loaded **before** CLI parsing in `src/main.rs`. A valid `.env`
is therefore required even for:

```powershell
cargo run -- --help
```

If you see `Missing DB_USERNAME` or `Missing DB_NAME` while trying to read help,
that is why. It is a startup-order wart, not a broken install.

### 5.4 Path resolution gotcha

`YTDLP_PATH` is resolved against the process working directory. Always run
tango-rs from the repository root, or pass an absolute path. Running the binary
from `target/debug/` with a relative `YTDLP_PATH` will not find it, and the
error surfaces only as `yt-dlp not found at: ...`.

## 6. Build and verify

```powershell
cargo build
cargo run -- --help
```

`cargo check` is the faster loop while editing. A clean build currently emits
warnings (unused imports, dead code, an invalid `cls` dependency); they are not
errors.

Expected help output:

```text
Usage: tango-rs.exe [--backend <backend>] <command> [<args>]

Tango: A lightweight YouTube metadata harvesting tool.

Options:
  --backend         backend engine to use: 'ytdlp' or 'v3' (default: ytdlp).
  --help, help      display usage information

Commands:
  video             Extract metadata for a single video.
  playlist          Extract metadata for a specific playlist.
  channel           Extract metadata for a channel.
```

## Verifying the installation

Work through these in order. Each step isolates one layer, so a failure tells
you where to look.

**1. yt-dlp runs**

```powershell
.\yt-dlp.exe --version
```

**2. PostgreSQL is reachable**

```powershell
psql "postgresql://tango@localhost:5432/tango" -c "SELECT current_database(), current_user, now();"
```

Omit the password to be prompted. If this fails, the database is the problem,
not tango-rs.

**3. The app can connect and write — the real smoke test**

```powershell
cargo run -- video "https://www.youtube.com/watch?v=dQw4w9WgXcQ" --output video.json
```

Look for these lines on stderr, in order:

```text
[event] handling HarvestVideo for: ...
  -> [timing] yt-dlp fetched video in ...
[db] processing 1 database writes...
[db-queue] queue processed completely. shutting down...
```

Then confirm the row and, importantly, that FTS is populated:

```sql
SELECT id, title, left(fts::text, 60) AS fts FROM videos ORDER BY created_at DESC LIMIT 1;

SELECT id, title, ts_rank(fts, websearch_to_tsquery('never gonna')) AS rank
FROM videos
WHERE fts @@ websearch_to_tsquery('never gonna')
ORDER BY rank DESC;
```

If the video row appears but the FTS query returns nothing, the generated column
is not behaving as expected — re-check section 3.3.

**4. A single channel tab (known-good path)**

```powershell
cargo run -- channel "https://www.youtube.com/@veritasium" --limit 2 --output channel-videos.json
```

```sql
SELECT c.title AS channel, count(*) AS videos
FROM videos v JOIN channels c ON c.id = v.channel_id
GROUP BY c.title;
```

Note that `channels` rows will have `NULL` in every statistic column. That is
current behaviour, not a broken install — see [todo.md](todo.md).

## Known blockers that stop an end-to-end channel harvest

These are code bugs, not setup problems. They are listed here so the symptoms
are not mistaken for a misconfiguration.

### `--ies` means `--use-extractors`, not `--ignore-errors`

`src/services/youtube/ytdlp.rs` passes `--ies youtube` in
`extract_playlist_metadata`. `--ies` is yt-dlp's alias for
`--use-extractors`, so this **restricts extraction to the `youtube` extractor
only** — it is not a synonym for `--ignore-errors` as the code appears to assume.

Playlist and channel URLs are served by the `youtube:tab` extractor, which the
restriction excludes. Every playlist fetch therefore fails with:

```text
ERROR: No suitable extractor found for URL https://www.youtube.com/playlist?list=...
Error: invalid type: null, expected struct PlaylistDetail at line 1 column 4
```

The other three call sites already pass `--ies "youtube:tab,youtube"` and are
unaffected. The fix is to make the playlist call site match them.

This blocks `playlist` entirely and blocks `channel --collect-playlists`
entirely, which is what makes the "harvest a whole channel" goal unreachable.

### A null response is reported as a deserialization error

When yt-dlp fails, it prints the real reason to stderr and emits `null` on
stdout. The backend reads the first non-empty stdout line and hands it to serde,
so the user sees `invalid type: null, expected struct PlaylistDetail` instead of
the actual cause. The child exit status is never checked. Capturing stderr and
surfacing it would make the next class of failure obvious.

### Playlist ids from the tab listing: withdrawn, this was never a bug

This section previously claimed that some channels return unusable 13-character
playlist ids. That was a misdiagnosis: the check was run with the broken
`--ies youtube` arguments, so the extractor restriction produced "No suitable
extractor found" and the id was blamed for it.

With the corrected `--ies "youtube:tab,youtube"`, the ids that prompted this
(`@KylesStreamDump` → `PLXfqJgR76_aM`) extract without difficulty. No
validation or fallback logic is needed.

### Nothing in the app can query FTS

The `fts` columns work correctly in PostgreSQL, but tango-rs has no search
command and no code that references `fts` at all. Today, full-text search
requires writing the `psql` query by hand. See
[commands.md](commands.md#full-text-search) for the queries to use.

This is the remaining blocker for an end-to-end "harvest a channel with FTS":
harvesting and searching are both necessary, and only harvesting is built.

### There is no "harvest everything" mode

`--limit` is passed to yt-dlp as `--playlist-end={limit}` and also truncates the
result set, so the run is always bounded. Collecting a channel's full history
means picking a large `--limit` by hand and waiting, one yt-dlp subprocess at a
time, sequentially — roughly 10-15 seconds per video. A thousand-video channel
is a multi-hour run.

## Routine operations

**Update yt-dlp** — the most common maintenance task:

```powershell
.\yt-dlp.exe --update
.\yt-dlp.exe --version
```

**Rebuild the schema from scratch:**

```powershell
psql "postgresql://tango:replace-this-password@localhost:5432/postgres" `
  -c "DROP DATABASE IF EXISTS tango;" -c "CREATE DATABASE tango OWNER tango;"
psql "postgresql://tango:replace-this-password@localhost:5432/tango" `
  -v ON_ERROR_STOP=1 -f docs/initial_schema.sql
```

**Count what has been harvested:**

```sql
SELECT
  (SELECT count(*) FROM channels)   AS channels,
  (SELECT count(*) FROM videos)     AS videos,
  (SELECT count(*) FROM playlists)  AS playlists,
  (SELECT count(*) FROM playlist_videos) AS playlist_links;
```

**Inspect a video:**

```sql
SELECT id, title, duration, view_count, like_count, published_at, transcript_status
FROM videos
ORDER BY updated_at DESC
LIMIT 10;
```

**Useful `psql` meta-commands:** `\dt` list tables, `\d videos` describe a table,
`\conninfo` show the current connection, `\x` toggle expanded output,
`\timing` show query timings.

## Troubleshooting

**`Missing DB_USERNAME` or `Missing DB_NAME`**
No `.env`, or the file is not in the current working directory, or the variable
is misspelled. Remember these are checked before CLI parsing, so this appears
even for `--help`.

**`yt-dlp not found at: ...`**
`YTDLP_PATH` is relative and you are not in the repository root, or the
executable is not there. Use an absolute path, or run from the root.

**`No suitable extractor found for URL https://www.youtube.com/playlist?list=...`**
This is the `--ies` bug above, not a URL typo and not a stale yt-dlp. A video or
channel-tab URL failing the same way would be a real extraction problem worth
investigating with a direct yt-dlp call.

**`error: relation "videos" does not exist`**
The database is reachable but the schema is not applied. Go to section 3.2.

**`duplicate key value violates unique constraint "videos_pkey"`**
Should not happen — the app upserts on conflict. If it does, the database schema
does not match the entities.

**Foreign key violation on `channel_id`**
The source record had no channel id, so the code substituted the literal
`unknown_channel`, but the channel stub was skipped, so no parent row exists to
point at. A known bug — see [todo.md](todo.md).

**Harvests are very slow**
Expected. Every video is a separate sequential yt-dlp subprocess, and
`--socket-timeout 30` bounds each network wait. A channel with hundreds of
videos will take hours. There is no concurrency yet.

**yt-dlp starts failing across the board**
Check `--version` first. A stale yt-dlp is the most common cause of sudden total
failure.
