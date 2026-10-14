-- 0019: let a search be sorted, and stop a video appearing twice.
--
-- Two changes to the same function body, and the second was found while
-- checking the first.
--
-- ## Sorting
--
-- The ordering lives inside `search_all_hits`, which is the only place it can
-- live: `search_content` pages with `LIMIT ... OFFSET`, so anything sorted
-- outside the function would reorder whichever rows relevance already chose,
-- and page 2 of a date-sorted search would be the second-best ten matches
-- rather than the next ten.
--
-- Three keys, and `relevance` is the default:
--
--   relevance      match_tier, then field, then score - what it always did
--   published_at   newest or oldest first
--   title          alphabetically, either way
--
-- `score` is deliberately absent. It is not comparable across tiers, which is
-- the reason the tiers exist: a transcript hit's ts_rank and a full-text hit's
-- are different quantities, and offering a sort that mixes them would be
-- offering a way to get the order that 0005 explicitly fixed.
--
-- Sorting by anything other than relevance **discards the tier ordering**. That
-- is not a caveat, it is what the request means - "the newest of whatever
-- matched" - and it is the reason `desc` has no effect on `relevance`, which is
-- always best-first.
--
-- ## The duplicate
--
-- The fuzzy branch suppressed itself against description and tags matches but
-- not against a *title* full-text match. "Spider-Man" tokenises to both
-- 'spider-man' and 'spider', so most titles that matched by full text matched by
-- trigram as well, and each of those videos was returned twice - once as
-- `fts:title` and once as `fuzzy:title`.
--
-- Measured on the dev corpus, `?in=title` for "spider": 78 rows for 41 distinct
-- videos. Nearly half of every title search was a duplicate, which also means
-- `total` counted them and a pager had pages half full.
--
-- It was easy to miss under relevance ordering, where the two copies land in
-- different tiers and can be far apart. Sorting by date puts them next to each
-- other, which is what made it obvious.
--
-- Two implementation notes, both a considered trade rather than an oversight:
--
--   The ORDER BY is a pile of CASE expressions rather than dynamic SQL, so a
--   single static plan serves every sort and the body stays one readable
--   definition. The alternative - `EXECUTE format(...)` over the same union -
--   would have meant re-issuing the whole body for every future sort key, and
--   this body has now been rewritten six times. Three keys is not yet enough to
--   want that.
--
--   `h.id` is appended as a final tiebreak, and that fixes a latent paging bug
--   rather than introducing an option. The old order ended at `h.title`, which
--   is not unique, so two rows identical in tier, field, score, source and
--   title could swap places between page 1 and page 2 of the same request. The
--   order is now total.

-- CREATE OR REPLACE cannot change the parameter list, so this is a drop and a
-- recreate. `search_content_count` is untouched and takes no sort: order cannot
-- change how many rows match, and its comment and signature stay as 0018 left
-- them.

DROP FUNCTION IF EXISTS public.search_content(text, int, int, text[], text, regconfig, boolean, boolean);
DROP FUNCTION IF EXISTS public.search_all_hits(text, text[], text, regconfig, boolean, boolean);

CREATE FUNCTION public.search_all_hits(
    search_query text,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags', 'transcript'],
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    substring_only boolean DEFAULT false,
    p_sort_by text DEFAULT 'relevance',
    p_desc boolean DEFAULT true
)
RETURNS SETOF public.search_hit
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_query tsquery;
    -- The same terms, ORed. Used only to locate a cue, never to decide whether
    -- a document matches. See the note at the cue subquery.
    v_broad tsquery;

    -- The requested fields, resolved once. Every branch below is guarded by one
    -- of these, so `in=title` never evaluates a description predicate and
    -- `in=title,description` never evaluates a tags one.
    v_title boolean;
    v_desc_field boolean;
    v_tags boolean;
    v_transcript boolean;
    v_fuzzy boolean;

    -- The requested sort, resolved once.
    v_sort text;
    v_desc boolean;
