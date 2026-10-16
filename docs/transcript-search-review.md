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
they hurt: (a) a stored row was a _fragment of a rolling caption_ rather than
something quotable, which we have since largely fixed by grouping cues into
utterances but not entirely — §6; (b) ranking is carried by `ts_rank_cd`, which I
have measured to be degenerate for single-term queries — §7; (c) one discussion of
a topic still comes back as several rows rather than one — §8. The questions we
would most value your view on are in §6.4 and §10: whether per-word timing is
worth capturing, and whether reconstructing sentences from ASR output is the right
goal at all.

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

## 3. One transcript search, and how it is reached

There used to be two implementations of this question. **There is now one.**

Migration 0020 removed the transcript tier from `search_all_hits` and added
`search_transcripts` / `count_transcripts`, so `/transcripts/search` calls those
and `/search` cannot reach a transcript at all. Three things motivated it, and
they are worth stating because two of them are properties of the _result_, not
of the code:

- Whether a query could find a video by what was said in it depended on which
  videos happened to have been fetched. On the dev corpus that is 40 of 8,748,
  so the same query returned different results as fetching progressed.
- The two endpoints disagreed about position. `search_all_hits` chose a seek
  offset with `ORDER BY (c.tsv @@ v_query) DESC, ts_rank(c.tsv, v_broad) DESC,
start_ms`; `/transcripts/search` ranked by `matched_terms DESC, rank DESC,
start_ms`. For a multi-term query those can point the same video at two
  different moments.
- `/transcripts/search` assembled that query as a `format!` in the service layer,
  which put the whole of transcript search in a string no test could reach.

What was given up: `?q=root+canal` returns five videos on the dev corpus and all
five are findable only in their transcripts, so `/search` now returns nothing for
it. They remain one request away.

What remains a genuine question for you: `search_all_hits` is still one function
reached through `search_content` for the page and `search_content_count` for the
total, and that duplication is deliberate but not free. Whether the transcript
side should follow the same shape — one `search_transcripts` and one
`count_transcripts` — it does; whether that is the right shape at all is §10.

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
transcripts: **98,755 rows (−49.0%)**, exact duplicates 2,331 → 304, rolling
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
compared equal to any other such word, so two _unrelated_ cues sharing a leading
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

## 6. The unit of result: caption line, delta, or utterance

This section changed shape while we were writing it, so read the history rather
than only the current state — the reasoning is most of the value here.

### 6.1 What YouTube actually sends

Auto-captions do not emit one event per utterance. Each event restates the whole
of the previous one and appends the words just spoken, and then repeats the
completed line as a ten-millisecond echo:

```
00:00:18.960 --> 00:00:21.429  Hello<00:00:19.199><c> and</c>…        ← live, word-timed
00:00:21.429 --> 00:00:21.439  Hello and welcome to the Easy Allies  ← 10ms echo
00:00:21.439 --> 00:00:25.189  Hello and welcome to the Easy Allies podcast<…>  ← restates
```

Measured on the 40-video sample before any fix: of 193,495 stored cues, **97,551
began with the entire text of the cue before them** and 2,331 were exact
duplicates. The echo cues carry no timing information at all, so the earlier
decision not to deduplicate the cue rows — "keep the repetition so a match maps to
an exact `start_ms`" — was reasoning about data that carried none.

### 6.2 We tried the other formats, and it made no difference

All four formats are available from the same signed URL (`fmt` is not covered by
the signature), measured on one hour-long episode:

| format         | payload | structure                     | cumulative  | per-word timing         |
| -------------- | ------- | ----------------------------- | ----------- | ----------------------- |
| **vtt** (ours) | 1.59 MB | live cue + 10ms echo per line | yes         | inline `<00:00:19.199>` |
| srv1           | 384 KB  | one clean line each           | no          | none                    |
| srv3           | 1.18 MB | one clean line each           | no          | none                    |
| json3          | 3.36 MB | one clean line each           | 15 of 4,885 | `tOffsetMs` per segment |

srv1 and srv3 are strictly better _shapes_ — clean, non-cumulative lines — and
json3 is the only format that is both non-cumulative and word-timed. **And it
does not matter**: our stored cue count for that episode is 4,899 against
json3's 4,885 usable lines, 0.3% apart. The deduplication already recovers the
granularity a format switch would have given us, and json3's lines are equally
fragmentary (`"decided to clean up my fridge one time,"`). The problem in §6.3 is
not a format problem.

### 6.3 The real problem: a caption line is not a thought

YouTube's caption line is about six words, cut wherever the rolling window
happened to end. After deduplication a stored cue was still a fragment:

```
139 | 292000-294310 | "Yeah. Yeah. And it just felt so nice. It"
140 | 294320-296950 | "felt so good. There's more than just pod"
141 | 296960-298870 | "racing. Obviously, the pod racing is the"
```

Cue 140 begins mid-sentence — the `It` it continues is in cue 139 — and cue 141,
the row a search for "racing" returned, starts with the matched word and stops
mid-clause. A reader cannot judge relevance from `"race."`.

