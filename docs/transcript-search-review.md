# Transcript search: current state, measured problems, and open decisions

Written to hand to someone who has built transcript search before. Everything
here is measured against the live database unless it says "believed". No
speculation is presented as fact; where I am guessing, it says so.

The short version of what we want from you: **§6, §7 and §10.** The rest is
context so you don't have to go read the codebase to evaluate those.

---

## 1. The ask in one paragraph

We store YouTube captions as one row per cue in Postgres and serve cue-level
full-text search over them. Three things are wrong with it, in order of how much
they hurt: (a) a stored cue is a *fragment of a rolling caption*, not a
self-contained sentence, so a search result is frequently unreadable out of
context — §6; (b) ranking is carried by `ts_rank_cd`, which I have measured to be
degenerate for single-term queries — §7; (c) one discussion of a topic comes back
as a dozen near-identical rows, because the unit of result is the cue rather than
the moment — §8. We think the fix is passage-level clustering, and we would
especially value your view on whether the *storage* decision in §6.2 is the real
mistake.

---

## 2. System shape

- **tango-core** — library: harvesting, caption fetch/parse, migrations, search
  SQL functions.
- **tango-rs** — CLI: harvest channels/playlists, fetch transcripts into the DB,
  `search` command.
- **tango-api** — axum HTTP service reading the same Postgres.
- **Postgres is the only search engine.** No Elasticsearch, no external service.
  Full-text is `tsvector` + GIN; the only fuzzy facility is `pg_trgm` on titles.

Roughly 8,700 harvested videos, 40 of which have transcripts (§4).

## 3. There are two transcript search implementations, and they disagree

This is worth knowing before you change anything, because "the" transcript
search is ambiguous.

| | **A. `GET /transcripts/search`** | **B. `GET /search`, `tango-rs search`** |
| --- | --- | --- |
| Granularity | one row per matching cue | one row per video, tiers |
| Implementation | SQL string built in Rust, sent per request | SQL functions installed by migrations |
| Entry point | `tango-api/src/services/transcripts.rs:44` | `search_content` / `search_all_hits` / `search_content_count` |
| Which cue is "best" | `matched_terms DESC, rank DESC, start_ms ASC` | `ORDER BY (c.tsv @@ v_query) DESC, c.start_ms ASC` |
| API-level post-processing | none | tier dedup inside `search_all_hits` |

**A is plain SQL, no RPC.** `query_all_raw` against
`public.video_transcripts JOIN public.videos`; the service builds the statement
with `format!`, binds every value as `$1…$n`, and interpolates only a sort column
name from a closed enum. Rows are mapped 1:1 into the response struct; the only
value computed in Rust is the seek URL. Page and `count(*)` are issued
concurrently with `tokio::join!`.

**B is the RPC path** — the functions live in migrations
`tango-core/src/migration/m20260101_0011_search_transcripts.rs`,
`…_0012_transcript_seek_position.rs`, `…_0014_search_count.rs`,
`…_0018_search_fields.rs`. It picks one `start_ms` per video with
`ORDER BY (c.tsv @@ v_query) DESC, c.start_ms ASC` — i.e. prefer a cue holding
every term, else the earliest.

So "prefer the cue that matched everything" exists in B and a different rule
exists in A, and neither consults the other. Making B delegate to A's logic (or
to whatever replaces it) is an open question — §10.3.

## 4. Data model

`public.video_transcripts`, live definition:

```
video_id    text        not null
lang        text        not null
source      text        not null      -- CHECK (source = ANY ('manual','auto'))
cue_index   integer     not null      -- PRIMARY KEY (video_id, lang, source, cue_index)
start_ms    integer     not null      -- CHECK (start_ms >= 0)
end_ms      integer     not null      -- CHECK (end_ms >= start_ms)
content     text        not null
tsv         tsvector    GENERATED ALWAYS AS (to_tsvector('english', content)) STORED
updated_at  timestamptz not null

GIN  (tsv)
btree (video_id, lang, source, start_ms)
FK   video_id -> videos(id) ON DELETE CASCADE
```

Two consequences that constrain any solution:

- **`tsv` is generated `STORED` at `'english'`.** Changing the text search
  configuration means a migration that rewrites every row, not a config change.
  If you want per-language stemming, stopwords, or a phrase index, that is a
  migration plus a full re-index, and we would want your view on whether it is
  worth it.
