# tango-api

A read-only HTTP view of the database `tango-rs` writes.

No hosted Postgres, no second set of credentials: whatever the CLI harvested
with, this serves. Point both at the same `.env`.

```powershell
cargo run
```

No `.env` needed here. Both tools walk up from the working directory for the
project's `.env`, so running the API from `tango-api/` finds the one the CLI
uses and both talk to the same database. Every setting can equally come from the
real environment, and `TANGO_PROFILE` selects a different one — see
[profiles](#profiles).

## Endpoints

| | |
| --- | --- |
| `GET /videos` | `page`, `page_size`, `sort_by`, `desc`, `channel_id`, `has_transcript` |
| `GET /videos/{id}` | |
| `GET /channels` | `page`, `page_size`, `sort_by`, `desc` |
| `GET /channels/{id}` | accepts a `UC...` id or an `@handle` |
| `GET /channels/{id}/stats` | harvest progress: video count, transcripts stored, still pending |
| `GET /playlists` | `page`, `page_size`, `sort_by`, `desc`, `channel_id` |
| `GET /playlists/{id}` | |
| `GET /playlists/{id}/videos` | in playlist order, not sortable |
| `GET /search` | `q`, `page`, `page_size`, `exact_only`, `channel_id`, `no_fuzzy`, `no_transcripts` |
| `GET /transcripts/search` | `query` or `q`, `page`, `page_size`, `video_id`, `lang`, `source`, `sort_by`, `require_all` |
| `GET /videos/{id}/transcript` | the whole deduplicated body |

```powershell
curl "http://127.0.0.1:3000/search?q=escalation&no_fuzzy=true"
curl "http://127.0.0.1:3000/transcripts/search?query=fog%20machine"
curl "http://127.0.0.1:3000/channels/@veritasium/stats"
```

## Things worth knowing before you build on it

**Search reports a real `total`.** It comes from `search_content_count()`,
which counts the same `search_all_hits()` the page is drawn from — so the two
are the same query by construction and cannot drift apart, which is the reason
the matching rules were split out of the paging function rather than counted a
second time.

**`captions_available` is a real boolean for everything harvested after
migration 0013.** Migration 0013 backfilled it from evidence already in the
database — a stored transcript, or a recorded language list. A video nothing has
ever looked at is still `null`, and it must stay that way: `null` means unknown
and `false` means definitely none, and a planner that reads `null` as `false`
skips videos that have captions. Filling the remainder in is a re-harvest, not a
migration.

**`transcript_status` is free text.** It is written as `pending`, `fetched`,
`no_transcript` or `failed`, with no CHECK constraint, so treat an unrecognised
value as unknown.

**Transcript search takes `?query=` or `?q=`**, and answers `400` when given
neither. It is any-term by default: a cue is a sentence, so requiring every term
in one of them finds almost nothing — over the dev corpus a two-word query
matched 0 cues on AND and 338 on OR. Pass `require_all=true` for the strict
reading.

**`subtitle_availability` is not exposed.** It holds signed `timedtext` URLs,
and publishing those hands a working credential to anyone who can read the API.
`captions_available` is the fact worth having.

**`fully_harvested: false` means the video list may be partial** — the last run
stopped before the end of the channel. `last_full_sync_at` is the raw column.

## Profiles

`TANGO_PROFILE=staging cargo run` reads `DB_URL_STAGING`, the same convention
the CLI's `--profile` uses. Set it in the API's environment, or pass it
inline as above.

## Layout

```
src/
  main.rs         routing, timeouts, graceful shutdown
  config.rs       DB_URL or the DB_* settings, same as the CLI
  db.rs           one shared pool, bounded connect timeouts
  errors.rs       400 / 404 / 500, with database detail logged not returned
  models/         response shapes and the columns behind them
  services/       the queries
  routes/         HTTP surface only
```

Every model reads its own row with a `from_row` and a matching `COLUMNS` const.
That is deliberately not a derive: adding a column to the SELECT without adding
it to the struct is a runtime error rather than a compile error, which is the
failure mode this project keeps meeting. Every value is bound — the only string
interpolated into SQL is a sort column, and that comes from a closed enum.

The reference implementation in `../api` is Supabase-backed and served a
different schema; the layout here follows it, the queries do not.
