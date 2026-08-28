# tango-rs

`tango-rs` is an early-stage Rust command-line tool for harvesting public YouTube metadata. It uses [yt-dlp](https://github.com/yt-dlp/yt-dlp) to inspect a video, playlist, or channel; produces a JSON snapshot; and persists normalized records to PostgreSQL.

It is intended as a metadata-ingestion foundation, not a video downloader. The current collector records video details (including available caption languages), playlists, channels, and playlist/video membership. It does not download media or caption files.

> **Project status:** experimental. The yt-dlp path is the only working backend; `--backend v3` is accepted by the CLI but intentionally stops with a “not implemented” error. Database migrations and automated tests have not yet been added.

For the technical design, current limitations, and roadmap, see [docs/architecture.md](docs/architecture.md).

## Requirements

- Rust toolchain with Cargo (the crate uses Rust edition 2024)
- PostgreSQL running locally or reachable over the network
- [yt-dlp](https://github.com/yt-dlp/yt-dlp) for your platform

The application reads configuration from environment variables and also loads a `.env` file from the working directory when present. Do not commit that file.

## Quick start

### 1. Install and configure PostgreSQL

Install PostgreSQL using your operating system’s package manager or the official installer. Create a role and database, then grant that role access. Replace the example names and password before using these commands.

```powershell
# From a PowerShell session where PostgreSQL's bin directory is on PATH.
psql -U postgres -d postgres
```

```sql
CREATE ROLE tango WITH LOGIN PASSWORD 'replace-this-password';
CREATE DATABASE tango OWNER tango;
\q
```

Create a `.env` file in the repository root with either a complete connection URL:

```dotenv
DB_URL=postgresql://tango:replace-this-password@localhost:5432/tango
YTDLP_PATH=yt-dlp.exe
```

or the individual database settings:

```dotenv
DB_USERNAME=tango
DB_PASSWORD=replace-this-password
DB_NAME=tango
DB_HOST=localhost
DB_PORT=5432
YTDLP_PATH=yt-dlp.exe
```

`DB_URL` takes precedence when it is set. `DB_HOST` defaults to `localhost`; `DB_PORT` is optional. `YTDLP_PATH` may be an absolute path or a path relative to the directory from which `tango-rs` runs. If it is not supplied, the program looks for `yt-dlp.exe` in that directory.

### 2. Prepare the database schema

The expected tables and relationships are documented in [docs/initial_schema.sql](docs/initial_schema.sql). That file is explicitly marked as **context only** and the project does not yet contain a migration runner or an officially supported bootstrap script. Before running a harvest, create a PostgreSQL schema equivalent to that document (including the foreign keys and generated `fts` columns), and review it before applying it to a database.

This is an intentional early-stage limitation, not an automatic setup step. Adding versioned, executable SeaORM migrations is the highest-priority database follow-up; see the architecture document.

### 3. Install yt-dlp

On Windows, the simplest arrangement is to place the official `yt-dlp.exe` in the repository root, which is already the default path used by this project:

```powershell
Invoke-WebRequest https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe -OutFile .\yt-dlp.exe
.\yt-dlp.exe --version
```

Alternatively, install yt-dlp globally (for example with `winget install yt-dlp.yt-dlp`) and point `YTDLP_PATH` at the installed executable. A global installation alone is not enough unless that environment variable identifies the executable, because tango-rs does not search `PATH`.

yt-dlp changes frequently as YouTube changes. Check and update the copy used by the project regularly:

```powershell
.\yt-dlp.exe --version
.\yt-dlp.exe --update
```

If self-update is unavailable for your installation method, update with that method instead (for example, rerun `winget upgrade yt-dlp.yt-dlp` or replace the downloaded executable with the latest official release). Re-run `--version` afterwards. yt-dlp may also need cookies, a supported JavaScript runtime, or other extractor-specific configuration for some YouTube content; tango-rs invokes it with `--ignore-config`, so put any required behavior in the executable/environment strategy rather than relying on a personal yt-dlp config file.

### 4. Build and run

```powershell
cargo build
cargo run -- --help
```

Configuration is loaded before command dispatch, so a valid `.env` is required even when asking for CLI help. Every successful harvest attempts both JSON output and database persistence.

## CLI guide

All commands follow this shape:

```text
cargo run -- [--backend ytdlp] <video|playlist|channel> <url> [options]
```

`--backend ytdlp` is the default. It can be written as `yt-dlp`; use it explicitly when a script benefits from being clear. Do not use `--backend v3` yet: it is reserved for the future YouTube Data API v3 implementation.

### Harvest one video

```powershell
cargo run -- video "https://www.youtube.com/watch?v=VIDEO_ID" --output video.json
```

This obtains detailed metadata for one video, identifies manual and native automatic caption languages when yt-dlp exposes them, writes the record to `video.json`, and upserts it into PostgreSQL.

### Harvest a playlist

```powershell
# Store playlist metadata only.
cargo run -- playlist "https://www.youtube.com/playlist?list=PLAYLIST_ID"

# Also resolve up to 20 member videos and save their detailed records.
cargo run -- playlist "https://www.youtube.com/playlist?list=PLAYLIST_ID" `
  --collect-videos --video-limit 20 --output playlist-videos.json
```

Playlist metadata is saved to the database in either case. The JSON output is written only when `--collect-videos` produces at least one video record; it contains those video records, not the parent playlist object. Member-video processing is sequential.

### Harvest a channel

```powershell
# Fetch details for up to 10 standard uploads.
cargo run -- channel "https://www.youtube.com/@example" --limit 10 --output channel-videos.json

# Use another channel tab.
cargo run -- channel "https://www.youtube.com/@example" --tab shorts --limit 10

# Also discover playlists and, optionally, collect member videos from each one.
cargo run -- channel "https://www.youtube.com/@example" `
  --limit 10 `
  --collect-playlists --playlist-limit 3 `
  --collect-videos --video-limit 10 `
  --output channel-videos.json
```

`--tab` accepts the values passed through to YouTube/yt-dlp, with `videos`, `shorts`, and `live` being the intended values. A bare channel URL is normalized to the selected tab. When playlist collection is enabled, playlist video snapshots currently reuse `playlists_tmp.json`; consider that a temporary implementation detail and avoid running two harvests in the same directory at once.

## Checking and accessing local PostgreSQL

First, check that the server is reachable. The commands below use the same host, port, database, and role as the example `.env` file.

```powershell
# Fast connectivity check; prompts for the password when necessary.
psql "postgresql://tango@localhost:5432/tango" -c "SELECT current_database(), current_user, now();"

# On Windows, list likely PostgreSQL services. Start the actual service name if it is stopped.
Get-Service *postgres* | Format-Table Status, Name, DisplayName
```

Open an interactive SQL session:

```powershell
psql "postgresql://tango@localhost:5432/tango"
```

Useful `psql` commands and queries:

```sql
\conninfo                 -- current connection
\dt                       -- tables in the current schema
\d videos                 -- describe the videos table

SELECT id, title, published_at, view_count
FROM videos
ORDER BY updated_at DESC
LIMIT 10;

SELECT p.title AS playlist, pv.position, v.title AS video
FROM playlist_videos AS pv
JOIN playlists AS p ON p.id = pv.playlist_id
JOIN videos AS v ON v.id = pv.video_id
ORDER BY p.title, pv.position
LIMIT 25;
```

If the connectivity command fails, check that PostgreSQL is running, that the port matches `DB_PORT`, and that the role/database exist. If tango-rs fails with a missing-table or foreign-key error, the database is reachable but its schema does not yet match the expected schema.

## How it works

For a command, tango-rs:

1. Loads database and yt-dlp configuration.
2. Converts CLI arguments into a harvest event.
3. Invokes yt-dlp with JSON output, no downloads, a 30-second socket timeout, and an isolated (`--ignore-config`) yt-dlp configuration.
4. Deserializes the returned YouTube metadata into Rust models and derives caption-language availability.
5. Writes the harvested video records to the requested JSON file.
6. Sends database actions through an in-process bounded queue. One background worker upserts channels, videos, playlists, and playlist/video links, then the application drains that queue before exit.

The database is the normalized long-lived store; JSON output is a per-run snapshot. A database write failure is currently reported to standard error by the worker but does not make the command fail after extraction has succeeded.

## Development

```powershell
cargo check
cargo test
```

There are no meaningful automated tests yet, so `cargo test` mainly verifies that the test targets compile. Refer to [docs/architecture.md](docs/architecture.md) before extending the collectors or persistence layer.
