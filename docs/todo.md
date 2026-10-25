# Gap analysis and roadmap

Findings from an end-to-end exercise of the prototype on 2026-09-27, against
`tango-rs` at commit `46fd27f` with `yt-dlp` 2026.06.09 and PostgreSQL 18.

The stated goal is: **harvest a single channel's all public data with FTS,
end to end.** This document is the honest distance from that goal.

## Status summary

| Capability | State |
| --- | --- |
| Compiles | Yes, zero warnings in `src/` |
| `video` harvest end to end | **Works**, with retries |
| `channel` uploads/shorts/live tab | **Works** (bounded by `--limit`) |
| Multiple tabs in one run | **Works** — repeated `--tab` or `--all-tabs`, limits per tab |
| `channel --collect-playlists` | **Works** |
| `playlist` command | **Works** |
| Channel public metadata | **Partial** — handle, title, description, thumbnails, subscribers. Counts need v3. |
| Uploads playlist membership | **Works** (videos tab) |
| Which tab a video came from | **Works** — `videos.source_tab` |
| Resumable harvests | **Works** — `--skip-existing` |
| Completeness tracking | **Works** — `channels.last_full_sync_at` |
| FTS columns in PostgreSQL | **Work** — verified with `ts_rank` |
| FTS queryable from the app | **Works** — `tango-rs search`, two-tier, videos and playlists |
| Data API v3 channel harvest | **Works** — ~60 videos in 3s, fills every channel statistic |
| Automatic yt-dlp fallback on quota exhaustion | **No** — reported, not acted on. Resume makes it survivable instead |
| Resumable v3 harvests | **Works** — per-page commits + stored page token |
| Schema bootstrap from repo | **Works** — versioned migrations, `tango-rs migrate` |
| Migrations | **Versioned and reversible**, applied explicitly |
| Automated tests | 31, over the v3 parsing layer |

The project now harvests a channel through either backend, records which tab
each video came from, links uploads membership, knows when a channel is
complete, and can resume an interrupted run. What remains is searching what was
collected, and acting on quota exhaustion rather than just reporting it.

## Duration format

`videos.duration_seconds integer` is the canonical form. It replaced a text
column that held two formats at once - ISO 8601 from the Data API
(`PT4M13S`) and a display string from yt-dlp (`4:13`) - which made the values
incomparable. Both reduce to seconds without loss, and seconds is what a query
actually wants: "under five minutes", "longest first".

An `iso_duration` column was considered and rejected as redundant. The only
ISO components that would not fit in a second count are calendar ones
(`P1Y`, `P1D`), and video durations never use them, so nothing is lost.

`tango-harvest/src/duration.rs` owns the parsing and rejects anything unrepresentable rather
than guessing. Fractions are truncated, not rounded.

- `docs/initial_schema.sql` and the hand-applied scripts in `docs/migrations/`
  have been replaced by versioned migrations in `tango-core/src/migration/`, applied with
  `tango-rs migrate`.

One residual difference is inherent to the sources: for the same video, yt-dlp's
display string truncates where the Data API rounds, so a video can differ by
about a second depending on which backend wrote it last.

## Verified working

Recorded so this is not re-litigated, and so regressions are noticed.

- `cargo build` succeeds.
- `video` harvest works end to end: yt-dlp → JSON snapshot → PostgreSQL upsert
  → background queue drained. Confirmed against a live video.
- `channel` with `--limit N` on the `videos` tab works end to end.
- The generated `fts` columns are correct and searchable. `ts_rank` with
  `websearch_to_tsquery` returns sensible results over title and description.
- The schema applies cleanly and is now versioned. It began as
  `docs/initial_schema.sql`, which carried a "not meant to be run" warning; that
  warning was wrong and has been superseded by `tango-rs migrate`.

## Blockers

### 1. `--ies` is `--use-extractors`, not `--ignore-errors` — P0

`tango-harvest/src/services/youtube/ytdlp.rs`, `extract_playlist_metadata`, passes
`--ies youtube`. In yt-dlp, `--ies` is the documented alias for
`--use-extractors`, so this restricts extraction to the `youtube` extractor.
Playlist URLs are served by `youtube:tab`, which is excluded, so **every**
playlist fetch fails:

