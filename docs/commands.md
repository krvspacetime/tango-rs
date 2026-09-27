# Command reference

Complete reference for the `tango-rs` CLI: every flag, what it does, what it
actually does in practice, and the rough edges attached to each.

For installation and configuration see [setup.md](setup.md). For the gap list
see [todo.md](todo.md).

## Contents

- [Shape](#shape)
- [Global options](#global-options)
- [video](#video)
- [playlist](#playlist)
- [channel](#channel)
- [Full-text search](#full-text-search)
- [What each command persists](#what-each-command-persists)
- [Output files](#output-files)
- [Exit codes and error reporting](#exit-codes-and-error-reporting)
- [End-to-end recipes](#end-to-end-recipes)

## Shape

```text
tango-rs [--backend <backend>] <video|playlist|channel> <url> [options]
```

The subcommand is required and positional. The URL is the first positional
argument of the subcommand.

Throughout this document, commands are written as `cargo run -- ...`. Drop that
prefix when using a release binary:

```powershell
cargo build --release
.\target\release\tango-rs.exe video "https://www.youtube.com/watch?v=..."
```

## Global options

| Option | Values | Default | Notes |
| --- | --- | --- | --- |
| `--backend` | `ytdlp`, `yt-dlp`, `v3`, `youtube-v3` | `ytdlp` | `v3` parses fine and then exits with "YouTube v3 API backend is not implemented yet!". |
| `--help`, `help` | — | — | Requires a valid `.env` to be present. See [setup.md](setup.md#53-startup-ordering-gotcha). |

`--backend ytdlp` and `--backend yt-dlp` are equivalent, matched
case-insensitively. The YouTube Data API v3 backend is not implemented; the flag
exists to reserve the seam in `src/cli.rs`.

## video

Extracts detailed metadata for a single video and upserts it.

```text
tango-rs video <url> [--output <path>]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | A watch URL or short URL. |
| `--output` | path | none | Opt-in JSON snapshot. A bare filename lands in `./out/`. |

```powershell
cargo run -- video "https://www.youtube.com/watch?v=VIDEO_ID" --output video.json
```

This is the best-tested path in the project. It calls yt-dlp with
`--no-playlist`, deserializes the record, derives caption-language availability,
and upserts into `videos` (creating a `channels` stub first if needed).

`--output` is **optional**. Without it the run writes nothing to disk and keeps
nothing in memory — records go straight to the database as they are extracted.

```jsonc
[
  {
    "playlist_id": null,
    "playlist_title": null,
    "playlist_index": null,
    "detail": {
      "id": "VIDEO_ID",
      "title": "...",
      "channel_id": "UC...",
      "view_count": 123,
      // ...
      // note: `subtitles` and `automatic_captions` are intentionally
      // not serialized; only the derived summary below is emitted
    },
    "subtitle_availability": {
      "manual_langs": ["en"],
      "auto_langs": ["af", "am", "ar", "..."]
    }
  }
]
```

`subtitle_availability` is derived, not raw: `manual_langs` lists human-authored
tracks, and `auto_langs` lists only languages with a **native** auto-generated
VTT track, with machine translations filtered out.

## playlist

Extracts metadata for one playlist, and optionally its member videos.

```text
tango-rs playlist <url> [--collect-videos] [--video-limit <n>] [--output <path>]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | A `playlist?list=` URL. |
| `--collect-videos` | switch | off | Without it, only the playlist row is written. |
| `--video-limit` | integer | `5` | Truncates member videos. |
| `--output` | path | none | Opt-in. Contains member video records, not the playlist. |

```powershell
# Playlist metadata only. Nothing is written to disk.
cargo run -- playlist "https://www.youtube.com/playlist?list=PLAYLIST_ID"

# Playlist metadata plus up to 20 member videos, with a JSON snapshot.
cargo run -- playlist "https://www.youtube.com/playlist?list=PLAYLIST_ID" `
  --collect-videos --video-limit 20 --output playlist-videos.json
```

### Output semantics to expect

- Without `--collect-videos`, no video records exist, so `--output` writes
  nothing even if given.
- With `--collect-videos`, the file contains the **member video records**, not
  the parent playlist object. The playlist itself is only in the database.

### Data that is fabricated

`save_playlist` in `src/services/db.rs` synthesizes several fields:

- `published_at` is set to the current time. The real publish date is not stored.
- `privacy_status` is always the literal `"public"`.
- `item_count` is the number of entries returned, which is capped by
  `--playlist-end`, so it is **not** the true playlist length for long playlists.
- `thumbnail_url` is the first entry in the thumbnails array, not a
  best-quality selection.

## channel

Extracts a channel tab, and optionally its playlists and their videos.

```text
tango-rs channel <url> [--limit <n>] [--tab <tab>]
                 [--collect-playlists] [--playlist-limit <n>]
                 [--collect-videos] [--video-limit <n>]
                 [--output <path>]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | Handle, `/channel/UC…`, `/c/…`, or `/user/…`. |
| `--limit` | integer | `5` | Passed to yt-dlp as `--playlist-end` and used to truncate. Bounds the whole run. |
| `--tab` | string | `videos` | Intended values: `videos`, `shorts`, `live`. Passed through to yt-dlp. |
| `--collect-playlists` | switch | off | Lists the channel's `playlists` tab. |
| `--playlist-limit` | integer | `5` | Caps playlists discovered. |
| `--collect-videos` | switch | off | Collects videos from each discovered playlist. |
| `--video-limit` | integer | `5` | Caps videos per playlist. |
| `--output` | path | none | Opt-in. Channel-tab video records only. |

```powershell
# Basic: up to 10 entries from the uploads tab.
cargo run -- channel "https://www.youtube.com/@example" --limit 10 --output channel-videos.json

# A different tab.
cargo run -- channel "https://www.youtube.com/@example" --tab shorts --limit 10

# Playlists, and their videos.
cargo run -- channel "https://www.youtube.com/@example" `
  --limit 10 `
  --collect-playlists --playlist-limit 3 `
  --collect-videos --video-limit 10 `
  --output channel-videos.json
```

### URL normalization

A bare channel URL is rewritten to include the selected tab
(`https://www.youtube.com/@example` + `--tab shorts` becomes
`https://www.youtube.com/@example/shorts`). A URL that already ends in a known
tab is left alone. Note that `--collect-playlists` always queries the
`/playlists` tab regardless of `--tab`.

### Tab coverage

Only one tab is harvested per run. There is no `--all-tabs` mode, so covering a
channel's full public surface means running once per tab:

| Tab | URL suffix | Harvestable? |
| --- | --- | --- |
| Uploads | `/videos` | Yes |
| Shorts | `/shorts` | Yes |
| Live | `/live` | Yes |
| Playlists | `/playlists` | Only via `--collect-playlists`, and currently broken |
| Posts | `/posts` | Not implemented |
| Community | `/community` | Not implemented |
| About | `/about` | Not implemented — this is where channel-level stats live |

### Channel rows are stubs

The `channels` table receives only `id`, `title`, `thumbnail_url`, and
timestamps. Every statistic column is left `NULL`:

```text
handle, uploads_playlist_id, thumbnails, subscriber_count, video_count,
view_count, hidden_subscriber_count, stats_refreshed_at, last_full_sync_at,
latest_published_at
```

So the videos of a channel are collected, but the channel's own public metadata
is not. This is the single largest gap against "harvest a channel's public
data".

### Uploads playlist membership is not recorded

A channel-tab run upserts videos and sets `videos.channel_id`, but it never
writes `playlist_videos` rows and never creates the channel's `UC…` uploads
playlist row. So after a channel-only run, `playlist_videos` is empty and the
uploads playlist does not exist in `playlists`. Verify with:

```sql
SELECT count(*) FROM playlist_videos;  -- 0
```

### Output semantics

`--output` is opt-in and receives **only** the channel-tab video records. Videos
harvested from discovered playlists are written to the database but not
snapshotted; they previously all shared a single hardcoded `playlists_tmp.json`
that each playlist overwrote.

A bare filename is placed in the dedicated `out/` directory, which is created on
demand. A path that already contains a separator, or an absolute path, is used
exactly as given.

## Full-text search

**tango-rs has no search command.** There is no subcommand and no code that
reads the `fts` columns. The columns exist, are maintained automatically by
PostgreSQL, and are queryable — but only by hand.

The `fts` columns are `GENERATED ALWAYS AS ... STORED` tsvectors built from:

- `title`, weighted `A`
- `description`, weighted `B`

Rank higher = better match. `websearch_to_tsquery` accepts ordinary
quoted-phrase, `OR`, and `-negation` syntax.

**Keyword search across videos:**

```sql
SELECT id, title,
       ts_rank(fts, websearch_to_tsquery('english', 'spider man')) AS rank
FROM videos
WHERE fts @@ websearch_to_tsquery('english', 'spider man')
ORDER BY rank DESC
LIMIT 20;
```

**Weighted title search** — titles outrank descriptions:

```sql
SELECT id, title,
       ts_rank(fts, websearch_to_tsquery('english', 'quantum')) AS rank
FROM videos
WHERE fts @@ websearch_to_tsquery('english', 'quantum')
ORDER BY rank DESC;
```

**Highlight the matching terms:**

```sql
SELECT id,
       ts_headline('english', title,  websearch_to_tsquery('english', 'quantum')) AS title_hl,
       ts_headline('english', description, websearch_to_tsquery('english', 'quantum')) AS desc_hl
FROM videos
WHERE fts @@ websearch_to_tsquery('english', 'quantum')
ORDER BY ts_rank(fts, websearch_to_tsquery('english', 'quantum')) DESC;
```

**Search within a single channel:**

```sql
SELECT v.id, v.title, v.published_at
FROM videos v
JOIN channels c ON c.id = v.channel_id
WHERE c.title ILIKE '%veritasium%'
  AND v.fts @@ websearch_to_tsquery('english', 'black hole')
ORDER BY ts_rank(v.fts, websearch_to_tsquery('english', 'black hole')) DESC;
```

**Search playlists** — the same generated column exists on `playlists`:

```sql
SELECT id, title,
       ts_rank(fts, websearch_to_tsquery('english', 'computing')) AS rank
FROM playlists
WHERE fts @@ websearch_to_tsquery('english', 'computing')
ORDER BY rank DESC;
```

**Everything a video belongs to**, combining FTS with the join tables:

```sql
SELECT v.id, v.title, p.title AS playlist, pv.position
FROM videos v
JOIN playlist_videos pv ON pv.video_id = v.id
JOIN playlists p ON p.id = pv.playlist_id
WHERE v.fts @@ websearch_to_tsquery('english', 'tutorial')
ORDER BY v.title, pv.position;
```

The transcript tables (`video_transcripts`, `video_transcript_documents`) are
part of the schema but nothing ever writes to them, and `videos.transcript_status`
is hardcoded to `'pending'`. Transcript text is therefore **not** searchable.

## What each command persists

| | `channels` | `videos` | `playlists` | `playlist_videos` |
| --- | --- | --- | --- | --- |
| `video` | stub | upsert | — | — |
| `playlist` (no `--collect-videos`) | stub | — | upsert | — |
| `playlist --collect-videos` | stub | upsert | upsert | upsert |
| `channel` (no `--collect-playlists`) | stub | upsert | — | — |
| `channel --collect-playlists` | stub | upsert | upsert | upsert (broken) |

"Stub" means the channel row exists only to satisfy the foreign key.

Writes are queued: the harvester sends actions to a bounded in-process channel
(capacity 200) consumed by one background task, which is drained before exit.
A queue-full condition applies backpressure to extraction rather than dropping
writes.

## Output files

| Path | Written when | Contents |
| --- | --- | --- |
| `--output` value | You passed `--output` and the run produced at least one video record | `VideoRecord[]` |

A bare `--output` filename resolves to `out/<filename>`, and `out/` is created
on demand. Absolute paths and paths containing a separator are used as given.
`out/` is gitignored.

Output files are overwritten without warning.

There is no longer a `playlists_tmp.json`. Videos harvested from a channel's
discovered playlists are persisted but not snapshotted.

## Exit codes and error reporting

This is the weakest part of the tool right now, and it matters for scripting.

- **The process almost always exits 0**, even when extraction or persistence
  failed. Failures are printed to stderr and swallowed.
- Per-video failures inside a loop (`[channel][warn]`, `[playlist][warn]`) are
  logged and skipped; the run continues and reports success.
- Queued database write failures are logged by the background worker as
  `[db-queue][error] failed to process write: …` and never reach the caller.
- A failing `playlist` or `extract_playlist_metadata` still aborts the whole
  command with a non-zero exit. Within a `channel --collect-playlists` run,
  however, a bad playlist is now logged as
  `[channel-playlists][warn] skipping playlist …` and the run continues.

### Reading a run

Every harvest prints a per-item progress line and a closing summary:

```text
[1/2] The Insane Real Engineering of the Nazi Enigma Machine (9.9s)
[2/2] We sent a camera to space to film the solar eclipse (9.6s)
[summary] channel tab: 2 harvested, 0 failed
```

Because exit codes are not yet reliable, assert on the summary rather than
`$?`:

```powershell
$out = cargo run -q -- channel "https://www.youtube.com/@example" --limit 5 2>&1
$out | Select-String -Pattern "\[summary\]|\[warn\]|\[error\]"
if ($out -match "0 failed" -eq $false) { Write-Error "harvest had failures" }
```

## End-to-end recipes

**Smoke test a single video** (writes nothing to disk):

```powershell
cargo run -- video "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
```

**Harvest a channel's uploads tab** (works today):

```powershell
cargo run -- channel "https://www.youtube.com/@example" --limit 20
```

```sql
SELECT count(*) FROM videos v JOIN channels c ON c.id = v.channel_id WHERE c.title = '…';
```

**Keep a JSON snapshot** (lands in `out/`, gitignored):

```powershell
cargo run -- channel "https://www.youtube.com/@example" --limit 20 --output channel-videos.json
```

**Cover every harvestable tab** — one run each, since there is no multi-tab mode:

```powershell
foreach ($tab in @("videos", "shorts", "live")) {
  cargo run -- channel "https://www.youtube.com/@example" --tab $tab --limit 50
}
```

**Search what you harvested** — there is no command, so use `psql`:

```powershell
psql "postgresql://tango@localhost:5432/tango" -c @"
SELECT id, title, ts_rank(fts, websearch_to_tsquery('english', 'YOUR QUERY')) AS rank
FROM videos
WHERE fts @@ websearch_to_tsquery('english', 'YOUR QUERY')
ORDER BY rank DESC
LIMIT 20;
"@
```

**Larger harvests:** raise `--limit`, but expect roughly 10-15 seconds per video
and plan for it. Extraction is strictly sequential, and each video is a separate
yt-dlp subprocess. A 500-video channel is a multi-hour serial run, and one
failing video does not stop the rest.