### 6.4 What we did about it

Consecutive cues are now joined into utterances, cut at the first of: a sentence
end, twenty-four words, fifteen seconds, or a silence over 2.5 seconds. A minimum
of ten words before a sentence end may cut, so that the orphan left by a cut is
absorbed into the sentence it actually starts instead of being stored alone.

On the sample: **193,495 raw rows → 33,938 stored**, median length 16 words
rather than 6, median duration 5.75s, and only 157 rows (0.5%) shorter than five
words. `?q=racing` now returns _"But even before pod racing, like speeder bikes
were thick, dude."_

Spans are exact, not interpolated — an utterance runs from the first cue's
`start_ms` to the last one's `end_ms`.

**The remaining defect, which needs your input.** Where a sentence ends _inside_ a
caption line, the words after the period cannot be moved into the next utterance
without splitting a cue in two, and splitting needs the time of the word after the
period. So an utterance can still open on the tail of the previous sentence:
`"racing. Obviously, the pod racing is the main event to me…"`.

**That time is available and we are throwing it away.** YouTube embeds it in the
VTT we already download (`Hello<00:00:19.199><c> and</c>` — one timestamp per
word), and our `strip_inline_markup` deletes it along with the `<c>` tags, because
`<00:00:19.199>` matches the same "strip anything in angle brackets" rule. json3
carries the same data structurally as `tOffsetMs` per segment.

So the questions for you are:

- **Is word-level timing worth capturing?** It would let us cut cues exactly at
  sentence boundaries, give an exact seek position for a _matched phrase_ rather
  than the start of the utterance containing it, and is the natural unit for
  assembling passages. The cost is a schema change (an `int4[]` of word starts per
  row, or a sidecar table) rather than a parser change.
- **Or is sentence-boundary cutting simply the wrong goal?** A caption stream has
  no real sentence structure — ASR output is a stream of clauses. Perhaps the
  answer is to stop trying to reconstruct sentences and accept fixed-length
  passages of ~15 words as the unit, which is what we have now.

## 7. Ranking: what `ts_rank_cd` actually does here

The ordering was `matched_terms DESC, rank DESC, start_ms ASC`, where
`matched_terms` counts query lexemes the cue satisfies and `rank` is
`ts_rank_cd(t.tsv, match_expr)`.

`matched_terms` exists because of the bug in §9: ranking used to be
`ts_rank(t.tsv, websearch_to_tsquery(...))` — scored against the _all-term_
query. On a corpus where no cue holds every term, every row scored an identical
`1e-20` and the order was arbitrary.

`ts_rank_cd` was then chosen over `ts_rank` on the reasoning that cover density
could break ties. **Measured, it cannot** (for single-term queries):

| text                                       | query    | `ts_rank_cd` |
| ------------------------------------------ | -------- | ------------ |
| `one race here`                            | `race`   | 0.1          |
| `race race`                                | `race`   | 0.2          |
| `race a a a a a a a a a a race` (11 apart) | `race`   | 0.2          |
| `race a a a … race` (23 apart)             | `race`   | 0.2          |
| `race race race race`                      | `race`   | 0.4          |
| `race` ×10                                 | `race`   | 1.0          |
| `we love racing`                           | `racing` | 0.1          |
| `we love race`                             | `racing` | 0.1          |
| `we love races`                            | `racing` | 0.1          |

So for a single-term query the score is **0.1 × number of occurrences, with
spacing ignored**. Consequences:

- **Unbounded.** Ten repeats = 1.0. Not comparable across queries, not an absolute
  confidence.
- **Exact and stem matches tie.** `racing` / `race` / `races` are indistinguishable
  (English stemming collapses them to `rac`).
- **It ranks emphasis, not relevance.** Your top hit for "racing" is
  `"you're just like race, race, race, race."` — first because the speaker
  stuttered the word four times.

For multi-term queries cover density _is_ real: `dark & root` once each scores
0.1 when adjacent and 0.0125 with seven words between.

**Resolved.** The default order is now
`matched_terms DESC, context_matches DESC, rank DESC, start_ms ASC`, where
`context_matches` is the number of matching cues within ±30 s of the row in the
same video and track — the "matches inside a 30-second window" integer §8
proposed, applied as a tie-break rather than by clustering cues into passages.
`rank` is kept only below it, so a stutter can no longer lead a single-term
query. A `?exact=true` opt-in also requires the query's words literally and
adjacently, so `racing` stops matching `race` (121 cues → 53 on the sample).
Implemented in `0022_transcript_search_relevance.sql`.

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

A second, separate snippet bug then appeared: the normaliser was **stripping
YouTube's `[ __ ]` redaction marker** (added by `cddb33e`). The caption reads
`when you [ __ ] with us like this`, but the stored cue had lost the marker, so
both `content` and `snippet` read `when you with us like this` and the
surrounding words ran together. The marker is now kept — `dedup.rs` already
compares cue tokens by their raw text, so nothing else had to change — and the
transcripts were re-parsed. 1258 cues carry `[ __ ]` on the 40-video dev corpus;
snippets now read `when you [ __ ] with us like this, I'm not »rooting« for you`.