```text
ERROR: No suitable extractor found for URL https://www.youtube.com/playlist?list=...
Error: invalid type: null, expected struct PlaylistDetail at line 1 column 4
```

Reproduced on `@veritasium` with a well-formed 34-character playlist id, so it
is not a data problem.

The other three call sites already pass `--ies "youtube:tab,youtube"`, which is
why video and channel-tab harvesting work. The fix is to align the fourth.

This is the single highest-value change in the project: one line, and it
unblocks the entire playlist half of the goal.

### 2. No way to query FTS from the application — P0 for the goal

The goal is "with FTS", but there is no `search` subcommand, and no code in
`src/` references `fts` at all. The capability exists in PostgreSQL and is
unreachable except by hand-writing a `psql` query.

A `search <query>` subcommand needs: a `--limit`, a scope filter
(`--channel`, `--playlist`), and ranked output. The queries to run are already
collected in [commands.md](commands.md#search).

### 3. "All" is not expressible — P0 for the goal

**Partly resolved.** `--tab` is now repeatable and `--all-tabs` covers
`videos`, `shorts`, `live`, and `playlists` in one run, with every limit applied
per tab. One command now harvests the whole channel surface.

What remains: there is no `--all` within a tab, so covering a channel's full
back catalogue still means picking a large `--limit` by hand. And nothing
records whether a run was truncated, so a harvest that stopped at 5 items looks
identical to a channel with 5 videos. `posts`, `community`, and `about` remain
unimplemented.

The `--limit`/`--playlist-end` design also conflates "stop after N" with
"fetch N", and a truncated run is not reported as truncated.

### 4. Channel rows are stubs, so channel public data is never collected — P0 for the goal

`DbService::ensure_channel_stub` writes only `id`, `title`, `thumbnail_url`, and
timestamps. Verified in the database: every column below is `NULL` for all
channel rows.

```text
handle, uploads_playlist_id, thumbnails, subscriber_count, video_count,
view_count, hidden_subscriber_count, stats_refreshed_at, last_full_sync_at,
latest_published_at
```

So "harvest a channel's public data" is not happening at the channel level. The
schema already has every column; the application simply never populates them.
Fetching the channel's `/about` tab once per run and upserting it would close
most of this, and would also give `uploads_playlist_id` and `handle`, which
unblocks gap 5.

### 5. Uploads playlist membership is never recorded

A channel-tab run upserts videos and sets `videos.channel_id`, but it never:

- creates the channel's `UC…` uploads playlist as a `playlists` row, or
- writes `playlist_videos` rows for it.

`SELECT count(*) FROM playlist_videos;` returns `0` after a channel-only run.
The per-video `playlist_id` **is** captured in the in-memory `VideoRecord` and
lands in the JSON snapshot, but the `From<VideoRecord> for ActiveModel`
conversion in `tango-harvest/src/conversions.rs` discards it — so the information is
available and thrown away.

Consequence: "which playlists does this video belong to" is unanswerable for
uploads, which is the most common question a channel harvest should support.

## Correctness and data integrity

### 6. `unknown_channel` violates the foreign key

`tango-harvest/src/conversions.rs` and `tango-harvest/src/services/db.rs` fall back to the literal
`"unknown_channel"` when a record has no channel id, but
`ensure_channel_stub` is a no-op when `channel_id` is `None` — so no parent row
is created and the insert fails on `videos_channel_id_fkey`.

The FK rejection is the correct outcome, but the failure surfaces only as a
`[db-queue][error]` line the caller never sees (gap 8). Either create a real
placeholder channel row or make `channel_id` nullable.

### 7. Errors are swallowed; the process nearly always exits 0

- Extraction errors in loops are `eprintln!`'d and skipped (`app.rs`).
- Queued DB write failures are logged by the worker and never returned.
- No per-run summary of harvested / skipped / failed counts.

This makes the tool unsafe to automate, and it hides gaps 1 and 6 behind a
success exit code. A run that collected nothing and a run that collected 500
videos are indistinguishable from the shell.

### 8. yt-dlp failures surface as confusing deserialization errors

When yt-dlp fails it writes the real reason to stderr and emits `null` on
stdout. The backend reads the first non-empty stdout line and hands it to serde,
so the user sees `invalid type: null, expected struct PlaylistDetail` instead of
the cause. The child's exit status is never checked, and stderr is inherited
rather than captured, so the message ordering is not controllable.

### 9. ~~Truncated playlist ids from the tab listing~~ — withdrawn

**This was a misdiagnosis and is not a real gap.** It was originally reported
as a separate upstream bug: some channels return 13-character playlist ids from
the flat playlists tab, and YouTube supposedly rejected them.

That was wrong. The ids are valid and resolve fine. The failure was gap 1 the
whole time - the check was run with the broken `--ies youtube` arguments, so
the extractor restriction produced "No suitable extractor found" and the id was
blamed for it. With the corrected `--ies "youtube:tab,youtube"`, the same
`@KylesStreamDump` ids (`PLXfqJgR76_aM`) extract without difficulty.

Kept here only so the correction is not silently lost. No code change is needed
and no validation logic is warranted.

---
The backend should prefer the entry's `url`/`webpage_url` over `id`, validate
the id shape, and skip with a warning rather than aborting the run.

### 10. Fabricated and lossy field mapping

| Field | Problem |
| --- | --- |
| `playlists.published_at` | Set to `now()`; the real date is never stored |
| `playlists.privacy_status` | Always the literal `"public"` |
| `playlists.item_count` | Count of returned entries, capped by `--playlist-end`, so it is not the true length |
| `videos.published_at` | Uses `timestamp`; the `upload_date` field is parsed and then ignored |
| `videos.default_language` | Always `NULL` despite being extracted upstream |
| `videos.live_broadcast_content` | Derived from `is_live` only, so `was_live` is ignored |
| `thumbnail_url` (all tables) | First thumbnail in the array, not the largest |
| `videos.duration` | Stores the display string, not a machine-readable value |
| `videos.transcript_status` | Hardcoded `'pending'` forever |

Distinguishing *unknown* from *absent* from *fabricated* needs a decision
before any of these become load-bearing.

### 11. Nested playlist harvest overwrites a hardcoded file

`app.rs` writes every playlist's video records to `playlists_tmp.json` in the
current directory. It is overwritten per playlist, is invisible to the user, and
collides if two harvests run in the same directory.

## Throughput and architecture

### 12. Extraction is strictly sequential and slow

Each video is a separate yt-dlp subprocess, awaited one at a time, with
`--socket-timeout 30`. Measured 11-14 seconds per video. A 500-video channel is
a multi-hour serial run, which makes gap 3 painful to work around today.

Bounded concurrency is the obvious fix, but it needs to arrive together with
retry/backoff, rate limiting, and visible backpressure — otherwise it just
converts slowness into rate-limit bans. The architecture doc already frames this
as an open decision; it should be made explicitly.

### 13. Fragile extractor arguments

```
--extractor-args "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js"
```

Pinning `player_client=android_vr` and skipping configs and JS is a workaround
for YouTube's bot checks. It is also the most likely thing to break on a
YouTube-side change, and when it does, it fails across every URL with an opaque
extractor error. A failing extractor should produce a clear diagnostic naming
the yt-dlp version, since that is the usual root cause.

### 14. No `--ignore-config` escape hatch

Every invocation passes `--ignore-config`, so a user's `yt-dlp.conf` is never
read — no proxy, no cookies, no rate limit, no custom arguments. Predictable for
public data, but it means private, age-gated, or geo-restricted content is
unreachable without a code change, and there is no configuration surface to
request it.

## Test and schema hygiene

### 15. No tests at all

Zero `#[test]` functions. `cargo test` only verifies that the targets compile.
The untested areas are exactly where the bugs are:

- yt-dlp argument construction — would have caught gap 1 immediately
- URL/tab normalization in `normalize_channel_url`
- yt-dlp JSON parsing, via recorded fixtures
- `inspect_subtitles` filtering
- PostgreSQL upserts and the FK fallback in gap 6
- CLI parsing and defaults

A recorded-fixture test of the yt-dlp command lines is the highest-value test
in the project, and it is cheap.

### 16. ~~No migrations or schema versioning~~ — resolved

Replaced by versioned migrations in `tango-core/src/migration/`, applied with
`tango-rs migrate` and recorded in `seaql_migrations`. `--status` reports what
a database has and what it is missing; `--down` reverts. A database built by
hand from the old SQL file is adopted rather than rejected.

What is still missing is a `doctor` command: one call that validates the
yt-dlp executable, the API key, the database connection, and the schema
version together, so "is this install healthy" is a single question rather
than four.

### 17. Build warnings and dead code

- `cls = "0.1.0"` in `Cargo.toml` is not a usable dependency and is ignored by
  cargo. Remove it.
- `src/models/cli.rs` defines a `Mode` enum that is never used — it predates the
  `argh`-based `src/cli.rs`.
- `Event::SaveToDatabase` in `tango-harvest/src/models/events.rs` is never constructed.
- Unused `PlaylistDetail` import, unused loop index, unused `video_start`
  timer, unused `AppConfig` accessors.

## Suggested order

Ordered by ratio of goal-progress to effort, not by severity alone. Items 1-4
are done; what follows is what remains.

1. ~~Fix `--ies` in `extract_playlist_metadata`.~~ **Done.**
### 4. ~~Populate real channel rows.~~ **Done for v3.** The Data API fills
   `uploads_playlist_id`, `video_count`, `view_count`, and
   `hidden_subscriber_count`, which yt-dlp cannot supply at all. The yt-dlp
   path still writes stubs plus what `/about` offers.
5. ~~Add a multi-tab mode with per-tab limits.~~ **Done.** `--all-tabs` and
   repeated `--tab`. A run that stops early says so.
6. ~~Make harvests survivable.~~ **Done.** Transient failures are retried up to
   three times, permanent ones fail immediately, and `--skip-existing` resumes an
   interrupted run.
7. ~~Track completeness.~~ **Done.** `channels.last_full_sync_at` advances only
   when every tab listing came back short of `--limit`. Under v3, paging is
   exhaustive, so completeness is known rather than inferred.
8. ~~Record uploads playlist membership.~~ **Done** for the videos tab. yt-dlp
   reports the same playlist id for the shorts and live tabs with indices
   restarting at 1, so membership is not fabricated for those. The v3 backend
   reports real positions and `playlist_item_id` for the uploads playlist.
1. ~~Add a `search` subcommand.~~ **Next.** Closes gap 2. Queries are
   already written up in [commands.md](commands.md#search). Keep it on
   Postgres FTS: `search.list` costs 100 units per call, a hundredth of the
   daily budget for one query.
2. ~~Make harvests survivable.~~ **Done.** Each v3 page commits on its own and
   the resume point is stored, so a quota-limited run continues instead of
   restarting. Transient yt-dlp failures are retried; permanent ones fail
   immediately; `--skip-existing` resumes a yt-dlp harvest.
3. ~~Track completeness.~~ **Done.** `channels.last_full_sync_at` advances only
   when every tab listing came back short of `--limit`. Under v3, paging is
   exhaustive, so completeness is known rather than inferred.
4. ~~Record uploads playlist membership.~~ **Done** for the videos tab. yt-dlp
   reports the same playlist id for the shorts and live tabs with indices
   restarting at 1, so membership is not fabricated for those. The v3 backend
   reports real positions and `playlist_item_id`.
5. ~~Populate real channel rows.~~ **Done for v3.** The Data API fills
   `uploads_playlist_id`, `video_count`, `view_count`, and
   `hidden_subscriber_count`, which yt-dlp cannot supply at all.
6. ~~Multi-tab mode with per-tab limits.~~ **Done.** `--all-tabs` and repeated
   `--tab`. A run that stops early says so.
7. **Make failures observable on the yt-dlp path.** The v3 path now exits
   non-zero on an API error; the yt-dlp path still exits `0` on a partial
   failure. Closes gaps 7 and 8.
8. **Add yt-dlp argument-construction fixtures.** The v3 parsing layer has 43
   tests; the yt-dlp path has none, and a missing test is why `--ies` went
   unnoticed for so long.

## Explicitly not planned yet

- YouTube Data API v3 backend. The `--backend v3` seam exists and the design
  discussion is in [architecture.md](architecture.md#youtube-data-api-v3-as-an-alternative-backend).
  It is quota-limited, needs an API key, and will not cover every field yt-dlp
  finds, so it complements yt-dlp rather than replacing it.
- Transcript ingestion. The tables exist and `transcript_status` is wired, but
  nothing writes transcripts. Subtitle *availability* is recorded; subtitle
  *content* is not fetched, so transcript text is not searchable.
