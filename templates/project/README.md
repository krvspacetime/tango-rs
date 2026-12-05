# project-template

A starting point for a project that uses tango-rs without forking it. Copy this
directory, rename the package, and you have a project that depends on the tango
crates, adds its own tables and endpoints, and stays upgradable when the tool
moves.

It is a *template*, not a generator: the file you are reading describes a real,
compiled program. `cargo check --workspace` in the tango-rs repository builds it,
so it cannot drift without failing the build.

## What it shows

| File | What it is |
| --- | --- |
| `src/main.rs` | Wrap the stock `AppState`, implement one `FromRef`, merge your routes into `tango_api::router()`, serve, and run the project's own migrations |
| `migrations/0001_project_notes.sql` | A side table that references `videos` without changing it |
| `.env.example` | The project's database, one per project |
| `Cargo.toml` | Path dependencies on `tango-api` and `tango-core`, ready to become a git tag |

The rules behind it are in the tango-rs README, under "Using tango-rs in
another project". The short version:

- **Your tables are yours.** tango-rs owns `channels`, `videos`, `playlists`,
  `playlist_videos`, `video_transcripts`, `video_transcript_documents` and
  `seaql_migrations`. Everything else is yours. Reference the tango tables by
  foreign key; never `ALTER` them.
- **Two ledgers.** `tango-rs migrate` writes `seaql_migrations`. Your migrations
  run after it and are recorded in `project_migrations`, which tango never reads.
  This template's `migrate` refuses to run until the tango schema is current, so
  the order cannot be got wrong by accident. A second change is a new file plus
  an entry in `MIGRATIONS`, not an edit to a file that has already run.
- **One database per project.** Set `DB_URL` to your own database. Profiles
  (`--profile`, `TANGO_PROFILE`) select `DB_URL_<NAME>` for dev/staging.
- **Merge, do not fork.** Depend on `tango-api` as a library. Do not copy
  handlers out of it, and do not add your endpoints to it.

## Getting started

1. Copy this directory to your project and rename the package in `Cargo.toml`.
2. Copy `.env.example` to `.env` and set `DB_URL` to your database.
3. Install the tool and run the schema, in order:

   ```powershell
   cargo install --path <tango-rs>          # the tango-rs binary, once
   tango-rs migrate                         # the tango-owned tables
   cargo run -- migrate                     # your own table
   cargo run                                # serve: stock routes + /notes
   ```

4. Point the path dependencies at a released tag when the project no longer
   lives next to the checkout:

   ```toml
   tango-api  = { git = "https://github.com/krvspacetime/tango-rs", tag = "v0.2.4" }
   tango-core = { git = "https://github.com/krvspacetime/tango-rs", tag = "v0.2.4" }
   ```

## Endpoints added here

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/notes/health` | Pool reachability, no schema needed |
| `GET` | `/notes/{video_id}` | The project's note for a video, or `404` |
| `PUT` | `/notes/{video_id}` | Create or replace a note; `404` if the video is unknown |

The stock routes (`/videos`, `/channels`, `/playlists`, `/search`, the transcript
endpoints) are served alongside these, unchanged. See `docs/api.md` in the
tango-rs repository.

## When to depend on `tango-core` directly

This template does, for two things a project commonly needs:

- `tango_core::entities::video` - typed access to a tango table from a project
  handler.
- `tango_core::migration::pending` - check that the schema is current before
  applying your own.

If you only serve the stock read view, `tango-api` already brings `tango-core`
in and you can drop the direct dependency.