## 10. Open decisions

1. **Word-level timing** — §6.4. Capture the per-word timestamps YouTube already
   sends (a schema change, `int4[]` per row), and cut utterances exactly at
   sentence boundaries; or accept that ASR output has no sentence structure and
   stop trying to reconstruct sentences. We lean towards the former but have not
   measured what it would buy beyond tidier cutting.
2. **Result unit and ranking** — §7, §8. Ranking is settled (§7): rank by
   match-count-per-utterance, then by how many matches fall in a 30-second window,
   and keep `ts_rank_cd` below both. Still open is the unit — our cue rows are now
   ~16 words rather than 6, so is one utterance the right result, or should several
   be clustered into a passage?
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

| File                                                           | Why                                                                                                                                                                                                                |
| -------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `tango-core/src/migration/sql/0020_search_metadata_only.sql`   | The whole transcript query now lives here: match expression, `matched_terms`, `ts_rank_cd`, `ts_headline`, `ORDER BY`, page + count. Read this first.                                                              |
| `tango-core/src/migration/sql/0021_transcript_search_perf.sql` | Current version: same body plus a parse-once hoist of the query's lexemes into `v_terms tsquery[]`, so `matched_terms` no longer re-runs `to_tsvector`/`to_tsquery` per matching row. The file header explains it. |
| `tango-api/src/models/transcripts.rs`                          | Request params and their defaults, `deny_unknown_fields`, `TranscriptCue` (incl. `rank`/`matched_terms` docs), `TranscriptSortBy::as_order_by`.                                                                    |
| `tango-api/src/routes/search.rs`                               | Thin handlers; `/transcripts/search`, `/search`, `/videos/{id}/transcript`.                                                                                                                                        |
| `tango-api/src/models/pagination.rs`                           | `validate()` rules and the response envelope.                                                                                                                                                                      |
| `tango-api/src/services/mod.rs`                                | `paginated()` — page and count run concurrently.                                                                                                                                                                   |

**Caption parsing and storage (the §5/§6 problem)**

| File                                    | Why                                                                                                                                                                                                                                  |
| --------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ |
| `tango-core/src/transcript/dedup.rs`    | `deduplicate_blocks` (body), `deduplicate_cues` (drop the rolling repetition), `merge_cues_into_utterances` (join fragments into quotable rows), the overlap matcher, and ~25 tests built from real caption rows. Start here for §6. |
| `tango-core/src/transcript/vtt.rs`      | WebVTT parsing; `ParsedCue`.                                                                                                                                                                                                         |
| `tango-core/src/transcript/runner.rs`   | Fetch → parse → dedupe → store; where the dedup is wired in.                                                                                                                                                                         |
| `tango-core/src/services/db.rs`         | `save_transcript`; cue inserts are batched at 1,000 rows to stay under sqlx's 65,535 bind-parameter limit.                                                                                                                           |
| `tango-core/src/entities/transcript.rs` | Entity mapping for the cue table.                                                                                                                                                                                                    |

**The metadata search, for contrast** — no transcript tier since 0020

| File                                                                                                    | Why                                                                                                                                      |
| ------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------- |
| `tango-core/src/migration/m20260101_0020_search_metadata_only.rs` + `sql/0020_search_metadata_only.sql` | Removes the transcript tier from `search_all_hits`; adds `search_transcripts` and `count_transcripts`. Start here for the current shape. |
| `tango-core/src/migration/m20260101_0011_search_transcripts.rs`                                         | Added the tier that 0020 removes. Kept because its header explains _why_ it was separate — worth reading before adding one back.         |
| `tango-core/src/migration/m20260101_0019_search_sort.rs`                                                | The version 0020 derives from; the tier ordering and guarded-CASE sort keys come from here.                                              |
| `tango-core/src/search.rs`                                                                              | `SEARCH_FIELDS`, `parse_search_fields`, and the `SearchHit` models.                                                                      |
| `tango-api/src/services/transcripts.rs`                                                                 | Two function calls and no SQL. The only SQL left in the file is the single-video transcript lookup.                                      |

**Schema**

| File                                                                                                                                      | Why                                                                                |
| ----------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------- |
| `tango-core/src/migration/m20260101_000008_subtitle_availability_and_transcript_source.rs`                                                | Creates `video_transcripts` and `video_transcript_documents` with the GIN indexes. |
| `tango-core/src/migration/m20260101_000007_transcript_cue_search.sql`-era files in `m20260101_000007_transcript_schema_reconciliation.rs` | Earlier reconciliation of the same tables.                                         |

**Docs**

- `docs/api.md` — endpoint contract; the `/transcripts/search` section documents
  `matched_terms`, `require_all` and the deduplicated cue storage.
- `docs/commands.md` — the `transcript` command, and §"transcript hits" which
  documents the metadata search's field list.