- **`cue_index` is the primary key**, so any change to how cues are numbered is a
  full rewrite of the table. The numbering is currently contiguous per video
  (§5).

`public.video_transcript_documents` holds one row per
`(video_id, lang, source)` with `body` = the whole transcript deduplicated into
prose, plus its own `tsv`. This is what B searches; A never touches it. Mean body
length is 14,521 words, i.e. these are 1–3 hour podcast episodes.

## 5. The source data: YouTube's rolling captions

This is the part that surprised us, and it drives §6.

YouTube's auto-captions do not emit one event per utterance. Each event restates
the whole of the previous one and appends the words just spoken. Real rows from
`dP0QL4J2ghM`, before we fixed this:

```
107200-107200  "Dragons Dogma. Dogma is sliding. Dark, dude. Woo!"
107200-109900  "Dragma Dogma. Dogma is sliding. Dark, dude. Woo!"
107200-109910  "Dogma is sliding. Dark, dude. Woo!"        <- nothing new, 10ms
107200-112060  "Dogma is sliding. Dark, dude. Woo! Holy hell."
109910-112070  "Dark, dude. Woo! Holy hell."              <- nothing new
112070-114300  "Dark, dude. Woo! Holy hell. Avenge, oh!"
```

Measured on the 40-video sample before the fix: of 193,495 stored cues,
**97,551 began with the entire text of the cue before them** and 2,331 were exact
duplicates. The wholly-repeated cues span ten milliseconds, so they carry no
timing information at all. Search for a phrase therefore returned the same moment
two or three times at two or three positions.

`dedup.rs` (`tango-core/src/transcript/dedup.rs`) now merges the overlap out of
the per-cue rows: each cue keeps only the words its predecessor had not already
said and spans from where that predecessor ended. After re-fetching all 40
transcripts: **97,433 rows (−49.6%)**, exact duplicates 2,331 → 304, rolling
prefix rows 97,551 → 157. The 304 that remain are genuine repetition of speech
(e.g. a phrase said twice at different moments), not caption artifacts — I spot
checked them and would want that claim re-verified at scale.

The body in `video_transcript_documents` was always deduplicated; only the cue
rows were not. The header comment in `dedup.rs` records why that used to be
deliberate ("keep the repetition so a match maps to an exact `start_ms`") and why
that reasoning was wrong (the repeated cues have no timing information).

### 5.1 The dedup is a port, and the reference has since found a bug in it

