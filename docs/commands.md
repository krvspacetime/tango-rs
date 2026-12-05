# Command reference

Complete reference for the `tango-rs` CLI: every flag, what it does, what it
actually does in practice, and the rough edges attached to each.

For installation and configuration see [setup.md](setup.md). For the design and
limitations see the [README](../README.md).

## Contents

- [Shape](#shape)
- [Global options](#global-options)
- [video](#video)
- [playlist](#playlist)
- [channel](#channel)
- [categorize (Mark Shorts)](#mark-shorts)
- [search](#search)
- [search-transcripts](#search-transcripts)
- [status](#status)
- [bootstrap](#bootstrap)
- [migrate](#migrate)
- [doctor](#doctor)
- [transcript](#transcript)
- [chapters](#chapters)
- [What each command persists](#what-each-command-persists)
- [Output files](#output-files)
- [Exit codes and error reporting](#exit-codes-and-error-reporting)
- [End-to-end recipes](#end-to-end-recipes)

## Shape

```text
tango-rs [--backend <backend>] [--timeout <seconds>] [--profile <name>] <command> [options]
```

The subcommand is required and positional. The URL — or the query, for the
search commands — is the first positional argument of the subcommand.

Throughout this document, commands are written as `cargo run -- ...`. Drop that
prefix when using a release binary:

```powershell
cargo build --release
.\target\release\tango-rs.exe video "https://www.youtube.com/watch?v=..."
```

## Global options

| Option | Values | Default | Notes |
| --- | --- | --- | --- |
| `--timeout <s>` | integer | `120` | Ceiling on any single yt-dlp invocation. Also `YTDL_TIMEOUT`. Raise it for a very large channel tab, whose listing can outlast the default and fails the whole run. |
| `--backend` | `ytdlp`, `yt-dlp`, `v3`, `youtube-v3` | `ytdlp` | `v3` needs `YOUTUBE_API_KEY` and is implemented for channel harvests only. See [Backends](#backends). |
| `--profile <name>` | any name | none | Resolves `DB_URL_<PROFILE>` (uppercased). Picks which database a command talks to; it does not copy data. See [Profiles and environments](../README.md#profiles-and-environments). |
| `--help`, `help` | — | — | Requires a valid `.env` to be present. See [setup.md](setup.md#53-startup-ordering-gotcha). |

`--backend ytdlp` and `--backend yt-dlp` are equivalent, matched
case-insensitively. `--backend v3` selects the YouTube Data API and requires
`YOUTUBE_API_KEY` in `.env`. See [Backends](#backends).

## Backends

`ytdlp` harvests through the yt-dlp subprocess. `v3` uses the YouTube Data API.
They are not interchangeable at every command: `v3` currently harvests channels
only, and a single video or playlist still needs `ytdlp`.

| | `ytdlp` | `v3` |
| --- | --- | --- |
| Channel harvest | Yes | **Yes** |
| Tabs | `videos`, `shorts`, `live`, `playlists` | Uploads playlist only |
| Single video / playlist | Yes | Not yet |
| Channel statistics | Handle, title, description, thumbnails, subscribers | **All of them**, incl. `video_count` and `view_count` |
| `uploads_playlist_id` | Not available | Authoritative |
| Playlist `position` | Inferred from listing order | Authoritative |
| `playlist_item_id` | Never populated | Populated |
| `source_tab` | Populated | **Never** - the API has no Shorts tab |
| Speed | ~10-17s per video | **60 videos in ~3s** |
| Costs | Rate-limited, no key | 10,000 units/day |

### When to use which

**`v3` for a first full harvest.** The default quota of 10,000 units covers a
channel of roughly 5,000 videos comfortably: one unit per 50 videos, plus one
per page.

**`ytdlp` for incremental updates**, and as the fallback once the daily quota is
gone. It needs no quota, and it is the only backend that can tell a Short from
an ordinary upload.

A typical sequence is `v3` once to fill a channel, then `ytdlp` periodically
with a small `--limit` to refresh recent counters.

### Quota exhaustion

A 403 from the API is ambiguous: it means either the key is wrong or the quota
is gone. tango-rs splits them by the reason string in the response body, so a
quota failure is reported as such rather than as a generic error:

```text
Error: YouTube API quota exhausted (quotaExceeded): The request cannot be
completed because you have exceeded your quota.
```

Falling back to `ytdlp` automatically is **not** implemented yet. A rejected
key deliberately does not fall back - retrying the same key on a slower path
would only be slower, and the operator needs to know.

## video

Extracts detailed metadata for a single video and upserts it.

```text
tango-rs video <url> [--output <path>] [--with-chapters]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | A watch URL or short URL. |
| `--output` | path | none | Opt-in JSON snapshot. A bare filename lands in `./out/`. |
| `--with-chapters` | switch | off | Also store the video's chapters. The payload already carries them; off by default. |

```powershell
cargo run -- video "https://www.youtube.com/watch?v=VIDEO_ID" --output video.json
```

This is the best-tested path in the project. It calls yt-dlp with
`--no-playlist`, deserializes the record, derives caption-language availability,
and upserts into `videos` (creating a `channels` stub first if needed).

`--output` is **optional**. Without it the run writes nothing to disk and keeps
nothing in memory — records go straight to the database as they are extracted.

`--with-chapters` stores the chapter list from the same payload. It costs no
extra request, but it is off by default so a metadata harvest does not write rows
nobody asked for; `tango-rs chapters` can backfill later.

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

The same value is persisted to `videos.subtitle_availability`, including the
signed `timedtext` download URL for each WebVTT track, because otherwise the
only record of which captions a video has is the harvest that found them.

| | `videos.subtitle_availability` after… |
| --- | --- |
| a yt-dlp harvest | set with download URLs, and refreshed on every re-harvest |
| a v3 harvest of the same video | left untouched — v3 cannot see caption tracks |
| a v3-only harvest | `NULL` |

`NULL` means **unknown**, not *none*, and the distinction is load-bearing: a
transcript source policy that read it as "no captions" would skip every
v3-harvested video as though it had nothing to fetch.

`videos.captions_available` is the cheap yes/no, and unlike the lists above the
v3 backend *can* fill it — `contentDetails.caption` costs no extra quota.
Migration 0013 backfilled it for everything already harvested, deriving the
answer from transcripts already stored and availability already recorded. A video
nothing has looked at is still `NULL`; that takes a re-harvest, and filling it in
a migration would mean spending an API call per video to learn something the
schema cannot know.

The stored URLs are signed and expire in about six hours, which is why
[tango-rs transcript](#transcript) treats an unusable URL as a reason to
rediscover rather than as a failure.

Note that `auto_langs` can contain `en-orig`, yt-dlp's marker for the original
ASR track before translation. It is a genuine track, but it is a synthetic code
that sorts and matches as a regional variant of `en`.

## playlist

Extracts metadata for one playlist, and optionally its member videos.

```text
tango-rs playlist <url> [--collect-videos] [--video-limit <n>] [--output <path>] [--with-chapters]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | A `playlist?list=` URL. |
| `--collect-videos` | switch | off | Without it, only the playlist row is written. |
| `--video-limit` | integer | none | Caps member videos. Omitted, every member is harvested. |
| `--output` | path | none | Opt-in. Contains member video records, not the playlist. |
| `--with-chapters` | switch | off | Also store chapters for the member videos collected. |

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

`save_playlist` in `tango-harvest/src/services/db.rs` synthesizes several fields:

- `published_at` is set to the current time. The real publish date is not stored.
- `privacy_status` is always the literal `"public"`.
- `item_count` is the number of entries returned, which is capped by
  `--playlist-end`, so it is **not** the true playlist length for long playlists.
- `thumbnail_url` is the first entry in the thumbnails array, not a
  best-quality selection.

## channel

Extracts a channel tab, and optionally its playlists and their videos.

```text
tango-rs channel <url> [--limit <n>] [--tab <tab>]... [--all-tabs]
                 [--collect-playlists] [--playlist-limit <n>]
                 [--collect-videos] [--video-limit <n>]
                 [--full] [--include <phrase>]... [--exclude <phrase>]...
                 [--with-chapters] [--output <path>]
```

| Option | Type | Default | Notes |
| --- | --- | --- | --- |
| `<url>` | positional | — | Handle, `/channel/UC…`, `/c/…`, or `/user/…`. |
| `--limit` | integer | none | Hard cap when given. Omitted, the tab is harvested to the end. **Per tab.** `ytdlp` passes it as `--playlist-end`; `v3` stops at this count and requests 50 per page. |
| `--tab` | string, repeatable | `videos` | `videos`, `shorts`, `live`, `playlists`. Repeat for several. `ytdlp` only; `v3` warns and ignores it. |
| `--all-tabs` | switch | off | All four tabs in one run. `ytdlp` only. |
| `--collect-playlists` | switch | off | Equivalent to adding `playlists` to the tab list. |
| `--playlist-limit` | integer | none | Caps playlists discovered. Omitted, all of them are. |
| `--collect-videos` | switch | off | Collects videos from each discovered playlist. `v3` saves the playlist rows but not their videos. |
| `--video-limit` | integer | none | Caps videos per playlist. Omitted, every member is harvested. |
| `--skip-existing` | switch | off | Explicit spelling of the default: skip videos already stored. `v3` ignores it in favour of its page token. |
| `--full` | switch | off | Re-fetch everything, ignoring the incremental boundary. See [Incremental is the default](#incremental-is-the-default). |
| `--include <phrase>` | string, repeatable | — | Keep only videos whose title contains this. |
| `--exclude <phrase>` | string, repeatable | — | Drop videos whose title contains this. Applied after `--include`. |
| `--skip-channel-refresh` | switch | off | Skip the `/about` fetch that fills in channel metadata. `v3` needs the lookup for `uploads_playlist_id` and warns. |
| `--with-chapters` | switch | off | Also store chapters for the videos this run harvests. The payload already carries them. `ytdlp` only; `v3` warns and ignores it. |
| `--output` | path | none | Opt-in. Per-tab files when several tabs are harvested. `ytdlp` only; a `v3` run writes no snapshot. |

```powershell
# The whole uploads tab - no --limit means no cap.
cargo run -- channel "https://www.youtube.com/@example"

# One tab, ten videos.
cargo run -- channel "https://www.youtube.com/@example" --limit 10

# Several tabs, ten from each.
cargo run -- channel "https://www.youtube.com/@example" --tab videos --tab shorts --limit 10

# Everything, ten per tab.
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 10

# Playlists, and their videos.
cargo run -- channel "https://www.youtube.com/@example" `
  --all-tabs --limit 10 --collect-videos --video-limit 10

# The same channel through the Data API.
cargo run -- --backend v3 channel "@example" --limit 500
```

The `v3` backend accepts anything the Data API can resolve: a `UC…` id, an
`@handle` with or without the `@`, or a full channel URL. A truncated `UC…` id is
rejected rather than sent as a handle, which would produce a 404 about the wrong
thing.

### Multiple tabs

`--tab` may be repeated, or `--all-tabs` selects all four. **Every limit is
per tab**, so `--all-tabs --limit 10` collects ten videos from the uploads tab,
ten shorts, ten live streams, and up to ten playlists. It is not a shared
budget.

Each tab reports its own summary:

```text
[event] handling HarvestChannel for: ... (tabs: videos, shorts, limit 10 per tab)
[summary] tab videos: 10 harvested, 0 failed
[summary] tab shorts: 10 harvested, 0 failed
```

`--tab` wins if both `--tab` and `--all-tabs` are given, with a warning.
Unrecognised tab names are reported and ignored rather than being concatenated
into a malformed URL, so `--tab shorts,videos` is rejected with a message
instead of silently requesting a nonsense page.

### URL normalization

A bare channel URL is rewritten to include the selected tab
(`https://www.youtube.com/@example` + `--tab shorts` becomes
`https://www.youtube.com/@example/shorts`). A URL that already ends in a known
tab is left alone. Note that `--collect-playlists` always queries the
`/playlists` tab regardless of `--tab`.

### Tab coverage

| Tab | Harvestable? |
| --- | --- |
| Uploads (`/videos`) | Yes |
| Shorts (`/shorts`) | Yes |
| Live (`/live`) | Yes, but the listing is slow |
| Playlists (`/playlists`) | Yes — discovered, and their videos with `--collect-videos` |
| Posts (`/posts`) | Not implemented |
| Community (`/community`) | Not implemented |
| About (`/about`) | Yes — channel metadata. Costs one extra request; skip with `--skip-channel-refresh`. |

### How much of a channel row is real

A v3 channel harvest fills every column. The yt-dlp path fetches `/about` and
fills the handle, title, description, thumbnails, subscriber count, and the
refresh timestamp, but leaves the rest untouched:

```text
video_count, view_count, hidden_subscriber_count, uploads_playlist_id
```

Those are `NULL` on a database only ever harvested through yt-dlp, and yt-dlp
does not expose them — the Data API is the only source. They are deliberately
left as they are rather than zeroed, so a yt-dlp refresh after a v3 harvest
does not erase what the v3 run recorded.

A `channel` run that cannot identify the channel still writes a stub row with
only an id, which is what satisfies the videos foreign key.

### Uploads playlist membership

A channel-tab run upserts videos, sets `videos.channel_id`, and — on the videos
tab — creates the channel's `UC…` uploads playlist row and links each video to
it, so `playlist_videos` is not empty afterwards.

Membership is videos-tab only: yt-dlp reports the same playlist id for the
shorts and live tabs, so it is not fabricated for them. Verify with:

```sql
SELECT count(*) FROM playlist_videos;
```

### Channel metadata

Each run fetches the channel's `/about` tab, which is the only yt-dlp path that
yields anything about the channel itself:

```text
[channel] UCHnyfMqiRRG1u-2MsSQLbXA (@veritasium) - 21300000 subscribers
```

It fills in `handle`, `title`, `description`, `thumbnails`, and
`subscriber_count`. `video_count`, lifetime `view_count`, and
`hidden_subscriber_count` are not exposed by yt-dlp and stay `NULL` until the
Data API v3 backend supplies them; a yt-dlp run never overwrites them. Pass
`--skip-channel-refresh` to avoid the extra request.

### Resuming an interrupted harvest

`--skip-existing` loads every stored video id once, then skips those entries as
the run proceeds. Re-running after a crash therefore costs only the videos that
were not reached.

```powershell
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 500 --skip-existing
```

`--skip-existing` is the explicit spelling of the default: harvests skip videos
already stored, so re-running after a crash costs only the videos that were not
reached. `--full` is what re-fetches everything, picking up changed view counts.

```powershell
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 500 --skip-existing
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --full
```

### Incremental is the default

A re-harvest does not re-walk the whole channel. The uploads playlist is ordered
newest first, so a v3 run stops as soon as a page is entirely at or below
`channels.latest_published_at`; a yt-dlp run skips videos already stored, which
also skips the 10–17s extraction that would have fetched them. Pass `--full` to
re-fetch everything.

Measured on a 536-video channel:

| | pages | time |
| --- | --- | --- |
| incremental, caught up | 1 | **2.9s** |
| `--full` | 11 | 2m31s |

The boundary is only armed when the previous run actually reached the end of the
channel, which is why `last_full_sync_at` matters. A run stopped by `--limit`
records a waterline at the top of the gap it left; trusting that would skip
straight over the missing videos and report a truncated channel as complete. So a
truncated run leaves the boundary disarmed and the next one walks the lot.

### Knowing when a channel is complete

`last_full_sync_at` is the answer to "do I have everything from this channel?".
A tab counts as complete when its listing came back shorter than `--limit`,
meaning yt-dlp ran out of entries rather than being cut off. With no `--limit`
there is nothing to come back short of, so an uncapped run is complete by
construction. A tab that hit the limit — or that Ctrl+C stopped — leaves the
timestamp `NULL`, so a truncated harvest is never mistaken for a complete one.

```text
[summary] channel sync: complete - last_full_sync_at updated
[summary] channel sync: incomplete - a tab hit the limit, last_full_sync_at not updated
[summary] channel sync: interrupted by Ctrl+C - last_full_sync_at not updated, re-run to continue
```

### Stopping a run with Ctrl+C

The first Ctrl+C asks the run to stop. No new yt-dlp call starts, the one in
flight is killed rather than waited out, the queued writes are drained, and the
run reports what it did not finish and exits `130`. The rows harvested before
the keypress are committed, and `last_full_sync_at` is left `NULL`, so re-running
the same command continues from what is stored. A v3 run also keeps its resume
token, so it continues from the first page that was never written.

The second Ctrl+C gives up on that and exits immediately, discarding whatever
was still queued.

```text
[cancel] stopping after the current step - press Ctrl+C again to quit now
[cancel] stopped the videos tab after 37 of 240 entries
[summary] tab videos: 37 harvested, 0 failed, ... (stopped by Ctrl+C - tab not complete)
[summary] channel sync: interrupted by Ctrl+C - last_full_sync_at not updated, re-run to continue
```

A tab the channel does not have — most channels have no Shorts tab and are not
currently live — is reported and skipped, and counts as complete:

```text
[channel] this channel has no shorts tab, skipping
```

`latest_published_at` is set to the most recent publish time seen in the run.

### Which tab a video came from

`videos.source_tab` records whether a video was harvested from `videos`,
`shorts`, or `live`, and is `NULL` for videos harvested from a playlist or a
direct URL. Without it a Short and a normal upload are indistinguishable once
stored.

The v3 backend never writes it: the Data API has no Shorts tab, and guessing
from duration or thumbnail aspect ratio would mislabel a 45-second landscape
clip silently. Use `categorize` to fill it with the real answer.

```sql
SELECT source_tab, count(*) FROM videos GROUP BY 1 ORDER BY 2 DESC;
```

Uploads playlist membership is recorded only for the `videos` tab. yt-dlp
reports the *same* `playlist_id` for the shorts and live tabs but restarts
`playlist_index` at 1 for each, so linking them would place a Short at position
1 of the uploads playlist and corrupt the real ordering.

### Mark Shorts

```powershell
cargo run -- categorize "@veritasium"
```

```
[categorize] listing the Shorts tab for https://www.youtube.com/@veritasium
[phase1] listing channel: https://www.youtube.com/@veritasium/shorts (no limit)
[phase1] finished listing in 9.24s. Found 87 entries
[summary] @veritasium: 87 Shorts listed, 8 already harvested, 8 newly marked as shorts (10.6s)
```

The Data API has no Shorts tab - Shorts sit in the uploads playlist
indistinguishable from ordinary uploads - so this is the only way to get the
fact. It lists the Shorts tab with yt-dlp, which is **one flat call, not one
per video**: the example above found all 87 Shorts in about nine seconds.

Run it after a harvest. Shorts not yet in the database are reported rather than
silently skipped:

```text
[categorize][note] 79 Short(s) are not in the database yet. Harvest the channel
first, then run this again.
```

A channel with no Shorts tab — or an empty one — is a no-op success: one summary
line and exit 0. That is the normal case for a channel that has never posted a
Short, and it lets a caller run `categorize` across every harvested channel
without special-casing them. A real listing failure (a consent wall, a network
error) still fails.

It is deliberately **not** something a harvest triggers. A `--backend v3` run
that silently shelled out to yt-dlp would make the backend choice a lie, hide a
network cost, and surprise anyone running v3 precisely to avoid yt-dlp.

### Resuming an interrupted v3 harvest

Each page of a v3 harvest commits on its own, and the page token to continue
from is stored on the channel **after** that page is written. A run that stops
- on exhausted quota, or a crash - leaves a token behind:

```text
[v3] page 1: 50 items, 50 enriched
[v3] page 2: 50 items, 10 enriched (limit reached)
[summary] v3 channel UCHnyfMqiRRG1u-2MsSQLbXA: 60 videos, 2 pages - incomplete
[summary] stopped at the --limit with the channel still having more to give;
          the resume token is stored, so re-running continues where this stopped
```

Re-running the same command continues from it:

```text
[v3] resuming an interrupted harvest from a stored page token
[v3]   token: EAAaHlBUOkNESWlFRGhFUWpB...
```

A harvest that reaches the end of the playlist clears the token and sets
`last_full_sync_at`. This is what makes a quota-limited full harvest finishable:
without it, stopping at page 80 of 100 means re-spending the units for the
first 80 on the next run.

### Exit codes

A v3 run that stops on an API error exits non-zero and says where it got to:

```text
Error: YouTube API quota exhausted (quotaexceeded): ...
[summary] stopped after 42 page(s), 2100 video(s) written to channel UCH....
Re-run the same command to continue from where it stopped.
```

A rejected API key is reported as such rather than as a missing channel, and
does not suggest a fallback — retrying the same key on a slower backend would
only be slower.

The yt-dlp backend still exits 0 on a partial failure; assert on its `[summary]`
lines instead.

### Retries

A failed extraction is retried up to 3 times with a growing delay. Errors that
will not improve on a retry — a deleted, private, or age-gated video — are
detected from yt-dlp's own wording and fail immediately rather than spending
three attempts on a row that is never coming back.

### Output semantics

`--output` is opt-in. A single-tab run uses the path exactly as given. A
multi-tab run writes one file per tab so they cannot overwrite each other:

```text
--output out/harvest.json  ->  out/harvest-videos.json
                              out/harvest-shorts.json
                              out/harvest-live.json
```

A bare filename resolves to the `out/` directory, created on demand. Videos
harvested from discovered playlists are written to the database but not
snapshotted.

## search

Searches video and playlist metadata — title, description and tags — from the
database. There is no API involved.

Transcripts are **not** searched by this command. They used to be, through
`--in transcript`, and migration 0020 removed that: whether a video was findable
by what was *said* in it depended on which videos happened to have been fetched,
and this command ranked a seek position differently from
`GET /transcripts/search`, so the two could disagree about the same video.

Transcripts have their own subcommand, `search-transcripts`, which calls the
same `search_transcripts()` function `GET /transcripts/search` serves - through
one shared call in `tango_core`, so the CLI and the API cannot rank the same
query differently. See [search-transcripts](#search-transcripts).

```powershell
cargo run -- search "spider web"
```

```
[        fts:title]  0.993  video     Is spider web really stronger than steel?
                 »spider« »web« really stronger than steel
                 2026-08-02  wt4p2oalmRY

1 result(s)
```

The bracket is `matched_by:matched_field` — the mode and the field it matched
in — because `fts` on its own no longer says whether the term was in the title,
the description or the tags.

| Option | Default | Notes |
| --- | --- | --- |
| `<query>` | — | Supports `"quoted phrases"`, `OR`, and `-negation` |
| `--limit` | `20` | Results per page |
| `--page` | `1` | One-based |
| `--in <fields>` | all three | Comma separated: `title`, `description`, `tags` |
| `--substring` | off | Literal matching over `--in`, skipping full-text search |
| `--sort-by <key>` | `relevance` | `relevance`, `published_at`, `title` |
| `--asc` | off | Oldest first. Only means anything with `--sort-by published_at` |
| `--channel` | — | Restrict to one channel, by `UC…` id |
| `--lang` | `english` | PostgreSQL text search configuration |
| `--no-fuzzy` | off | Full-text only; drops the trigram tier |
| `--json` | off | Machine-readable output |

### Which text a search reads

`--in` chooses it, and both default to all three:

```powershell
# Title and description only.
cargo run -- search "spider web" --in title,description

# Tags, which nothing else can reach.
cargo run -- search "nintendo" --in tags

# A literal phrase in the description, rather than a stemmed search.
cargo run -- search "web slingin" --substring --in description
```

`desc` and `tag` are accepted spellings, and a repeated field is collapsed. An
unknown field is **refused**, not ignored: a misspelled field that quietly
narrowed the search would be indistinguishable from a query that matched nothing.

`transcript` is not a field. It was, until migration 0020, and leaving it
reachable made a result depend on which videos happened to have been fetched.
It is refused like any other unknown field, so `--in title,transcript` names
what it expected instead of quietly searching titles and reporting nothing.

The API takes the same two parameters, spelled the same way:
`?in=title,description` and `?substring=true`. A bad field is a `400`, not a
narrower result set.

### What a search is ordered by

`--sort-by` takes `relevance` (the default), `published_at` or `title`:

```powershell
# The best matches, which is what relevance means.
cargo run -- search "spider"

# The newest of whatever matched.
cargo run -- search "spider" --in title --sort-by published_at

# Oldest first.
cargo run -- search "spider" --in title --sort-by published_at --asc

# Alphabetical.
cargo run -- search "spider" --in title --sort-by title --asc
```

**Sorting by anything but relevance discards the tier ordering.** That is what the
request means — "the newest of whatever matched", not "the newest good match" —
and it is why `--asc` does nothing for `relevance`, which is always best-first.

`score` is not a key, and its absence is deliberate: `ts_rank` is not comparable
across tiers, which is the reason the tiers exist. A `score` sort would offer
back the ordering migration 0005 was written to fix. An unknown key is refused
with the list of accepted ones, like an unknown field.

The ordering happens in SQL *before* paging, which is the only place it can: a
page sorted afterwards would be the page relevance already chose, reordered.

`--json` echoes the order that was applied, because `--sort-by title` cannot be
seen in the rows themselves.


### Two tiers

Results come back in tiers, strongest first, and paging is by
`search_content`, which draws from `search_all_hits`. What matches and in what
order is defined in exactly one place; `search_content_count` counts the same
function, so a total and a page cannot disagree.

Within the full-text tier the **strongest matching field wins**, so a video is
one result rather than one per field, and `matched_field` says where the term
was found. A title match always outranks a description match, which outranks a
tags match - a claim you can state in one sentence, and a change from the
weighted `ts_rank` this replaced, where a description with four matches could
outrank a title with one.

| `match_tier` | `matched_by` | `matched_field` | How it matched |
| --- | --- | --- | --- |
| 2 | `fts` | `title` | `ts_rank` over the title's `title_fts` column |
| 2 | `fts` | `description` | `ts_rank` over `description_fts` |
| 2 | `fts` | `tags` | `ts_rank` over `tags_fts` |
| 2 | `substring` | `title` / `description` / `tags` | `--substring` literal match over `--in` |
| 1 | `fuzzy` | `title` | `strict_word_similarity` over the trigram-indexed title |

There was a third tier, `0`/`transcript`, until migration 0020. The row is kept
out of the table rather than left in with a strikethrough because it cannot be
produced; the *numbering* is kept unchanged so a stored `match_tier` or a script
comparing against 0 and 2 still means what it did. See
`GET /transcripts/search` for what replaced it.

A video never appears twice in one result set, whichever fields are in `--in`.
Each weaker tier suppresses itself against every stronger one - a video whose
title matched is not also a fuzzy hit.

That last suppression was **missing for the title** until migration 0019, and it
was not a small thing: `Spider-Man` tokenises to both `spider-man` and `spider`,
so most titles that matched by full text also matched by trigram, and each came
back twice. Measured on this corpus, `--in title` for `spider` returned **78 rows
for 41 distinct videos**. Both copies were real hits; the tier ordering put them
in different tiers and could not stop them appearing on the same page.

### `--no-fuzzy` asks for exactness, not speed

Fuzzy matching is trigram similarity over whole words in a title and tolerates
typos. `--no-fuzzy` drops it for the precise full-text answer. It has never had
any effect on transcripts, and it never will now that they are a separate
endpoint with no fuzzy tier of their own.

### Where transcript hits went

`start_ms` is always `null` here, and always was `null` for anything that was not
a transcript hit. Transcript hits themselves stopped being produced by this
command in migration 0020, so `start_ms` and the `&t=` seek it fed are now
reserved rather than used. Both stay in the output on purpose: a client reading
`match_tier` or `start_ms` keeps working.

What replaced them is `tango-rs search-transcripts` and `GET /transcripts/search`,
both backed by the `search_transcripts()` function and called through the same
shared code. Every row there is a moment with a position, and the ranking is
`matched_terms` first - how many of your terms the row contains - then how
densely the passage is discussed, then cover density, then position.

### The fuzzy tier matches whole words

Trigram matching is tolerant by design, which means it can also match a
*fragment* of a word rather than the word. The old gate,
`word_similarity(query, title) > 0.3`, sat exactly on that floor instead of
above it: `pod` is the first trigram of `podracing` and the start of
`Podcast`, so

```text
word_similarity('podracing', 'Podcast')                = 0.300
word_similarity('podracing', 'Podracing explained...') = 1.000
```

Every title in a podcast channel scored precisely the floor, and `> 0.3` let
them all through. Measured over 8,748 videos, `podracing` returned 737 fuzzy
hits and 31 pages, of which two rows were about podracing at all.

The gate is now **strict** word similarity — `query <% title`, which only
considers extents bounded by non-word characters, so a fragment cannot match:

| Query | Hits before | Hits after |
| --- | --- | --- |
| `podracing` | 737 | 5 |
| `zzzznotathing` | many | 0 |

Strictness costs nothing for the case a threshold exists for. A typo is a
whole-word difference, not a fragment of one, and both scorers agree on it:

```text
strict_word_similarity('spder man', 'Blood Pact: Spider-Man (Pt. 1)') = 0.615
word_similarity     ('spder man', 'Blood Pact: Spider-Man (Pt. 1)') = 0.615
```

so `search "spder man"` still returns the Spider-Man episodes. The threshold is
`pg_trgm.strict_word_similarity_threshold` (0.5 by default) rather than a
literal in the query, which is also what lets the GIN trigram index serve the
comparison — the old function call could not use it and evaluated on every row.

`--no-fuzzy` still gives full precision, and is still worth it when the query is
well-formed and the fuzzy tier's tolerance is not what you asked for:

```powershell
cargo run -- search "spider web" --no-fuzzy
```

### Filtering at harvest time

```powershell
cargo run -- channel "@example" --include "game of thrones" --exclude "trailer"
```

Title phrases, case-insensitive, repeatable. Filtering happens as early as the
backend allows, which is where the saving is: a v3 run filters a page before the
enrichment call that costs quota, and a yt-dlp run filters the flat listing
before the 10-17s extraction. Filtering afterwards would save nothing.

**`--limit` and a filter interact differently on the two backends.** A v3 run
filters a page and keeps paging until it has `--limit` matches, so the limit
counts *kept* videos. A yt-dlp run caps the tab listing at `--limit` and filters
what came back, so the limit counts *listed* videos. Pair a filter with a larger
`--limit` on the yt-dlp path — or leave the limit off and filter the whole tab,
which is what a first harvest usually wants:

```powershell
cargo run -- channel "https://www.youtube.com/@example" \
  --tab videos --limit 200 --include "game of thrones"
```

A run that filters everything out says so — `2 filtered out` in the summary — so
the difference is visible rather than silent.

### Filtering and the incremental boundary

A run that kept a subset has not stored what it excluded, so a *different*
filter must not stop at its waterline. `channels.last_full_sync_filter` records
which filter wrote it, and the boundary arms only on a match:

```text
[v3] incremental: the stored waterline was written by a run with this same filter, so it applies
```

Any other combination re-walks, which is the only safe answer. A harvest stopped
by `--limit` also leaves the boundary disarmed, for the same reason: its
waterline sits above a gap.

## search-transcripts

Searches what was said, and where: one row per matching utterance, each with a
position to seek to. Reads only. Backed by the same two database functions the
API's `GET /transcripts/search` serves, through the same call in `tango_core`,
so the CLI and the API cannot rank the same query differently.

```powershell
cargo run -- search-transcripts "hoverboard"
cargo run -- search-transcripts "dark root basin" --exact --require-all
cargo run -- search-transcripts basin --video gcDlvLe9j1g --sort-by start_ms --asc
```

```
[ 1 terms    1 near]   0.100  auto    SGF 2025 Hands-On Previews - Day Two - Dying Light, Xbox Handheld, and More
                                      »hoverboard«, but it's Sonic Riders. Yeah. Connect, baby. Sweet. I don't have
                                      at 74:03  https://www.youtube.com/watch?v=umluggAhUTQ&t=4443s
                                      2025-06-11  umluggAhUTQ

showing 1 of 3 result(s) - page 1
```

The bracket is `matched_terms`, `near` (matching utterances within ±300 s, in
the same video and track) and `rank`, in that order of usefulness. `rank` alone
is the weakest of the three - a speaker repeating the word inflates it - so read
the first two; `docs/rpc.md` has the details and the traps.

| Option | Default | Notes |
| --- | --- | --- |
| `<query>` | — | Supports `"quoted phrases"`, `OR`, and `-negation`. 3-100 characters |
| `--limit` | `24` | Results per page. The API's default too |
| `--page` | `1` | One-based |
| `--video <id>` | — | Restrict to one video |
| `--lang` | — | Transcript language, e.g. `en`. Honoured here, unlike `search`: the transcript is the subject, not one of four fields |
| `--source` | both | `manual` or `auto` |
| `--require-all` | off | Every term in the video's **whole transcript**, not one utterance. See below |
| `--exact` | off | Literal and adjacent: `racing` is not satisfied by `race` |
| `--sort-by <key>` | `rank` | `rank`, `published_at`, `view_count`, `start_ms` |
| `--asc` | off | Ascending. The default is best-first for `rank`, newest for `published_at` |
| `--json` | off | Machine-readable output; the same fields the API returns, plus the total |

`--require-all` is tested against the video's deduplicated transcript, not the
utterance: no sixteen-word utterance holds `dark root basin` even when the video
discusses it for ten minutes. There is deliberately no fallback - if no video's
body holds every term, the answer is zero rather than "one of them", because a
total that quietly changed meaning depending on whether the phrase exists would
be worse than a zero.

## status

What is in the database, and what is still missing. Read-only, two aggregate
queries, no per-row work.

```powershell
cargo run -- status                    # every channel
cargo run -- status "@veritasium"      # or a UC... id, or a channel URL
```

```text
status: all channels (233.2ms)
  channels                   1
    fully harvested           1
  videos                     536
  playlists                  1
  transcripts stored          179
  transcripts outstanding     357
  looked, no captions at all  0
  creator captions unchecked  78
```

The three transcript buckets are disjoint and add up to the video count. The
`creator captions unchecked` row is a data-quality note rather than a work
bucket — those videos are already inside `outstanding`, because a missing creator
caption track says nothing about auto-generated ones.

A channel that is not `fully harvested` stopped before the end, so its video list
may be partial — `last_full_sync_at` is what that means.

## bootstrap

Gets from nothing to a working database. One command, four steps: find or write
a `.env`, connect, apply the schema, report every layer through `doctor`.

```powershell
cargo run -- bootstrap
cargo run -- --profile staging bootstrap
```

```text
[bootstrap] configuration: /home/you/tango/.env
[bootstrap] default database
[bootstrap] database: connected
[bootstrap] schema: applying 27 migration(s)
  - m20260101_000001_create_schema
  ...
[bootstrap] schema: up to date

  ok     yt-dlp    2026.08.19
  ok     database  connected
  ok     schema    27 migrations applied
  ok     data      database is empty - run a harvest
  ok     search    search_content is callable
```

It refuses early, and says what to do next when it cannot continue — a missing
`.env` is written as a template and the command stops with the `CREATE ROLE` /
`CREATE DATABASE` to run; a failed connection prints the same. Exit code is
non-zero until the install is actually finished, so a scripted setup stops where
it should.

It does not create a database or a role (that needs a superuser and a password
it should not guess), install yt-dlp, or harvest anything. Those are section 2,
section 4, and a harvest respectively.

`migrate` is also available from the API binary, so serving a corpus harvested
elsewhere does not require installing the harvester:

```powershell
cargo run -p tango-api -- migrate
```

## migrate

Applies, inspects, or reverts schema migrations. Covered in full in
[setup.md](setup.md#3-database-schema).

```powershell
cargo run -- migrate
cargo run -- migrate --status
cargo run -- migrate --down 1
```

`--down` refuses to run while anything is still pending, because reverting
against a partly-migrated database produces a schema matching no version of the
code.

One migration has no real reverse. `0006` drops stale `search_content`
overloads, and reverting it would mean recreating the ambiguity it exists to
remove, so its `down` is a documented no-op. The current function is never
touched, so a reverted schema still searches correctly — it is just no longer
protected against the next signature change.

## doctor

Checks that this install works, one layer at a time, without harvesting
anything. Read-only: it never writes, and it never contacts YouTube beyond
asking yt-dlp for its version — a `doctor` that hangs on a rate limit is useless
precisely when it is needed.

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

| Check | `FAIL` when | `warn` when |
| --- | --- | --- |
| `yt-dlp` | the executable is missing, or `yt-dlp --version` fails | — |
| `api key` | never | no key is set |
| `database` | the connection is refused, or does not complete in time | — |
| `schema` | any migration is pending, or its state cannot be read | — |
| `data` | the row-count query fails | the database is empty |
| `search` | `search_content` is missing or not callable | — |

A missing API key is a warning rather than a failure because the yt-dlp backend
does not need one, and failing there would make the command useless for exactly
the setup it should reassure. The command exits non-zero only if some check is
`FAIL`, so it can gate a deploy or a cron job.

The `search` check is separate from `schema` on purpose: the search function
arrived in a later migration than the tables, so a database can have every
table and still be unable to search.

### Timeouts

The database section is bounded twice. The connection gets 5 seconds, which is
what an unreachable host actually waits on — left unset, sqlx retries for
roughly half a minute and surfaces a generic timeout instead of the reason. A
20-second backstop behind that covers a database that connects and then stops
answering.

Checks that finished before the deadline are still reported, so "connected, then
nothing came back from the schema query" narrows the fault further than a bare
timeout would.

## transcript

Fetches and indexes transcripts for a channel's already-harvested videos. Writes
per-cue rows to `video_transcripts` and a deduplicated body to
`video_transcript_documents`.

The cue rows are deduplicated and then grouped. YouTube's captions roll: each
cue restates the whole of the one before it and adds the words just spoken, so the
raw rows repeat every phrase two or three times at two or three positions, and
every search result came back that many times over. What is left is still a stream
of six-word fragments, which is enough to time a moment but not to quote one, so
consecutive cues are joined into utterances of about sixteen words — cut at a
sentence end, a twenty-four word cap, a fifteen second cap, or a silence over
2.5 seconds.

On the 40-video sample this took 193,495 raw rows to 33,938 stored ones. Spans are
exact, not interpolated: an utterance runs from the first cue's `start_ms` to the
last one's `end_ms`. `cue_index` is renumbered over what was stored, so it stays
contiguous.

Rows written before this was in place keep the fragments. Re-run without
`--skip-existing` to refresh them.

```powershell
cargo run -- transcript "@veritasium" --limit 5
cargo run -- transcript "@veritasium" --limit 5 --lang "en:en-orig"
cargo run -- transcript "@veritasium" --limit 5 --skip-existing
cargo run -- transcript "@veritasium" --limit 5 --dry-run
```

| Option | Default | Notes |
| --- | --- | --- |
| `--limit` | `5` | Videos to attempt, newest first. The one harvest-adjacent limit that still has a default: without a filter this command already spans the whole database, and a transcript fetch costs a yt-dlp call per video, so it keeps an explicit ceiling rather than inheriting the uncapped harvest default. |
| `--lang` | `en` | Repeatable, in preference order. `en:en-orig,en-US` gives an explicit variant order. |
| `--source` | `manual_then_auto` | `manual_only`, `auto_only`, `manual_then_auto`, `auto_then_manual` |
| `--match-mode` | `regional` | `exact` will not match an `en` request with an `en-GB` track |
| `--skip-existing` | off | Resume: skip videos already stored |
| `--include <phrase>` | — | Repeatable. Keep only videos whose **title** contains this, case-insensitive |
| `--exclude <phrase>` | — | Repeatable. Drop videos whose title contains this. Applied after `--include` |
| `--dry-run` | off | Report what would be fetched, from stored availability only. Contacts neither YouTube nor the database for writes. |

Its own command rather than part of a harvest, for the same reason `categorize`
is one: transcripts cost a yt-dlp call per video, and a `--backend v3` run that
quietly shelled out to yt-dlp would make the backend choice a lie and hide a
network cost.

### Filtering a transcript run

Transcripts are the most expensive thing this tool does — about 12s a video, most
of it a yt-dlp call — so narrowing the set is worth more here than anywhere else.
Every filter is optional and they all combine:

```powershell
cargo run -- transcript "@example" --tab shorts --max-duration 300
cargo run -- transcript --id VKlulHwMxgU --id hPoJWjJ9Ao8
cargo run -- transcript --include "game of thrones" --exclude "trailer"
```

The channel is now optional, so `--id` alone is valid. That was the obvious
command and the old required argument made it impossible.

Title phrases are case-insensitive and matched in SQL via `ILIKE '%x%'`, which
the existing `videos_title_trgm_idx` serves. They are matched in the query rather
than in Rust because `LIMIT` has to count *surviving* videos — filtering
afterwards returns fewer than asked for exactly when the filter is selective,
which is when you asked for more. Wildcards in a phrase are escaped, so `100%`
does not match everything.

**`--tab` matches almost nothing on a v3-harvested channel.** The Data API has
no notion of tabs, so a v3 harvest leaves `source_tab` NULL. On the dev database
528 of 544 videos have a NULL tab for exactly that reason; only the 16 harvested
with yt-dlp have one.

| filter | column | populated by v3 | by yt-dlp |
| --- | --- | --- | --- |
| `--tab` | `source_tab` | **no** | yes |
| `--min/--max-duration` | `duration_seconds` | yes | yes |
| `--include` / `--exclude` | `title` | yes | yes |

### What it does per video

1. **Skips anything the Data API already said has no captions.**
   `videos.captions_available = false` is the only value that saves a call;
   `NULL` is unknown and is worth attempting.
2. **Uses stored availability if there is any**, otherwise spends one call
   discovering it — and **stores it**, including the signed download URLs, so
   the cost is paid once per video rather than once per run.
3. **Resolves the request** against what is actually available. An unresolvable
   request stays unresolved; no substitute is invented, and the run prints the
   tracks that were on offer.
4. **Fetches over HTTP, parses, stores.**

The yt-dlp payload already carries a signed `timedtext` URL for every WebVTT
track, so downloading the file is a plain `GET` — there is no need to invoke
yt-dlp a second time. Measured 2026-09-28:

| | 10 videos | per video |
| --- | --- | --- |
| two yt-dlp calls per video | 285s | ~28s |
| one discovery + HTTP `GET` | 108s | ~11s |
| stored URLs still valid | 17s | ~1.7s |

The stored URLs are signed and expire in about six hours, so that last row is
the same-day case. A run the next morning rediscovers and costs what the first
run costs.

An earlier version did spend two yt-dlp calls, because `--dump-json` and
`--list-subs` both put yt-dlp into an information-only mode in which
`--write-subs` writes nothing. That constraint is real; it just does not bind
when the payload already contains the URL.

Note that YouTube currently serves a `variant=gemini` track as the only
automatic WebVTT for many videos, so an `auto` transcript may be an
AI-rewritten rendering rather than raw ASR. That is one of the reasons `source`
is part of the transcript primary key.

### Searching what it stored

```sql
-- Click-to-seek: ranked cues with a position to jump to.
SELECT t.cue_index, t.start_ms, t.end_ms,
       ts_headline('english', t.content, plainto_tsquery('english', 'balloon valve')) AS hit
FROM video_transcripts t
WHERE t.tsv @@ plainto_tsquery('english', 'balloon valve')
ORDER BY t.start_ms;

-- Which videos mention something, without a position.
SELECT video_id, lang, source, ts_rank(tsv, plainto_tsquery('english', 'air between balloons'))
FROM video_transcript_documents
WHERE tsv @@ plainto_tsquery('english', 'air between balloons');
```

`tango-rs search` no longer covers transcripts — that is deliberate, not missing.
They are searched by `tango-rs search-transcripts`, and by the API's
`GET /transcripts/search`, both backed by `search_transcripts()` through one
shared call, and both ranking by `matched_terms` with a position on every row:

```sql
SELECT video_title, start_ms, snippet
FROM search_transcripts(p_query => 'balloon valve');
```

`docs/rpc.md` is the contract for the functions themselves - what each one
takes, what a row looks like, and the traps - and the SQL above works unchanged
from `psql`. That is the point of the functions being public.

The `tsv` columns use a fixed `'english'` configuration, because a generated
column cannot take a runtime parameter. `--match-mode` is unrelated to this; the
per-query `--lang` on `tango-rs search` cannot be honoured for transcripts.

## chapters

Fetches chapter lists for already-harvested videos via yt-dlp and writes them to
`video_chapters`. The Data API has no chapters field, so this is the only way to
cover a v3-harvested channel. A yt-dlp harvest can also store them, but only when
`--with-chapters` is passed: the payload is already there, so it costs no extra
request, and off is the default. Otherwise this command is how chapters get
filled.

```powershell
cargo run -- chapters "@veritasium" --limit 100
cargo run -- chapters --id dQw4w9WgXcQ
cargo run -- chapters --id https://youtu.be/dQw4w9WgXcQ
cargo run -- chapters --from-file ids.json --dry-run
```

| Option | Default | Notes |
| --- | --- | --- |
| `CHANNEL` | — | Optional positional: `UC...` id, `@handle`, or URL |
| `--limit` | `5` | Videos to check, newest first. One `--dump-json` call per video |
| `--id` | — | Repeatable. A video id or watch/youtu.be URL; `--id` alone needs no channel |
| `--from-file` | — | JSON array, `{"video_ids": [...]}`, or newline-delimited list |
| `--tab` | — | `videos`, `shorts`, `live`, `playlists`; only yt-dlp records a tab |
| `--include` / `--exclude` | — | Title phrases, case-insensitive |
| `--min-duration` / `--max-duration` | — | Seconds |
| `--skip-existing` | off | Skip videos already `fetched` or `no_chapters` |
| `--dry-run` | off | Report what would be checked; no YouTube, no writes |
| `--json` | off | Print the fetched lists as JSON on stdout |

Its own command, and always yt-dlp: like `transcript` and `categorize`, it never
consults `--backend`, because the fetch is a yt-dlp call either way. The Data
API cannot supply chapters, so there is no v3 path to choose.

### Selecting videos

The whole channel is the positional argument; a subset is `--id` repeated or a
file; a single video is one `--id`. The file accepts three shapes:

```json
["dQw4w9WgXcQ", "hPoJWjJ9Ao8"]
```

```json
{"video_ids": ["dQw4w9WgXcQ", "hPoJWjJ9Ao8"]}
```

```text
# one per line; blank lines and comments ignored
dQw4w9WgXcQ
https://youtu.be/hPoJWjJ9Ao8
```

Ids and URLs are normalized and deduplicated in order. An explicitly named video
must already be in the database: if any are not, the run stops before fetching
and names them. That is the `transcript` rule, applied up front so a typo cannot
pass for a video with no chapters.

### What it stores

One row per chapter in `video_chapters`, with millisecond spans, the title, and a
contiguous `chapter_index`. `videos.chapters_status` records `fetched`,
`no_chapters`, or `failed`, so a re-run with `--skip-existing` resumes instead of
re-fetching videos it already checked. A re-fetch replaces the whole list for a
video rather than merging, because YouTube can re-cut chapters.

The normalization is total, so one odd entry does not fail a whole video: an
entry without a start is dropped; a missing end falls back to the next chapter's
start, then the video duration, then the start; an end before its start is
clamped up; a missing title becomes empty.

## What each command persists

| | `channels` | `videos` | `playlists` | `playlist_videos` |
| --- | --- | --- | --- | --- |
| `video` | stub | upsert | — | — |
| `playlist` (no `--collect-videos`) | stub | — | upsert | — |
| `playlist --collect-videos` | stub | upsert | upsert | upsert |
| `channel` (no `--collect-playlists`) | stub | upsert | — | — |
| `channel --collect-playlists` | stub | upsert | upsert | upsert |
| `categorize` | — | marks `source_tab` | — | — |
| `search` | — | — | — | — (read-only) |
| `search-transcripts` | — | — | — | — (read-only) |
| `doctor` | — | — | — | — (read-only) |
| `transcript` | — | — | — | — (writes `video_transcript*`) |
| `chapters` | — | `chapters_status` | — | — (writes `video_chapters`) |

"Stub" means the channel row exists only to satisfy the foreign key.

`--with-chapters` on `video`, `playlist`, or `channel` additionally writes
`video_chapters` and sets `videos.chapters_status` for the videos it harvests.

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

**Harvest a channel's uploads tab**:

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

**Cover every harvestable tab** in one run:

```powershell
cargo run -- channel "https://www.youtube.com/@example" --all-tabs --limit 10
```

**Search what you harvested** — the search command is the better tool, but the
per-field columns are there to query directly. There is one vector per
searchable field, so pick the one you mean:

```powershell
psql "postgresql://tango@localhost:5432/tango" -c @"
SELECT id, title, ts_rank(title_fts, websearch_to_tsquery('english', 'YOUR QUERY')) AS rank
FROM videos
WHERE title_fts @@ websearch_to_tsquery('english', 'YOUR QUERY')
ORDER BY rank DESC
LIMIT 20;
"@
```

The single weighted `fts` column is gone as of migration `0018`; there is no
column that mixes the fields together any more.

**Larger harvests:** raise `--limit`, but expect roughly 10-15 seconds per video
and plan for it. Extraction is strictly sequential, and each video is a separate
yt-dlp subprocess. A 500-video channel is a multi-hour serial run, and one
failing video does not stop the rest.