BEGIN
    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    -- A NULL list means "the caller did not choose", which is the default. An
    -- empty list is a real choice - match nothing - and is left empty, so a
    -- bug in a caller produces no results rather than all of them.
    v_title := 'title' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_desc_field := 'description' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_tags := 'tags' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_transcript := 'transcript' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_fuzzy := include_fuzzy;

    IF NOT (v_title OR v_desc_field OR v_tags OR v_transcript) THEN
        RETURN;
    END IF;

    -- An unknown sort key raises rather than falling back to relevance. Both
    -- front-ends validate before they get here, so this is unreachable through
    -- either - and a search that silently ignored the sort it was asked for
    -- would look exactly like one that honoured it.
    v_sort := lower(btrim(coalesce(p_sort_by, 'relevance')));
    IF v_sort NOT IN ('relevance', 'published_at', 'title') THEN
        RAISE EXCEPTION 'unknown search sort key: %', p_sort_by
            USING HINT = 'Expected one of: relevance, published_at, title';
    END IF;
    -- `desc` means nothing for relevance, which is always best-first, so it is
    -- resolved to false there rather than being honoured and then ignored.
    v_desc := coalesce(p_desc, true);

    v_query := websearch_to_tsquery(text_config, search_query);

    -- Built after the empty check: tsvector_to_array has no tsquery overload,
    -- so the lexemes come from the tsvector of the same text, which carries the
    -- same set. A query of only stop words yields none, the aggregate returns
    -- NULL, and to_tsquery is strict - so v_broad is NULL, matches no cue, and
    -- start_ms stays NULL.
    v_broad := (
        SELECT to_tsquery(text_config, string_agg(quote_literal(lexeme), ' | '))
        FROM unnest(tsvector_to_array(to_tsvector(text_config, search_query))) AS lexeme
    );

    -- --- literal mode ---
    --
    -- Replaces `exact_only`. The same field list, matched literally instead of
    -- through the text index, which is a different question and so a different
    -- parameter. No fuzzy branch and no transcript branch, as before:
    -- `substring_only` asks what a title says, and neither tolerance nor ninety
    -- minutes of prose is an answer to that.
    IF substring_only THEN
        RETURN QUERY
        SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
               h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet,
               h.start_ms, h.matched_field
        FROM (
            SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
                   v.description AS description,
                   v.thumbnail_url AS thumbnail_url,
                   v.published_at AS published_at,
                   'video'::text AS source,
                   word_similarity(search_query, v.title) AS score,
                   2 AS match_tier, 3 AS field_rank,
                   'substring'::text AS matched_by,
                   v.title AS snippet,
                   NULL::integer AS start_ms,
                   'title'::text AS matched_field
            FROM public.videos v
            WHERE v_title
              AND v.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

            UNION ALL

            SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
                   v.published_at, 'video'::text,
                   word_similarity(search_query, v.description), 2, 2,
                   'substring'::text, v.title, NULL::integer, 'description'::text
            FROM public.videos v
            WHERE v_desc_field
              AND v.description ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

            UNION ALL

            SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
                   v.published_at, 'video'::text,
                   word_similarity(search_query, public.tags_text(v.tags)), 2, 1,
                   'substring'::text, v.title, NULL::integer, 'tags'::text
            FROM public.videos v
            WHERE v_tags
              AND public.tags_text(v.tags) ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

            UNION ALL

            SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
                   p.published_at, 'playlist'::text,
                   word_similarity(search_query, p.title), 2, 3,
                   'substring'::text, p.title, NULL::integer, 'title'::text
            FROM public.playlists p
            WHERE v_title
              AND p.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)

            UNION ALL

            SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
                   p.published_at, 'playlist'::text,
                   word_similarity(search_query, p.description), 2, 2,
                   'substring'::text, p.title, NULL::integer, 'description'::text
            FROM public.playlists p
            WHERE v_desc_field
              AND p.description ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
        ) h
        ORDER BY
            -- Same shape as the full-text ordering below: relevance unless a
            -- field was asked for, then the requested sort, then a total order
            -- so a page cannot repeat or skip a row.
            CASE WHEN v_sort = 'relevance' THEN h.field_rank END DESC NULLS LAST,
            CASE WHEN v_sort = 'relevance' THEN h.score END DESC NULLS LAST,
            CASE WHEN v_sort = 'published_at' AND v_desc THEN h.published_at END DESC NULLS LAST,
            CASE WHEN v_sort = 'published_at' AND NOT v_desc THEN h.published_at END ASC NULLS LAST,
            CASE WHEN v_sort = 'title' AND v_desc THEN h.title END DESC,
            CASE WHEN v_sort = 'title' AND NOT v_desc THEN h.title END ASC,
            h.score DESC NULLS LAST,
            h.source,
            h.title,
            h.id;
        RETURN;
    END IF;

    -- --- full text, transcript, fuzzy ---
    RETURN QUERY
    SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
           h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet,
           h.start_ms, h.matched_field
    FROM (
        -- Full text, videos, per field. Tier 2.
        --
        -- One branch per field rather than one branch over a weighted vector,
        -- because a field list cannot be expressed against a vector that has
        -- already mixed the fields together, and because the branch knows which
        -- text it matched - which is what `ts_headline` needs and what
        -- `matched_field` reports. Headlining the title for a description hit
        -- used to produce a snippet with no highlighted term in it.
        --
        -- The guards suppress a weaker field when a stronger one also matched,
        -- so one video is one row: its title match beats its description match,
        -- which beats its tags.
        SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
               v.description AS description,
               v.thumbnail_url AS thumbnail_url,
               v.published_at AS published_at,
               'video'::text AS source,
               ts_rank(v.title_fts, v_query) AS score,
               2 AS match_tier, 3 AS field_rank,
               'fts'::text AS matched_by,
               ts_headline(text_config, v.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … ')
                 AS snippet,
               NULL::integer AS start_ms,
               'title'::text AS matched_field
        FROM public.videos v
        WHERE v_title
          AND v.title_fts @@ v_query
          AND NOT (v_desc_field AND v.description_fts @@ v_query)
          AND NOT (v_tags AND v.tags_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               ts_rank(v.description_fts, v_query), 2, 2,
               'fts'::text,
               ts_headline(text_config, v.description, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               NULL::integer, 'description'::text
        FROM public.videos v
        WHERE v_desc_field
          AND v.description_fts @@ v_query
          AND NOT (v_title AND v.title_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               ts_rank(v.tags_fts, v_query), 2, 1,
               'fts'::text,
               ts_headline(text_config, public.tags_text(v.tags), v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               NULL::integer, 'tags'::text
        FROM public.videos v
        WHERE v_tags
          AND v.tags_fts @@ v_query
          AND NOT (v_title AND v.title_fts @@ v_query)
          AND NOT (v_desc_field AND v.description_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Full text, playlists. No tags column, so no tags branch: a playlist
        -- asked for `in=tags` matches on its title and description if they were
        -- also asked for, and otherwise returns nothing.
        SELECT p.id AS id, p.channel_id AS channel_id, p.title AS title,
               p.description AS description,
               p.thumbnail_url AS thumbnail_url,
               p.published_at AS published_at,
               'playlist'::text AS source,
               ts_rank(p.title_fts, v_query) AS score,
               2 AS match_tier, 3 AS field_rank,
               'fts'::text AS matched_by,
               ts_headline(text_config, p.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               NULL::integer, 'title'::text
        FROM public.playlists p
        WHERE v_title
          AND p.title_fts @@ v_query
          AND NOT (v_desc_field AND p.description_fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)

        UNION ALL

        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               ts_rank(p.description_fts, v_query), 2, 2,
               'fts'::text,
               ts_headline(text_config, p.description, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               NULL::integer, 'description'::text
        FROM public.playlists p
        WHERE v_desc_field
          AND p.description_fts @@ v_query
          AND NOT (v_title AND p.title_fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)

        UNION ALL

        -- Transcript documents. Tier 0, and the only branch that produces a
        -- seek position. One row per (video, language, source).
        --
        -- A transcript is a separate source rather than a field of the video,
        -- which is why it is its own tier and why `in` reaching it is
        -- unsurprising: dropping it is dropping transcripts from the search.
        SELECT d.video_id, v.channel_id, v.title, v.description,
               v.thumbnail_url, v.published_at, 'transcript'::text,
               ts_rank(d.tsv, v_query), 0, 0,
               'transcript'::text,
               ts_headline(text_config, d.body, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               (SELECT c.start_ms
                 FROM public.video_transcripts c
                 WHERE c.video_id = d.video_id
                   AND c.lang = d.lang
                   AND c.source = d.source
                   AND c.tsv @@ v_broad
                 -- A cue matching everything beats one matching part of it;
                 -- then whichever matches more; then the earliest, which is the
                 -- first time the thing was said.
                 --
                 -- The cue test is any-term while the document test above is
                 -- all-term, and they are deliberately different. A document
                 -- matches when its words appear somewhere across ninety
                 -- minutes; a cue is a sentence, and the odds of one containing
                 -- every term are poor, so requiring it would make multi-word
                 -- queries return a document with no position at all.
                 ORDER BY (c.tsv @@ v_query) DESC,
                          ts_rank(c.tsv, v_broad) DESC,
                          c.start_ms ASC
                 LIMIT 1),
               'transcript'::text
        FROM public.video_transcript_documents d
        JOIN public.videos v ON v.id = d.video_id
        WHERE v_transcript
          AND d.tsv @@ v_query
          -- Same suppression as the fuzzy branch: if the video's own metadata
          -- matched, that is the stronger result and this row is duplication.
          AND NOT (v_title AND v.title_fts @@ v_query)
          AND NOT (v_desc_field AND v.description_fts @@ v_query)
          AND NOT (v_tags AND v.tags_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only videos. Excluded when they also matched the text index,
        -- because the tier ordering would otherwise show them twice. Tier 1.
        --
        -- "Also matched" includes a *title* match, which it did not until this
        -- migration: most titles that full-text matched matched by trigram too,
        -- and each came back as two rows. See the header.
        --
        -- Titles only, and so only when the title is one of the requested
        -- fields: `in=description` asks for description, and the typo tolerance
        -- has nothing to offer it.
        --
        -- `search_query <% v.title` is strict word similarity above
        -- pg_trgm.strict_word_similarity_threshold. See 0017: the non-strict
        -- form matched the query's trigrams against a fragment of any word, so
        -- `podracing` scored every video whose title contained "Podcast".
        -- The score is the function the operator is built on, so the number in
        -- the response is the number the gate applied.
        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               strict_word_similarity(search_query, v.title), 1, 0,
               'fuzzy'::text, v.title, NULL::integer, 'title'::text
        FROM public.videos v
        WHERE v_fuzzy
          AND v_title
          AND search_query <% v.title
          AND NOT (v_title AND v.title_fts @@ v_query)
          AND NOT (v_desc_field AND v.description_fts @@ v_query)
          AND NOT (v_tags AND v.tags_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only playlists. The same gate as videos: the 0.25 this branch
        -- used to get was a discount for long titles that only non-strict
        -- matching imposed.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               strict_word_similarity(search_query, p.title), 1, 0,
               'fuzzy'::text, p.title, NULL::integer, 'title'::text
        FROM public.playlists p
        WHERE v_fuzzy
          AND v_title
          AND search_query <% p.title
          AND NOT (v_title AND p.title_fts @@ v_query)
          AND NOT (v_desc_field AND p.description_fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
    ) h
    -- Relevance by default: the tiers, strongest first, and within a tier the
    -- strongest field first. Transcripts last because they are weaker evidence
    -- of a different kind - a title match says the video is *about* X, a
    -- transcript match says X was said somewhere in it.
    --
    -- Each sort key is guarded by `CASE`, so exactly one set of terms is ever
    -- non-null and the others drop out with NULLS LAST. ASC and DESC cannot be
    -- a parameter, which is why each sort key appears twice.
    --
    -- The trailing four terms are always present: they order within the chosen
    -- sort, and `h.id` makes the order total. Without it, two rows identical in
    -- every other respect could swap between two pages of the same request.
    ORDER BY
        CASE WHEN v_sort = 'relevance' THEN h.match_tier END DESC NULLS LAST,
        CASE WHEN v_sort = 'relevance' THEN h.field_rank END DESC NULLS LAST,
        CASE WHEN v_sort = 'relevance' THEN h.score END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND v_desc THEN h.published_at END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND NOT v_desc THEN h.published_at END ASC NULLS LAST,
        CASE WHEN v_sort = 'title' AND v_desc THEN h.title END DESC,
        CASE WHEN v_sort = 'title' AND NOT v_desc THEN h.title END ASC,
        h.score DESC NULLS LAST,
        h.source,
        h.title,
        h.id;
END;
$$;

-- One page of hits. Paging only; every rule about what matches, in what order,
-- and under which sort lives in search_all_hits.
CREATE FUNCTION public.search_content(
    search_query text,
    page_num int DEFAULT 1,
    page_size int DEFAULT 24,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags', 'transcript'],
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    substring_only boolean DEFAULT false,
    p_sort_by text DEFAULT 'relevance',
    p_desc boolean DEFAULT true
)
RETURNS SETOF public.search_hit
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_offset int;
BEGIN
    v_offset := (page_num - 1) * page_size;

    -- An empty or absent page_size would make LIMIT NULL, which PostgreSQL
    -- treats as no limit: one malformed parameter would return the entire
    -- table. Clamped rather than rejected, because the default is already
    -- sensible and a caller asking for 0 probably means "the default".
    RETURN QUERY
    SELECT * FROM public.search_all_hits(
        search_query, p_search_in, p_channel_id, text_config, include_fuzzy,
        substring_only, p_sort_by, p_desc
    )
    LIMIT greatest(coalesce(page_size, 24), 1)
    OFFSET greatest(coalesce(v_offset, 0), 0);
END;
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, text[], text, regconfig, boolean, boolean, text, boolean) IS
  'Unified search over videos, playlists and transcripts, one ranked and sorted page.

   What matches, in what order, and under which sort is entirely
   search_all_hits(); this only pages. For a total, call search_content_count()
   - it counts the same function, so the two cannot drift apart.

   p_search_in is which text may match: title, description, tags, transcript.
   It defaults to all four. A field that is left out is not searched, and a
   video whose title and description both match appears once, reporting the
   stronger field.

   substring_only replaces exact_only: literal matching over the same field
   list, with no fuzzy and no transcript tiers.

   p_sort_by is relevance (default), published_at or title. Sorting by anything
   other than relevance discards the tier ordering, which is what the request
   means: the newest of whatever matched. p_desc has no effect on relevance,
   which is always best-first.

   match_tier 2 = full-text hit, 1 = fuzzy title, 0 = transcript hit with
   start_ms for click-to-seek. matched_by is the mode; matched_field is which
   of the fields above it matched in.';

COMMENT ON FUNCTION public.search_all_hits(text, text[], text, regconfig, boolean, boolean, text, boolean) IS
  'Every search hit, ranked and sorted, unpaged. The single definition of what
   matches and in what order.

   Split out of search_content in 0014 so that a count could be exact without
   a second copy of these branches drifting from the first. Nothing should
   re-implement this; the paged and counting wrappers are thin.

   One full-text branch per field rather than one over a weighted vector:
   a field list cannot be filtered against a mixed vector, and the branch is
   what knows which text to highlight and report.

   The fuzzy branches use strict word similarity (''query <% title''), gated by
   pg_trgm.strict_word_similarity_threshold and served by the GIN trigram
   index. See 0017 for why the 0.3 floor they replaced was not above the
   noise.

   Sorting lives here rather than in the paging wrapper because LIMIT happens
   after ORDER BY: sorting outside would reorder whichever rows relevance had
   already chosen. The keys are expressed as guarded CASE terms rather than
   dynamic SQL, which is a deliberate trade - see the 0019 header.';