`dedup.rs` is a Rust port of `yt_subs/cleaner/dedup.py` in
<https://github.com/krvspacetime/yt-subs>. That project fixed a bug in its own
matcher after we ported it, and we inherited it: a word that sanitizes to nothing
(`...`, `--`, or YouTube's `[ __ ]` redaction, whose three tokens are all empty)
compared equal to any other such word, so two *unrelated* cues sharing a leading
empty key matched wholesale and one was silently deleted — `["... one two",
"-- one two"]` deduplicated to `"one two"`.

Fixed in `3a0941a` by requiring both sides of a matched pair to be non-empty.
On this corpus it recovered **1,322 cues** that were not restatements and
preserved **2,509** `[ __ ]` markers the old matcher had stripped out
(redaction-bearing cues: 1,330 → 3,839; total cues 97,433 → 98,755). If you are
reviewing the matcher, that test suite is the reference.

Two things that project does **not** have, which is why §6 and §8 have no
precedent there: its `clean_cues()` returns a single plain-text string and it
never keeps per-cue rows, timestamps, or an index. Its deduplication is for
producing readable prose — the equivalent of our `video_transcript_documents`
body, which we already had. The cue-level deduplication in §5, and therefore all
of the search design in §6–§8, is ours alone.

Worth knowing if we ever add caption formats: their suite documents a hazard for
cue-level dedup. Their `srv2` format emits word-by-word elements, and their test
`test_srv2_keeps_repeated_words_inside_a_line` exists because reading each
element as its own cue yields single-word blocks — and deduplicating those against
the running tail "deletes every genuine repetition". YouTube VTT is line-based,
so we are safe today; a word-per-cue format would not be.

## 6. The consequence nobody designed for: a cue is a delta, not a sentence

After deduplication, **a stored cue is only the words new since the previous
cue.** Real rows, `-ds7oPer7tw`:

```
139 | 292000-294310 | "Yeah. Yeah. And it just felt so nice. It"
140 | 294320-296950 | "felt so good. There's more than just pod"
141 | 296960-298870 | "racing. Obviously, the pod racing is the"
142 | 298880-301909 | "main event to me because uh you know,"
143 | 301919-304390 | "Lucas Film loves to forget that it even"
144 | 304400-304790 | "exists."
```

Cue 140 begins mid-sentence; the word "It" that it continues is in cue 139. Cue
141 — the one a search for "racing" returns — starts with the matched word and
stops mid-clause.

This is the direct trade we made: dedup removed the triplication and halved
storage, at the cost of rows that no longer stand alone. Mean cue length fell
from 8.74 words to **5.99 words / 30.4 characters**, mean cue duration 2.16s
(median 1.99s). Note that even the *pre*-dedup rows were short — 8.74 words is
not a sentence either, because YouTube's rolling window is only a few seconds
wide. **So this problem predates our change; dedup just made it starker.**

### 6.1 What the search results look like because of this

`?q=racing` returns `total: 131`, 24 per page, and 13 of those 24 rows come from
one video. Sample of what a user actually reads:

```
"race."
"got to do the pod race with Sebulba's"
"of racing games is that like you lose,"
"racing. Obviously, the pod racing is the"
```

### 6.2 The storage decision we want reviewed

We have not decided between:

- **(a) keep the delta** (current) — one row per thing said, minimal storage, but
  a row is meaningless alone and every consumer must reassemble context.
- **(b) store overlapping context per cue** — each row carries ±N words of
  neighbour text, so a row is self-contained. Roughly doubles storage
  (97k rows → ~190k, still trivial in absolute terms) and reintroduces a
  *controlled* amount of repetition, which is the thing we just removed. Ranking
  would then count a term that appears in the context window rather than in what
  was actually said at that moment.
- **(c) keep deltas, build passages at query time** — rows stay minimal; the
  search groups consecutive cues into passages and returns a passage, not a cue.

My leaning is (c), then (b) only if passage assembly turns out to be too
expensive. **I would like your opinion on (b) vs (c)**, in particular whether
storing ±N words of context per row is a well-trodden design or whether it
causes ranking problems that are hard to see.

## 7. Ranking: what `ts_rank_cd` actually does here

Current ordering is `matched_terms DESC, rank DESC, start_ms ASC`, where
`matched_terms` counts query lexemes the cue satisfies and `rank` is
`ts_rank_cd(t.tsv, match_expr)`.

`matched_terms` exists because of the bug in §9: ranking used to be
`ts_rank(t.tsv, websearch_to_tsquery(...))` — scored against the *all-term*
query. On a corpus where no cue holds every term, every row scored an identical
`1e-20` and the order was arbitrary.

`ts_rank_cd` was then chosen over `ts_rank` on the reasoning that cover density
could break ties. **Measured, it cannot** (for single-term queries):

| text | query | `ts_rank_cd` |
| --- | --- | --- |
| `one race here` | `race` | 0.1 |
| `race race` | `race` | 0.2 |
| `race a a a a a a a a a a race` (11 apart) | `race` | 0.2 |
| `race a a a … race` (23 apart) | `race` | 0.2 |
| `race race race race` | `race` | 0.4 |
| `race` ×10 | `race` | 1.0 |
| `we love racing` | `racing` | 0.1 |
| `we love race` | `racing` | 0.1 |
| `we love races` | `racing` | 0.1 |

So for a single-term query the score is **0.1 × number of occurrences, with
spacing ignored**. Consequences:

- **Unbounded.** Ten repeats = 1.0. Not comparable across queries, not an absolute
  confidence.
- **Exact and stem matches tie.** `racing` / `race` / `races` are indistinguishable
  (English stemming collapses them to `rac`).
- **It ranks emphasis, not relevance.** Your top hit for "racing" is
  `"you're just like race, race, race, race."` — first because the speaker
  stuttered the word four times.

For multi-term queries cover density *is* real: `dark & root` once each scores
0.1 when adjacent and 0.0125 with seven words between.

**Questions for you.** Is there anything in Postgres that ranks a single-term
match by anything other than occurrence count? And is "how many times did the
speaker say it" a signal you would keep as a tie-break, or is it noise dressed
as precision? We currently lean toward dropping `rank` from the ordering
entirely once passages exist (§8), because a passage has a better integer signal:
how many matches fall inside a 30-second window.

## 8. The unit of result: cue versus passage

Today's endpoint returns every matching cue, so one discussion of a topic is a
dozen rows and `total` counts cues, not moments. The proposal:

- Group consecutive matching cues into **clusters** — e.g. matches within ~30s of
  each other are one cluster; a gap larger than that starts a new one.
- Expand each cluster by ~2 cues of context on each side (§6 says we need this).
- Merge clusters that overlap after expansion.
- Return one row per cluster: passage text, `start_ms`/`end_ms` of the passage,
  the number of matching cues inside it, highlighted snippet, seek URL.
- `total` then means clusters, not cues — a caller-visible semantic change.

Believed, not measured: for "racing" this would turn 13 cue rows from one video
into roughly 4–6 passages.

**Questions.** Is time-gap clustering the right primitive, or should clusters be
built on sentence boundaries / speaker turns / punctuation? And what gap — 15s,
30s, 60s? Our cues are ~2s and ~6 words, so a 30s cluster is ~15 cues and roughly
90 words, which may be the right size for a quotable result but is a guess.

## 9. Snippets: the bug that was fixed

`ts_headline` was called with the **all-term** query rather than the query that
decided the match. `ts_headline` looks for a fragment holding every term; a
one-of-three cue has none, so it fell back to the opening words. That is how a
cue containing `root` came back with a snippet that did not contain `root`.

Fixed by headlining against `match_expr`. Snippets now always carry their
highlight, verified against `dark root basin`. Options are
`StartSel=», StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2,
FragmentDelimiter= … `, and `ts_headline` operates on a single cue — for a
passage, `ts_headline` on the assembled passage text should just work, which is
one more argument for §8.

## 10. Open decisions

1. **Cue storage** — §6.2: (a) deltas, (b) self-contained rows with ±N words,
   (c) query-time passages. This is the decision everything else depends on.
2. **Result unit and ranking** — §7, §8: cluster into passages, rank by
   match-count-in-window, and drop `ts_rank_cd`?
3. **Unify the two implementations** — §3. Should `search_all_hits()`'s transcript
   tier call the same query as `/transcripts/search`, so "which cue is best" is
   defined once? Note B's function bodies live in migrations, which makes editing
   them an unusual workflow.
4. **Evaluation.** We have no labelled set and no way to say whether a change
   made results better. Do you have a standard approach for transcript search
   specifically — hand-labelled queries, graded relevance, MRR/nDCG, or something
   simpler like "did the top result contain the phrase a human cared about"? This
   is the part I am most stuck on: we are tuning on one channel of gaming
   podcasts, 40 videos, with no ground truth.
5. **Multi-term behaviour** — `require_all` defaults to off ("any term in the
   same cue"). A cue is ~6 words, so requiring all terms in one cue returns almost
   nothing (`dark root` → 0 of 170 hits, because no cue holds both). With
   passages this becomes a much more reasonable question; do you keep `require_all`
   at all, or would you always widen to a passage window and rank within it?
6. **Text config** — §4: `'english'` is baked into the stored tsvector. Worth
   changing? Only if we expect non-English captions; the sample is 100% `en/auto`.

## 11. Constraints and gotchas for working in this repo

- **The database is Aiven-hosted and intermittently unreachable.** Observed:
  connection pool timeouts after 15s, and DNS failures (`os error 11002`) under
  load. A 500 from this API is often the network, not the query — check
  `api.err` before assuming a SQL bug. Retry loops are worth writing.
- **Never touch the instance on port 3000** — that is the developer's. Verify on
  3100 and stop it when done:
  `Start-Process .\target\debug\tango-api.exe -Environment @{PORT="3100"}`
- **`cargo build --bins` at the workspace root does NOT rebuild `tango-api`.**
  `tango-api` is a workspace member; its binary is only rebuilt by
  `cargo build -p tango-api`. This cost me a confusing detour where the API served
  stale results that looked like a failed fix.
- Full build ≈ 2.5 min. Tests are fast: 202 in `tango-core`, 11 in `tango-api`
  (`cargo test --workspace`).
- Every query parameter on every endpoint is `deny_unknown_fields`, so a typo is a
  400 naming the valid ones. Keep that property in mind if you add parameters.

## 12. Reproducing the measurements

Read the connection string from `.env` (`DB_URL=…`) and:

```powershell
# corpus shape
psql $DB_URL -c "\d public.video_transcripts"
psql $DB_URL -c "SELECT count(*), count(DISTINCT video_id),
                        round(avg(array_length(regexp_split_to_array(content,'\s+'),1)),2) AS words,
                        round(avg(end_ms-start_ms)) AS ms
                 FROM video_transcripts;"

# the rank degeneracy (§7)
psql $DB_URL -c "SELECT
  ts_rank_cd(to_tsvector('english','race race'), to_tsquery('english','race')) AS two_adjacent,
  ts_rank_cd(to_tsvector('english','race a a a a a a a a a a race'), to_tsquery('english','race')) AS two_far,
  ts_rank_cd(to_tsvector('english','racing'), to_tsquery('english','racing')) AS exact,
  ts_rank_cd(to_tsvector('english','races'),  to_tsquery('english','racing')) AS stem;"

# the old tie problem, on the current data: no cue holds both terms
psql $DB_URL -c "SELECT count(*) FROM video_transcripts
                 WHERE tsv @@ to_tsquery('english','dark & root');"

# re-derive the stored transcripts after changing the parser (dedup.rs)
cargo run -- transcript UCZrxXp1reP8E353rZsB3jaA --limit 40      # omit --skip-existing to refresh
```

Latest relevant commit: `4cce464` ("Stop repeating every captioned moment three
times"), which is the dedup + ranking + sort-key fix described above.

## 13. File map

**The endpoint (path A)**

| File | Why |
| --- | --- |
| `tango-api/src/services/transcripts.rs` | The whole query: match expression, `matched_terms`, `ts_rank_cd`, `ts_headline`, `ORDER BY`, page + count. Read this first. |
| `tango-api/src/models/transcripts.rs` | Request params and their defaults, `deny_unknown_fields`, `TranscriptCue` (incl. `rank`/`matched_terms` docs), `TranscriptSortBy::as_order_by`. |
| `tango-api/src/routes/search.rs` | Thin handlers; `/transcripts/search`, `/search`, `/videos/{id}/transcript`. |
| `tango-api/src/models/pagination.rs` | `validate()` rules and the response envelope. |
| `tango-api/src/services/mod.rs` | `paginated()` — page and count run concurrently. |

**Caption parsing and storage (the §5/§6 problem)**

| File | Why |
| --- | --- |
| `tango-core/src/transcript/dedup.rs` | `deduplicate_blocks` (body) and `deduplicate_cues` (rows), the overlap matcher, and 13 tests built from real rolling-caption rows. Start here for §6. |
| `tango-core/src/transcript/vtt.rs` | WebVTT parsing; `ParsedCue`. |
| `tango-core/src/transcript/runner.rs` | Fetch → parse → dedupe → store; where the dedup is wired in. |
| `tango-core/src/services/db.rs` | `save_transcript`; cue inserts are batched at 1,000 rows to stay under sqlx's 65,535 bind-parameter limit. |
| `tango-core/src/entities/transcript.rs` | Entity mapping for the cue table. |

**The other search path (path B)** — the cue-selection logic to reconcile with A

| File | Why |
| --- | --- |
| `tango-core/src/migration/m20260101_0011_search_transcripts.rs` | Adds the transcript tier to `search_content`/`search_all_hits`. |
| `tango-core/src/migration/m20260101_0012_transcript_seek_position.rs` | How `start_ms` is chosen: `ORDER BY (c.tsv @@ v_query) DESC, c.start_ms ASC`. |
| `tango-core/src/migration/m20260101_0018_search_fields.rs` | Latest change to those functions; the field-ordering work. |
| `tango-core/src/search.rs` | Rust-side models for the RPC path's results. |
| `tango-core/src/transcript_filter.rs` | How stored availability gates a fetch. |

**Schema**

| File | Why |
| --- | --- |
| `tango-core/src/migration/m20260101_000008_subtitle_availability_and_transcript_source.rs` | Creates `video_transcripts` and `video_transcript_documents` with the GIN indexes. |
| `tango-core/src/migration/m20260101_000007_transcript_cue_search.sql`-era files in `m20260101_000007_transcript_schema_reconciliation.rs` | Earlier reconciliation of the same tables. |

**Docs**

- `docs/api.md` — endpoint contract; the `/transcripts/search` section documents
  `matched_terms`, `require_all` and the deduplicated cue storage.
- `docs/commands.md` — the `transcript` command, and §"transcript hits" which
  documents path B's cue-picking rules.