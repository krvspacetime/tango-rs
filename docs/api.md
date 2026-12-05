# The HTTP API

`tango-api` is a read-only HTTP view of the database `tango-rs` writes. It has
no credentials of its own and no write path: whatever the CLI harvested, this
serves.

```powershell
cargo run                          # 127.0.0.1:3000
cargo run -- migrate               # apply pending schema migrations
cargo run -- migrate --status      # list migrations, applied or pending
curl "http://127.0.0.1:3000/search?q=spider+web"
```

|                               |                                                                                                      |
| ----------------------------- | ---------------------------------------------------------------------------------------------------- |
| `GET /videos`                 | `page`, `page_size`, `sort_by`, `desc`, `channel_id`, `has_transcript`, `has_chapters`                 |
| `GET /videos/{id}`            |                                                                                                      |
| `GET /channels`               | `page`, `page_size`, `sort_by`, `desc`                                                               |
| `GET /channels/{id}`          | accepts a `UC…` id or an `@handle`                                                                   |
| `GET /channels/{id}/stats`    | harvest progress: video count, transcripts stored, chapters stored, still pending                     |
| `GET /playlists`              | `page`, `page_size`, `sort_by`, `desc`, `channel_id`                                                 |
| `GET /playlists/{id}`         |                                                                                                      |
| `GET /playlists/{id}/videos`  | in playlist order, not sortable                                                                      |
| `GET /search`                 | `q`, `page`, `page_size`, `in`, `substring`, `channel`, `sort_by`, `desc`, `no_fuzzy`, `text_config` |
| `GET /transcripts/search` | `query` or `q`, `page`, `page_size`, `video_id`, `lang`, `source`, `sort_by`, `require_all`, `exact` |
| `GET /transcripts/search/video/{id}` | `query` or `q`, `lang`, `source` |
| `GET /videos/{id}/transcript` | the whole deduplicated body                                                                          |
| `GET /videos/{id}/chapters`   | `page`, `page_size`; one page of stored chapters, in playback order                                  |

## Search

Searches videos and playlists by their **metadata** — title, description and
tags. It calls the same function `tango-rs search` calls, with the same
parameters, so a result ranks identically in both — a request answered here and
the same request answered by the CLI are one query, not two implementations of
one.

