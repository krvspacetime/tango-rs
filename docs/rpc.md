# The SQL RPC contract

Searching this corpus does not require `tango-api`. The database is a complete
interface on its own: apply the schema, harvest, and call the functions below
from whatever language you already run. `tango-api` is a convenience over the
same functions, not a layer they need.

This document is the contract. It describes what a caller on the other side may
depend on, and it is the reason `tango_contract_version()` exists.

```sql
SELECT tango_contract_version();   -- '1.0.0'

SELECT video_title, start_ms, snippet
FROM search_transcripts(p_query => 'dark root basin', p_exact => true);
```

There are two supported installs, and the API one no longer needs the harvester:

| Install | What it is |
| --- | --- |
| `tango-rs` | the CLI, the harvester, the migrations, and the functions. No HTTP. |
| `tango-api` | the read-only HTTP view, the migrations, and the functions. No harvester. |

`tango-api` depends on `tango-core` only, so it can serve and migrate a corpus
harvested elsewhere without installing the harvester. `tango-api migrate` exists
so a serving process can bring its own database up to date.

## Contents

- [What "public" covers](#what-public-covers)
- [Versioning](#versioning)
- [Calling convention](#calling-convention)
- [Metadata search](#metadata-search)
- [Transcript search](#transcript-search)
- [Known traps](#known-traps)
- [A read-only role](#a-read-only-role)
- [Calling it without Rust](#calling-it-without-rust)

## What "public" covers

Three things, and the boundary is deliberate:

**Functions are frozen.** The functions listed on this page are the contract.
Their signatures, their semantics, and the columns they return change only
alongside a `tango_contract_version()` bump.

**Tables are readable but not frozen.** Read them, join them, filter on them —
`videos`, `channels`, `playlists`, `playlist_videos`, `video_transcripts`, and
`video_transcript_documents` are all fair game, and some questions are only
answerable that way. What is not promised is the exact column set: columns may be
**added** between contract versions. A documented column is not renamed or
removed without a bump.

**Everything else is internal.** In particular:

| Not public | Why |
| --- | --- |
| `transcript_scan_query` | a step `transcript_query_terms` already exposes |
| `tags_text` | a helper inside `search_all_hits` |
| `mark_videos_as_shorts` | a write path, used by `tango-rs categorize` |
| `seaql_migrations` | the migration framework's bookkeeping, not yours |

Calling an internal function is not forbidden, but nothing about it is promised,
starting with it existing next release.

## Versioning

```sql
SELECT tango_contract_version();
```

A scalar, `STABLE`, callable from any read-only role. Assert it at startup if you
pin a version:

```sql
DO $$
BEGIN
  IF tango_contract_version() <> '1.0.0' THEN
    RAISE EXCEPTION 'expected contract 1.0.0, this database is %',
      tango_contract_version();
  END IF;
END $$;
```

| Version | Migrations | What changed |
| --- | --- | --- |
| `1.0.0` | through `0023` | Declaration. The interface below, as it stood. |

`1.0.0` describes the interface as of 0023 rather than pretending it began
there, because 0023 is *why* the number exists: it redefined `p_require_all` and
widened the `context_matches` window, and a caller on the far side of it saw only
its own results change.

The rule, for whoever writes the next migration: **a migration that changes a
public signature, its semantics, or a documented result column updates
`tango_contract_version()` in the same migration.** Adding a column is a bump
too — it is additive for you and a new field for them.

## Calling convention

**Call by name, not by position.** Every parameter is named, so this works
everywhere:

```sql
SELECT * FROM search_transcripts(p_query => 'racing', p_limit => 10);
```

Positional calls also work, and they are how you make the mistake this section
exists to prevent: `search_transcripts` and `count_transcripts` take the same
filters **in different positions**. `search_transcripts` is
`(p_query, p_limit, p_offset, p_require_all, …)` and `count_transcripts` is
`(p_query, p_require_all, …)` — so a positional argument list copied from one to
the other silently means something else wherever the types happen to line up.
Named notation cannot be got wrong that way, and adding a parameter with a
`DEFAULT` never breaks a named caller.

**Everything except the query has a default.** `search_transcripts(p_query =>
'racing')` is a legal, complete call.

**The functions are `STABLE`.** They read, never write. Safe in a read-only
transaction, safe to call from a `SELECT`-granted role.

**`text_config` is a `regconfig`** and needs a cast when you pass it, which the
default spares you:

```sql
SELECT * FROM search_content(search_query => 'spider', text_config => 'english'::regconfig);
```

## Metadata search

Videos and playlists, by title, description, and tags.

```sql
-- One page.
SELECT title, matched_field, match_tier, score
FROM search_content(search_query => 'spider web');

-- The total, for page 2 of the same query. Same filters, or the number is a
-- different query's answer.
SELECT search_content_count(search_query => 'spider web');

-- Every hit, unpaged.
SELECT count(*) FROM search_all_hits(search_query => 'spider web');
```

| Function | Returns |
| --- | --- |
| `search_content(search_query, page_num, page_size, p_search_in, p_channel_id, text_config, include_fuzzy, substring_only, p_sort_by, p_desc)` | one page, `SETOF search_hit` |
| `search_content_count(search_query, p_search_in, p_channel_id, text_config, include_fuzzy, substring_only)` | `bigint` |
| `search_all_hits(search_query, p_search_in, p_channel_id, text_config, include_fuzzy, substring_only, p_sort_by, p_desc)` | every hit, `SETOF search_hit` |

| Parameter | Default | Notes |
| --- | --- | --- |
| `search_query` | — required | `"quoted phrases"`, `OR`, `-negation` |
| `page_num` | `1` | one-based — unlike transcript search |
| `page_size` | `24` | |
| `p_search_in` | `{title,description,tags}` | which fields may match |
| `p_channel_id` | `NULL` | a `UC…` id |
| `text_config` | `'english'` | `regconfig` |
| `include_fuzzy` | `true` | trigram tier for typos |
| `substring_only` | `false` | literal match, skipping the text index |
| `p_sort_by` | `'relevance'` | `relevance`, `published_at`, `title` |
| `p_desc` | `true` | meaningless for `relevance` |

`search_hit`:

| Column | Meaning |
| --- | --- |
| `id`, `channel_id`, `title`, `description`, `thumbnail_url`, `published_at`, `source` | the row that matched |
| `match_tier` | `2` full text, `1` fuzzy |
| `matched_by` | `fts`, `substring`, or `fuzzy` |
| `matched_field` | `title`, `description`, or `tags` — the strongest that matched |
| `score` | `ts_rank` within the tier. **Not comparable across tiers** |
| `snippet` | the matched text with `»` and `«` around the hit |
| `start_ms` | always `NULL`; reserved. Transcript hits have their own functions |

A video appears **once**, in its strongest tier: a title match is not also a
fuzzy hit, and a `title` match outranks a `description` match, which outranks
`tags`. That is what `match_tier` and `matched_field` are for, and it is why
`score` is not a sort key you should build on.

## Transcript search

What was said, and where. Every row is an utterance with a position.

```sql
-- One page, ranked.
SELECT video_title, cue_index, start_ms, content, snippet, matched_terms
FROM search_transcripts(p_query => 'hoverboard', p_limit => 20);

-- The total for the same query.
SELECT count_transcripts(p_query => 'hoverboard');

-- Every match inside one video, grouped into moments, for "5 more like this".
SELECT moment, start_ms, snippet, url
FROM search_video_transcript(p_video_id => 'gcDlvLe9j1g', p_query => 'dark root basin');
```

| Function | Returns |
| --- | --- |
| `search_transcripts(p_query, p_limit, p_offset, p_require_all, p_video_id, p_lang, p_source, p_sort_by, p_sort_desc, p_exact)` | one page |
| `count_transcripts(p_query, p_require_all, p_video_id, p_lang, p_source, p_exact)` | `bigint` |
| `search_video_transcript(p_video_id, p_query, p_lang, p_source)` | cues in playback order, capped at 200 |
| `transcript_query_terms(p_query)` | `(strict_q, loose_q, lex)` — see below |

| Parameter | Default | Notes |
| --- | --- | --- |
| `p_query` | — required | same syntax as metadata search |
| `p_limit` / `p_offset` | `24` / `0` | zero-based — unlike metadata search |
| `p_require_all` | `false` | every term must appear in the video. See below |
| `p_video_id` | `NULL` | restrict to one video |
| `p_lang`, `p_source` | `NULL` | `en`, `auto` — the transcript's track |
| `p_sort_by` | `'rank'` | `rank`, `published_at`, `view_count`, `start_ms` |
| `p_sort_desc` | `true` | |
| `p_exact` | `false` | literal and adjacent: `phraseto_tsquery` over `to_tsvector('simple', …)` |

Result columns:

| Column | Meaning |
| --- | --- |
| `video_id`, `video_title`, `published_at`, `view_count` | the video |
| `lang`, `source` | which track — `source` is `manual` or `auto` |
| `cue_index` | position within the stored transcript, contiguous |
| `start_ms`, `end_ms` | the utterance's span. Exact, not interpolated |
| `content` | the utterance, about sixteen words |
| `snippet` | the matched part with `»` and `«` around it |
| `matched_terms` | how many distinct query terms this utterance carries |
| `context_matches` | matching utterances within ±300 s — how densely this passage is discussed |
| `rank` | cover density over the utterance. **Read [Known traps](#known-traps)** |

### How the ordering works

With `p_sort_by => 'rank'`, rows come back in this order:

1. `matched_terms` DESC — how much of the query this utterance holds
2. `context_matches` DESC — is this passage about it, or a passing mention
3. `rank` DESC — cover density
4. `start_ms` ASC — playback order, so the earliest mention of a tie leads

A video's utterances are not collapsed into one row: two mentions in one video
are two rows, which is what makes a seek position useful. `search_video_transcript`
is the counterpart for one video, and adds a `moment` number — cues more than
10 s apart begin a new moment — so a client can group the repeats around a single
mention without recomputing the gap.

### `p_require_all` is tested at video level

`p_require_all => true` keeps only utterances from videos whose **whole
deduplicated transcript** contains every term. It is not a test on the utterance,
because no sixteen-word utterance holds a phrase like `dark root basin` even
when the video discusses it for ten minutes.

There is deliberately **no fallback**. If no video's body satisfies the query,
`total` is `0` — the utterance scan stays any-term, so an utterance can carry one
word of a phrase, and `matched_terms` says how much. A total that quietly meant
"any term" depending on whether the phrase exists would be worse than a zero.

### `transcript_query_terms`

The building block, exported because you may want the query forms yourself:

```sql
SELECT * FROM transcript_query_terms('dark root basin');
```

| Column | Meaning |
| --- | --- |
| `strict_q` | every term, plus phrases, `OR`, and `-negation` — what `p_require_all` tests |
| `loose_q` | every lexeme `OR`'d — what the utterance scan uses |
| `lex` | the lexemes, which is what `matched_terms` counts against |

`loose_q` is `NULL` when the query is nothing but stop words, which every caller
reads as "match nothing" rather than as an empty query.

## Known traps

**`rank` is not a relevance score you should sort or compare on.** It is
`ts_rank_cd` cover density over a ~16-word utterance, with no normalization. For
a single-term query that degenerates to `0.1 × occurrences in the utterance`, so
a stutter — *"race, race, race, race"* — scores `0.5` while a substantive
sentence scores `0.1`. It sits third in the ordering above for that reason. If
you need one number that reads like relevance, `matched_terms` is the honest one
and `context_matches` is the interesting one.

**Field names are not validated.** `p_search_in` accepts anything; an unknown
entry contributes nothing instead of raising. So
`p_search_in => ARRAY['title','descripton']` quietly searches titles alone, and
`ARRAY['zzznotafield']` returns `0` rows with no error. This is the one place the
SQL surface is looser than the HTTP one, which validates and returns a `400`.
Validate against `title`, `description`, `tags` before you call. *Sort keys*, by
contrast, are validated: an unknown `p_sort_by` raises with a `HINT` listing the
accepted values.

**`search_content_count`'s default `p_search_in` names a field that no longer
exists.** The declared default is `{title,description,tags,transcript}`; the
entry `transcript` is a leftover from before transcripts became a separate
endpoint, and is ignored like any other unknown field. Calls using the default
therefore search exactly `title`, `description`, `tags` — correct, but the
signature is misleading if you read it as the list of valid fields. Pass
`p_search_in` explicitly if that matters to you.

**The two families use different paging.** Metadata search is
`page_num`/`page_size`, one-based. Transcript search is `p_limit`/`p_offset`,
zero-based. Both default to 24 per page.

**A page and its total must be given the same filters.** `search_content_count`
knows nothing about sorting, and `count_transcripts` takes the same filters as
`search_transcripts` minus paging and sorting. Pass the same values to both, or
the total describes a query you did not ask for.

**An empty or stop-words-only query returns zero.** Not an error, and Postgres
will print a `NOTICE` about lexemes. A query of `'the and of'` matches nothing
rather than everything.

## A read-only role

Nothing above needs write access. A conventional read-only role:

```sql
CREATE ROLE searcher LOGIN PASSWORD '…';
GRANT CONNECT ON DATABASE tango TO searcher;
GRANT USAGE ON SCHEMA public TO searcher;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO searcher;
```

`EXECUTE` on functions is granted to `PUBLIC` by default, so no `GRANT EXECUTE`
is needed unless you have revoked it.

## Calling it without Rust

Nothing here is Rust-specific — these are ordinary Postgres functions. Python,
with `psycopg`:

```python
with conn.cursor() as cur:
    cur.execute("SELECT tango_contract_version()")
    assert cur.fetchone()[0] == "1.0.0"

    total = cur.execute(
        "SELECT count_transcripts(p_query => %s, p_require_all => %s)",
        ("dark root basin", True),
    ).fetchone()[0]

    cur.execute(
        """SELECT video_title, start_ms, snippet
             FROM search_transcripts(p_query => %s, p_require_all => %s,
                                     p_limit => %s, p_offset => %s)""",
        ("dark root basin", True, 24, 0),
    )
    for title, start_ms, snippet in cur:
        print(f"{title} @ {start_ms // 1000}s: {snippet}")
```

Node, with `pg`: the same, since `=>` is server-side syntax — the driver just
sends the SQL.

The one thing to take from this document is the spelling: named arguments, the
filters repeated exactly across the page and the count, and a
`tango_contract_version()` assertion at startup so a semantic change arrives as a
clear failure instead of as different results.

## Related

| | |
| --- | --- |
| [api.md](api.md) | the HTTP view over these functions |
| [Using tango-rs in another project](../README.md#using-tango-rs-in-another-project) | depending on the crates from another project, and how released migrations stay frozen |
| [commands.md](commands.md#transcript) | how transcripts are fetched and stored, and the `search-transcripts` command |
| [setup.md](setup.md) | applying the schema |
| `tango-core/src/migration/sql/` | the definitions themselves, and the reasoning in their comments |
