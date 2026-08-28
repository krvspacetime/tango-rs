# Architecture and roadmap

## Current design

Tango is organized as a small ingestion pipeline with an explicit boundary around the YouTube metadata source:

```text
CLI (argh)
   -> Event
   -> App dispatcher
   -> YoutubeBackend implementation
   -> yt-dlp subprocess / JSON
   -> Rust metadata models -> JSON snapshot
                            -> bounded DB-action queue -> DbService -> PostgreSQL
```

`src/cli.rs` owns the command-line shape. It maps `video`, `playlist`, and `channel` subcommands into `Event` values, keeping argument parsing away from the application workflow.

`src/app.rs` coordinates harvesting. It calls the selected backend, derives subtitle availability, serializes harvested video records, and queues persistence work. The queue has capacity 200 and is consumed by one Tokio task. On shutdown, the sender is dropped and the task is awaited, so queued writes are drained before the process exits.

`src/services/youtube/backend.rs` defines the source boundary. The `YoutubeBackend` trait currently offers operations for detailed video extraction, channel-entry listing, playlist metadata extraction, and channel-playlist discovery. `YtdlpBackend` implements it by starting `yt-dlp`, consuming stdout as JSON lines (or one JSON document for a playlist), and deserializing the result into models in `src/models/youtube.rs`.

`src/services/db.rs` is the persistence adapter. SeaORM entities in `src/entities/` map to `channels`, `videos`, `playlists`, and `playlist_videos`. The service creates channel stubs to satisfy foreign keys and uses PostgreSQL conflict clauses to upsert videos and playlists; playlist membership is keyed by `(playlist_id, video_id)`.

The schema models a channel owning videos and playlists, with a join table for ordered playlist membership. It also reserves transcript tables and generated full-text-search vectors, although the application does not yet write transcripts or query search.

## What is solid so far

- A clean source abstraction exists before a second backend is introduced.
- The CLI supports bounded harvesting: channels, playlists, and nested playlist videos all have limits.
- yt-dlp is invoked for metadata only (`--skip-download`) and its user configuration is ignored, making normal runs more reproducible.
- Metadata is separated into source-shaped parsing types and normalized SeaORM entities.
- Database writes are decoupled from extraction through a bounded queue, and upserts make repeat harvests largely idempotent for the fields currently updated.
- Subtitle availability is reduced to a useful, serializable summary of manual languages and native automatic-caption languages.

## Present limitations and risks

- **No migrations:** `docs/initial_schema.sql` is a reference document, not an executable migration. A new developer cannot bootstrap a guaranteed-compatible database from the repository alone.
- **No automated test coverage:** subprocess parsing, URL normalization, database upserts, and CLI behavior are untested.
- **The app always requires PostgreSQL:** there is no JSON-only mode or connection health command, even for a simple metadata fetch.
- **Error reporting is incomplete:** extraction errors are usually printed and then treated as successful command completion; queued database write errors are logged by the worker but are not propagated to the caller.
- **The writer is serial, not concurrent:** it protects the database from unbounded writes, but slower playlist/channel harvests can block on a full queue. Individual detailed-video fetches are also sequential.
- **Output semantics need tightening:** playlist-only collection has no JSON snapshot; nested playlist collection overwrites `playlists_tmp.json`; and channel output includes only channel-tab videos, not nested playlist records.
- **Data fidelity is partial:** channel rows are stubs, playlist timestamps/privacy are synthesized, the first thumbnail is treated as the primary thumbnail, and several available yt-dlp fields are not persisted. `unknown_channel` can conflict with foreign-key expectations because no matching stub is created when a source omits a channel ID.
- **Runtime configuration is intentionally narrow:** tango-rs does not search `PATH` for yt-dlp and passes `--ignore-config`, which is predictable but means private/authenticated content needs an explicit future configuration design.

## Recommended next work

1. Add versioned SeaORM migrations and a documented `migrate` command or startup migration policy. The migrations should create the generated FTS columns, indexes, foreign keys, and transcript tables exactly as expected by the entities.
2. Add a `doctor`/`health` CLI command that validates the yt-dlp executable, PostgreSQL connection, schema version, and required tables without harvesting content.
3. Make failures observable and script-safe: return non-zero exit status for requested extraction failures and for any database action that failed; report a per-run summary.
4. Define output contracts. Give every operation a unique output path, decide whether playlist/channel parent metadata belongs in JSON, and avoid hidden temporary files.
5. Add tests around CLI parsing, channel URL normalization, subtitle inspection, yt-dlp JSON fixtures, and Postgres integration/upsert behavior. Run the latter against a disposable PostgreSQL instance in CI.
6. Decide on throughput policy: preserve sequential collection for low rate pressure, or add bounded concurrent extraction with retries, cancellation, rate limiting, and clear queue backpressure metrics.
7. Finish data modeling: distinguish unknown values from fabricated values, perform real channel refreshes, define transcript ingestion/status transitions, and add indexes/search queries that make the FTS columns useful.

## YouTube Data API v3 as an alternative backend

The existing `YoutubeBackend` trait is the right seam for a `YoutubeV3Backend`, but adding it is not a simple drop-in replacement for every yt-dlp capability.

### What V3 improves

- An official, stable JSON API with documented fields and predictable authentication.
- First-class access to video, channel, playlist, and playlist-item resources.
- Clear quota accounting and HTTP-level errors instead of depending on a browser-oriented extractor.
- Easier testability through an HTTP client abstraction and recorded API responses.

### What it does not replace

- The API is quota-limited and requires an API key (or OAuth for protected/user-authorized resources).
- It cannot provide every field yt-dlp discovers from YouTube pages, and caption track discovery/download has separate authorization constraints.
- Channel URLs and handles may require a resolution step before calling resource endpoints.
- API pagination must be implemented explicitly; it should not be hidden behind a “limit” without recording whether collection was truncated.

### Proposed implementation shape

Keep `YoutubeBackend` as the application-facing port, then implement `YoutubeV3Backend` with a small `reqwest` client and typed API response models. Add configuration such as `YOUTUBE_API_KEY` (and later OAuth credentials if needed), request only the required `part` fields, and map V3 responses into the existing domain types where that mapping is honest.

Before coding, make these decisions explicit:

| Decision | Recommended direction |
| --- | --- |
| Backend selection | Keep `--backend ytdlp|v3`; fail at configuration validation when credentials for the selected backend are missing. |
| Canonical model | Define source-neutral domain records, rather than making yt-dlp-shaped structs the shared contract. Preserve source-specific raw payloads only when useful for debugging. |
| Capabilities | Model optional capabilities (caption discovery, channel tab semantics, private resources) instead of making one backend emulate unsupported behavior. |
| Quotas and retries | Introduce a policy object for pagination, quota budget, retry/backoff, and rate limits. Surface truncation and quota exhaustion in the run summary. |
| Storage provenance | Store source backend, harvested-at timestamp, and possibly raw-source version so data differences can be understood and refreshed safely. |

A pragmatic sequence is to first introduce source-neutral records and fixture tests around the current yt-dlp backend, then implement V3 video and playlist retrieval, followed by channel pagination and explicit capability reporting. Keep yt-dlp as a supported fallback: it remains valuable for public metadata when API quota, credentials, or field coverage are limiting.