**Transcripts are not searched here.** They have their own endpoint,
[`GET /transcripts/search`](#get-transcriptssearch), because they are a separate
body of text that answers a different question — _where was this said_ — and
because whether a video was findable by what was said in it used to depend on
which videos happened to have been fetched. `in=transcript` is refused like any
other unknown field.

```powershell
curl "http://127.0.0.1:3000/search?q=spider+web"
curl "http://127.0.0.1:3000/search?q=spider&in=title,description"
curl "http://127.0.0.1:3000/search?q=web+slingin&substring=true&in=description"
curl "http://127.0.0.1:3000/search?q=spider&sort_by=published_at"
curl "http://127.0.0.1:3000/search?q=spider&sort_by=published_at&desc=false"
curl "http://127.0.0.1:3000/search?q=spider&channel=UCHnyfMqiRRG1u-2MsSQLbXA&page=2"
```

| Parameter           | Default                  | Notes                                                                   |
| ------------------- | ------------------------ | ----------------------------------------------------------------------- |
| `q`                 | —                        | Required. `"quoted phrases"`, `OR`, and `-negation`. 3–100 characters   |
| `in`                | `title,description,tags` | Comma separated. Which metadata may match. `transcript` is not accepted |
| `substring`         | `false`                  | Literal matching over `in`, skipping the text index                     |
| `sort_by`           | `relevance`              | `relevance`, `published_at`, `title`                                    |
| `desc`              | `true`                   | Descending. Meaningless for `relevance`                                 |
| `channel`           | —                        | A `UC…` id                                                              |
| `no_fuzzy`          | `false`                  | Drop the typo-tolerant tier                                             |
| `text_config`       | `english`                | Advisory — see below                                                    |
| `page`, `page_size` | `1`, `24`                |                                                                         |

### Sorting

`sort_by` takes three keys. **`relevance` is the default and is not a plain score
sort** — it is the tier ordering described below: a title match above a fuzzy
title match.

Sorting by `published_at` or `title` **discards the tier ordering entirely**. That
is what the request means — "the newest of whatever matched" rather than "the
newest good match" — so a description-only hit can outrank a title match when you
ask for it. `desc` has no effect on `relevance`, which is always best-first.

`score` is deliberately not a key: `ts_rank` is not comparable across tiers, which
is the reason the tiers exist.

The response echoes what was applied, because a client cannot tell from the rows
that the tier ordering was discarded:

```json
{ "results": [ ... ], "total": 41, "order": { "sort_by": "published_at", "desc": true } }
```

An unknown key is a `400` naming the accepted ones, the same as an unknown
field.

### What a hit looks like

```json
{
  "id": "wt4p2oalmRY",
  "channel_id": "UCHnyfMqiRRG1u-2MsSQLbXA",
  "title": "Is spider web really stronger than steel?",
  "score": 0.993,
  "match_tier": 2,
  "matched_by": "fts",
  "matched_field": "title",
  "snippet": "Is »spider« »web« really stronger than steel",
  "start_ms": null,
  "url": "https://www.youtube.com/watch?v=wt4p2oalmRY"
}
```

Three fields describe the match, and a client that wants to explain a result to
a person needs all three:

- **`matched_by`** — how: `fts`, `fuzzy` or `substring`.
- **`matched_field`** — where: `title`, `description` or `tags`.
  Null only for a fuzzy hit, which only ever looks at titles.
- **`match_tier`** — how strong: `2` full text, `1` fuzzy title. `0` was a
  transcript hit; it is no longer produced, and the numbering is deliberately
  unchanged so stored values and clients comparing against it keep working.

They are separate because they answer separate questions. A description-only hit
is a weaker finding than a title hit about the same words, which is why the
field orders ahead of the score, and why a video whose title and description
both match is one result reporting its title.

`start_ms` is still on the response and is now always `null`, for the same
compatibility reason. Click-to-seek moved to `/transcripts/search`, where every
row is a moment and the position is the point rather than an occasional extra.

### `total` is exact

The response carries `total`, `total_pages` and `has_more`. The total comes from
`search_content_count()`, which counts the same `search_all_hits()` the page is
drawn from — the same query by construction, so the two cannot drift apart.

## Things worth knowing before you build on it

**A video never appears twice in one result set.** Each weaker tier suppresses
itself against every stronger one. That was true for transcripts from the start
and for the fuzzy tier against descriptions and tags — but _not_ against a title
full-text match, which made `?in=title` return each matching video twice:
`Spider-Man` tokenises to both `spider-man` and `spider`, so most titles that
matched by full text also matched by trigram. On a corpus of 8,748 videos,
`?q=spider&in=title` returned 78 rows for 41 distinct videos. Fixed in migration 0019.

**`in` refuses a field it does not know.** A misspelled field is a `400` with
the valid list, not a silently narrower search — a narrower search that finds
nothing is indistinguishable from a query with no matches. `desc` and `tag` are
accepted spellings; `transcript` and `transcripts` are not, and are refused like
any other unknown field rather than ignored.

**Transcripts left this endpoint in migration 0020.** `in=transcript` used to
select a tier that searched `video_transcript_documents`, which made two things
true that should not have been. Whether a query could find a video by what was
_said_ in it depended on which videos happened to have been fetched — 40 of
8,748 on the dev corpus — so the same query returned different results as
fetching progressed. And it ranked its seek position differently from
`/transcripts/search`, so the two endpoints could point the same video at two
different moments. `/transcripts/search` is now the only thing that searches a
transcript; the query behind it is `search_transcripts()` in the database rather
than a string built per request.

What that costs: `?q=root+canal` returns five videos on the dev corpus and all
five are findable _only_ in their transcripts, so `/search` now returns nothing
for it. They are still one request away —
`/transcripts/search?q=root+canal` — which is the point of the split.

**Unknown query parameters are a `400`, not silence.** `?q=spider&sor_by=published_at`
is rejected naming both the parameter you sent and the ones that exist, rather
than quietly searching titles — which is what an unknown `in` field or an
unknown `sort_by` key has always done. A mistyped number names itself too
(`page: invalid digit found in string`), because serde_urlencoded's own message
does not say which parameter it was reading.

Every query parameter on every endpoint is `deny_unknown_fields`. The trade is
that a client sending a parameter a _newer_ server added gets a 400 from an older
one; for a read-only API with one client that is worth it, and a version prefix
in the path would be the answer if that changed.

**`text_config` is advisory.** The generated tsvector columns are built at
`'english'`, so a different configuration changes how the query parses and not
what is stored. It does not reindex anything.

**`captions_available` is a real boolean for everything harvested after
migration 0013.** A video nothing has ever looked at is still `null`, and it
must stay that way: `null` means unknown and `false` means definitely none, and
a planner that reads `null` as `false` skips videos that have captions.

**`subtitle_availability` is not exposed.** It holds signed `timedtext` URLs,
and publishing those hands a working credential to anyone who can read the API.
`captions_available` is the fact worth having.

**`transcript_status` is free text.** Written as `pending`, `fetched`,
`no_transcript` or `failed`, with no CHECK constraint. Treat an unrecognised
value as unknown.

**`chapters_status` is the same kind of free text.** Written as `pending`,
`fetched`, `no_chapters` or `failed`. `pending` means never checked, and it is
what a v3 harvest leaves behind: the Data API cannot see chapters at all, so a
v3-only corpus reports every video as pending until `tango-rs chapters` runs.

**`fully_harvested: false` means the video list may be partial** — the last run
stopped before the end of the channel. `last_full_sync_at` is the raw column.

**A playlist is not sortable.** `GET /playlists/{id}/videos` returns the
uploader's order and does not take `sort_by`. A playlist has exactly one
meaningful order, and offering a sort would let a caller destroy the only thing
that makes it a playlist rather than a set.

**A search across a large transcript corpus is not instant.** Requests time out
at 30 seconds rather than holding a connection open indefinitely.

### `GET /transcripts/search`

Every row is one cue, and every cue is searchable. Three fields say why a row is
where it is, and `sort_by=rank` (the default) reads them in this order:

- **`matched_terms`** — how many of the query's terms this cue contains, stopwords
  excluded. A cue that satisfies two of three terms is a better answer than one that
  satisfies one, which a single float cannot say.
- **`context_matches`** — how many matching cues sit within ±300 seconds of this one,
  in the same video and track. This is the discussion signal: a passage in the middle
  of a conversation about the term outranks the same term dropped into an unrelated
  aside, and — unlike `rank` — a speaker repeating the word cannot inflate it.

  The window is five minutes, and the width is the point. At ±30 s it nearly did
  not discriminate: each video's window peaked at 2 while some videos had 18
  matching cues, so most rows scored 1 and this tie-break was close to arbitrary.
  At ±300 s the top of the range appears — a handful of passages in a two-hour
  podcast carry ten or more mentions, which is what "this segment is about the
  term" looks like in this corpus. Thirty seconds was measuring whether the
  *speaker* said it twice in one breath, a thing the utterance merge already
  removed from the stored rows.
- **`rank`** — cover density from `ts_rank_cd`: how tightly the matched terms sit
  together. Kept, but the lowest of the three. For a single-term query it is little
  more than how often the speaker said the word, which is why it no longer leads:
  `?q=racing` used to open on _"race, race, race, race"_, because the speaker
  stuttered the word four times.

They are separate because one float cannot carry the distinction. `dark root basin`
returned 165 cues, none of which contained "basin" and none of which contained both
"dark" and "root", so every row satisfied exactly one term and every row scored an
identical `1e-20` — the old ordering was arbitrary, and a caller could not tell from
the response that a one-of-three match had been returned at all. Reading
`matched_terms` answers the question the score could not.

`require_all` (default `false`) requires the video's transcript to contain every
term — **anywhere in it**, not in one utterance. This changed in migration 0023 and
the change matters: a cue is a snippet of a sentence, so `dark root basin` used to
return 0 cues while every video contained those words spread across several. The
test is now made against the deduplicated transcript body and the cue scan stays
any-term, so a qualifying video returns its cues with `matched_terms` saying how much
of the query each one holds. There is deliberately no fallback to any-term — if no
video satisfies it, the answer is 0 cues rather than the whole loose set.

`exact` (default `false`) requires the query's words literally and adjacently. The
stored index is stemmed, so `racing` is otherwise satisfied by `race` and `races`;
with `exact=true` the literal phrase is required as well, and the snippet is
headlined against that literal phrase rather than the stemmed one, so it highlights
the term that was actually asked for. On the sample, `?q=racing` returns 121 cues and
`?q=racing&exact=true` returns 53. A query of pure stopwords (`?q=the`) still
returns nothing, because the stemmed index that drives the scan has no term to
start from.

### `GET /transcripts/search/video/{id}`

Every matching cue in one video, for the "N more matches in this video" row below a
result. Not paginated — it returns one video's matching cues — and it takes the
same `query`, `lang` and `source` parameters the list endpoint takes.

```json
[
  {
    "cue_index": 112, "start_ms": 806079, "end_ms": 818710,
    "content": "That's crazy. 2017, three years before the dark times...",
    "snippet": "three years before the »dark« times of uh postco uh they set a goal",
    "matched_terms": 1, "moment": 1,
    "url": "https://www.youtube.com/watch?v=vfC-2HiPQcQ&t=806s"
  }
]
```

`moment` is a running number over the video: cues more than ten seconds apart begin
a new one, so the rolling repeats that cluster around a single mention share a
number and can be grouped by the caller without recomputing the gap. `video_id` on
the list endpoint already returns a video's matching cues; this adds the moment
numbering and a page size that is one video's worth rather than the caller's.

Responses are capped at 200 cues.

`snippet` is built from the query that decided the match, so it always contains the
highlighted term. Headlined against the all-term query it did not: `ts_headline`
looks for a fragment holding every term, finds none in a one-of-three cue, and falls
back to the opening words — which is how a cue containing "root" came back with a
snippet that did not.

One thing is deliberately _not_ stripped: YouTube's `[ __ ]` redaction marker, which
stands in for a censored expletive. A caption reads `when you [ __ ] with us like
this`; the marker is kept in both `content` and `snippet`, so the censored word
does not silently disappear and run the words around it together. The snippet reads
`when you [ __ ] with us like this, I'm not »rooting« for you`.

Cues are stored as quotable utterances, not caption lines. Two things happen on
the way in. YouTube's captions roll — each cue restates the whole of the one
before it and appends the words just spoken — so the raw rows put every phrase in
the transcript two or three times over, at two or three positions; the repetition
is merged out. What remains is still a stream of six-word fragments cut wherever
the rolling window happened to end, so consecutive cues are then joined into
utterances of about sixteen words, cut at a sentence end, a twenty-four word cap,
a fifteen second cap, or a silence over 2.5 seconds.

On the 40-video sample that took 193,495 raw rows to 33,938 stored ones, with a
median length of sixteen words rather than six. A result is now something you can
read: `?q=racing` returns _"But even before pod racing, like speeder bikes were
thick, dude."_ rather than _"race."_.

Spans are exact rather than invented: an utterance runs from the first cue's
`start_ms` to the last one's `end_ms`, so `url` seeks to the words and stopping
there ends when the speaker did.

Re-fetch transcripts to apply this to rows already stored
(`tango-rs transcript <channel> --limit N`, without `--skip-existing`).

One known cost: where a sentence ends in the middle of a caption line, the words
after the period cannot be moved to the next utterance without splitting inside a
cue, which needs the per-word timestamps the parser does not keep. So an utterance
can still open on the tail of the sentence before it.

## Chapters

`GET /videos/{id}/chapters` returns one page of a video's stored chapters, in
playback order:

```json
{
  "video_id": "dQw4w9WgXcQ",
  "video_title": "Example",
  "status": "fetched",
  "total": 2,
  "page": 1,
  "page_size": 200,
  "pages": 1,
  "count": 2,
  "chapters": [
    { "index": 0, "start_ms": 0, "end_ms": 12500, "start_seconds": 0, "title": "Intro", "url": "...&t=0s" },
    { "index": 1, "start_ms": 12500, "end_ms": 145250, "start_seconds": 12, "title": "Setup", "url": "...&t=12s" }
  ]
}
```

`page` is one-based and defaults to 1; `page_size` defaults to 200 and is capped
at 500. `total` is the number of chapters stored for the video, `pages` is the
page count at that `page_size`, and `count` is the number on this page. A page
past the end is a `200` with `count: 0` and an empty `chapters` array, not a
404: the video and its list still exist.

Three answers are deliberately distinct:

| Situation | Response |
| --- | --- |
| No such video | `404 no video with id ...` |
| Video exists, chapters never checked (`status = pending`) | `404 no chapters stored ... run \`tango-rs chapters --id ...\`` |
| Video exists, checked and has none (`status = no_chapters`) | `200` with `count: 0` and an empty `chapters` array |
| Video exists, the last attempt failed (`status = failed`) | `200` with `status: "failed"` and an empty array |

A `failed` attempt is a 200 rather than a 404 because the caller needs to see
that something was tried; a 404 would look like a missing video.

`GET /videos` also takes `has_chapters=true|false`, matched on the chapter rows
rather than on the status, so `false` covers both `no_chapters` and `failed`.

`start_seconds` and `url` are derived from `start_ms` on the way out; they are
not stored, so they cannot drift from it.

## Configuration

| Variable        | Default          | Notes                                                      |
| --------------- | ---------------- | ---------------------------------------------------------- |
| `PORT`          | `3000`           |                                                            |
| `HOST`          | `127.0.0.1`      |                                                            |
| `DB_URL`        | -                | The whole connection string, exactly as the CLI reads it   |
| `TANGO_PROFILE` | —                | Reads `DB_URL_<PROFILE>`, the CLI's `--profile` convention |
| `RUST_LOG`      | `tango_api=info` |                                                            |

No `.env` of its own is needed: both tools walk up from the working directory
for the project's, so one file configures both. Every setting can equally come
from the real environment.

## Your own endpoints

`tango-api` is also a library. A project with its own endpoints depends on the
crate, merges its routes into `tango_api::router()`, and shares the
configuration walk, the pool, the `{"error": "..."}` envelope, and the
query-string extractor with the stock handlers - no handler gets copied, so
none of them drift.

The router is generic over the project's state: the project wraps
`tango_api::AppState` in its own state type and implements one `FromRef`, which
lets the stock handlers keep extracting `State<Arc<AppState>>` while project
handlers extract their own fields. The compiled example is
[`tango-api/examples/custom_api.rs`](../tango-api/examples/custom_api.rs) and
the workflow around it is in
[Using tango-rs in another project](../README.md#using-tango-rs-in-another-project).
