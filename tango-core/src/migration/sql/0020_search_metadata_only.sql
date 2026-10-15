-- 0020: metadata search stops reaching transcripts, and transcript search
-- becomes a function of its own.
--
-- Two problems, one cause: `/search` and `/transcripts/search` were two
-- implementations of one question, and they did not agree.
--
-- ## `search_all_hits` loses the transcript tier
--
-- `p_search_in` accepted 'transcript', which made the tier reachable by
-- accident: whether a query could find a video by what was *said* depended on
-- which videos happened to have been fetched. On the dev corpus that is 40 of
-- 8,748 videos, so the same query returned different results as fetching
-- progressed - a property no ranking should have.
--
-- It also had a second defect the tier hid. The transcript branch picked its
-- seek position with
--
--     ORDER BY (c.tsv @@ v_query) DESC, ts_rank(c.tsv, v_broad) DESC, start_ms
--
-- while `/transcripts/search` ranked with `matched_terms DESC, rank DESC,
-- start_ms`. Two endpoints, two definitions of "where was this said", and for a
-- multi-term query they could point the same video at two different moments.
-- Removing the tier removes the possibility rather than the symptom.
--
-- What is lost: `?q=root+canal` over the dev corpus returns five videos, all
-- five of them only in their transcripts. They are still found, at
-- `/transcripts/search?q=root+canal`, which is the endpoint whose whole job is
-- to be honest about position and rank.
--
-- `match_tier` keeps 0 in its type and can no longer produce it. The column is
-- not renumbered: 1 and 2 stay 1 and 2, so a stored value or a client that
-- compares against them keeps working.
--
-- ## `search_transcripts` exists
--
-- `/transcripts/search` built a large SQL string in Rust on every request -
-- the match expression, the term count, the snippet options, the sort, the
-- page and a second statement to count the page. All of that is now here, where
-- the rest of the search already lives, and the service calls two functions.
--
-- The ranking is unchanged from the endpoint: `matched_terms` first, then
-- cover density, then position. `rank` remains cover density and remains a
-- tie-break only; see the docs for why it is not comparable across queries.


-- Dropped by their full signatures, then replaced rather than created. 0019's
-- DROP lines list six and eight arguments to functions that now take eight and
-- ten, so they match nothing and do nothing: `DROP ... IF EXISTS` against a
-- wrong signature is a silent no-op, and the CREATE then fails on the existing
-- function.
DROP FUNCTION IF EXISTS public.search_content(text, int, int, text[], text, regconfig, boolean, boolean, text, boolean);
DROP FUNCTION IF EXISTS public.search_all_hits(text, text[], text, regconfig, boolean, boolean, text, boolean);

CREATE OR REPLACE FUNCTION public.search_all_hits(
    search_query text,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags'],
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
    v_title := 'title' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags']));
    v_desc_field := 'description' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags']));
    v_tags := 'tags' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags']));
    v_fuzzy := include_fuzzy;

    IF NOT (v_title OR v_desc_field OR v_tags) THEN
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
    -- parameter. No fuzzy branch, as before:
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

    -- --- full text, fuzzy ---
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
    -- strongest field first. Two tiers remain - full text, then fuzzy - where
    -- there were three.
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
CREATE OR REPLACE FUNCTION public.search_content(
    search_query text,
    page_num int DEFAULT 1,
    page_size int DEFAULT 24,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags'],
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
  'Unified search over videos and playlists, one ranked and sorted page.

   What matches, in what order, and under which sort is entirely
   search_all_hits(); this only pages. For a total, call search_content_count()
   - it counts the same function, so the two cannot drift apart.

   p_search_in is which text may match: title, description, tags. It defaults
   to all three. A field that is left out is not searched, and a video whose
   title and description both match appears once, reporting the stronger field.

   Transcripts are not searched here and cannot be reached with `in`. They are
   a separate body of text with their own endpoint, their own ranking and their
   own seek positions - search_transcripts(), reached at /transcripts/search.
   Whether a video is findable by what was said in it used to depend on which
   videos happened to have been fetched, which is not something a result should
   depend on.

   substring_only replaces exact_only: literal matching over the same field
   list, with no fuzzy tier.

   p_sort_by is relevance (default), published_at or title. Sorting by anything
   other than relevance discards the tier ordering, which is what the request
   means: the newest of whatever matched. p_desc has no effect on relevance,
   which is always best-first.

   match_tier 2 = full-text hit, 1 = fuzzy title. Tier 0 was a transcript hit
   and is no longer produced; the numbering is unchanged so that stored values
   and clients comparing against them keep working. matched_by is the mode;
   matched_field is which of the fields above it matched in.';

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

-- ---------------------------------------------------------------------------
-- Transcript search
--
-- The cue-level search, moved out of the API and in here with the rest of it.
--
-- One row per matching utterance, ranked by how many of the caller's terms it
-- contains. That integer leads because the float cannot: ranked alone,
-- `ts_rank` over an all-term query gave every row an identical 1e-20 whenever
-- no cue held every term - `dark root basin`, where "basin" appears nowhere in
-- the corpus - and the order became arbitrary. `rank` is cover density and is a
-- tie-break within a term count, nothing more.
--
-- The snippet is built from the expression that decided the match rather than
-- from the all-term query. Headlined against all-term, `ts_headline` looks for
-- a fragment holding every term, finds none in a one-of-three row, and falls
-- back to the opening words - which is how a cue containing "root" came back
-- with a snippet that did not.
--
-- p_sort_by is a *value*, never an identifier: each key is a guarded CASE, so
-- an unknown one falls through to relevance instead of being spliced into the
-- query. ASC and DESC cannot be a parameter either, so each key appears twice.
-- ---------------------------------------------------------------------------
DROP FUNCTION IF EXISTS public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean);
DROP FUNCTION IF EXISTS public.count_transcripts(text, boolean, text, text, text);

CREATE OR REPLACE FUNCTION public.search_transcripts(
    p_query text,
    p_limit int DEFAULT 24,
    p_offset int DEFAULT 0,
    p_require_all boolean DEFAULT false,
    p_video_id text DEFAULT NULL,
    p_lang text DEFAULT NULL,
    p_source text DEFAULT NULL,
    p_sort_by text DEFAULT 'rank',
    p_sort_desc boolean DEFAULT true
)
RETURNS TABLE (
    video_id text,
    video_title text,
    lang text,
    source text,
    cue_index integer,
    start_ms integer,
    end_ms integer,
    content text,
    snippet text,
    rank real,
    matched_terms bigint,
    published_at timestamptz,
    view_count bigint
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_query tsquery;
    -- Any-term by default, all-term on request.
    --
    -- The OR form is built from the lexemes of the query rather than by
    -- splicing " OR " into the user's text, which would break a quoted phrase
    -- into two unrelated ones. Each lexeme is quoted, since tsquery treats `:`
    -- and `(` as syntax and a lexeme like `c++` would otherwise be a parse
    -- error.
    v_match tsquery;
    v_sort text;
    v_desc boolean;
BEGIN
    IF p_query IS NULL OR btrim(p_query) = '' THEN
        RETURN;
    END IF;

    v_sort := lower(btrim(coalesce(p_sort_by, 'rank')));
    IF v_sort NOT IN ('rank', 'published_at', 'view_count', 'start_ms') THEN
        RAISE EXCEPTION 'unknown transcript sort key: %', p_sort_by
            USING HINT = 'Expected one of: rank, published_at, view_count, start_ms';
    END IF;
    v_desc := coalesce(p_sort_desc, true);

    IF p_require_all THEN
        v_query := websearch_to_tsquery('english', p_query);
    ELSE
        SELECT to_tsquery('english', string_agg(quote_literal(lexeme), ' | '))
          INTO v_match
          FROM unnest(tsvector_to_array(to_tsvector('english', p_query))) AS lexeme;
        v_query := coalesce(v_match, websearch_to_tsquery('english', p_query));
    END IF;

    IF v_query IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY
    WITH hits AS (
        SELECT t.video_id,
               v.title AS video_title,
               t.lang,
               t.source,
               t.cue_index,
               t.start_ms,
               t.end_ms,
               t.content,
               ts_headline('english', t.content, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … ') AS snippet,
               ts_rank_cd(t.tsv, v_query) AS rank,
               -- How many of the caller's terms this row actually satisfies.
               --
               -- Counted per lexeme rather than derived from the query tree, so
               -- it means the same thing whether the match is any-term or
               -- all-term, and so stopwords are already gone: to_tsvector drops
               -- them, leaving only the terms a caller can expect to see
               -- matched.
               (SELECT count(*)
                  FROM unnest(tsvector_to_array(to_tsvector('english', p_query))) AS q(lexeme)
                 WHERE t.tsv @@ to_tsquery('english', q.lexeme)) AS matched_terms,
               v.published_at,
               v.view_count
        FROM public.video_transcripts t
        JOIN public.videos v ON v.id = t.video_id
        WHERE t.tsv @@ v_query
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
    )
    SELECT h.video_id,
           h.video_title,
           h.lang,
           h.source,
           h.cue_index,
           h.start_ms,
           h.end_ms,
           h.content,
           h.snippet,
           h.rank,
           h.matched_terms,
           h.published_at,
           h.view_count
    FROM hits h
    -- Relevance means "how many terms matched", so that leads rather than the
    -- float. When something else is chosen it leads instead, with relevance as
    -- the tie-break and start_ms after that, so two calls asking for the same
    -- page get the same page in the same order.
    ORDER BY
        CASE WHEN v_sort = 'rank' THEN h.matched_terms END DESC NULLS LAST,
        CASE WHEN v_sort = 'rank' THEN h."rank" END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND v_desc THEN h.published_at END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND NOT v_desc THEN h.published_at END ASC NULLS LAST,
        CASE WHEN v_sort = 'view_count' AND v_desc THEN h.view_count END DESC NULLS LAST,
        CASE WHEN v_sort = 'view_count' AND NOT v_desc THEN h.view_count END ASC NULLS LAST,
        CASE WHEN v_sort = 'start_ms' AND v_desc THEN h.start_ms END DESC NULLS LAST,
        CASE WHEN v_sort = 'start_ms' AND NOT v_desc THEN h.start_ms END ASC NULLS LAST,
        h.matched_terms DESC,
        h."rank" DESC NULLS LAST,
        h.start_ms ASC
    LIMIT greatest(coalesce(p_limit, 24), 0)
    OFFSET greatest(coalesce(p_offset, 0), 0);
END;
$$;

-- The total for the same filter, so a page and its count cannot disagree.
CREATE OR REPLACE FUNCTION public.count_transcripts(
    p_query text,
    p_require_all boolean DEFAULT false,
    p_video_id text DEFAULT NULL,
    p_lang text DEFAULT NULL,
    p_source text DEFAULT NULL
)
RETURNS bigint
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_query tsquery;
    v_match tsquery;
BEGIN
    IF p_query IS NULL OR btrim(p_query) = '' THEN
        RETURN 0;
    END IF;

    IF p_require_all THEN
        v_query := websearch_to_tsquery('english', p_query);
    ELSE
        SELECT to_tsquery('english', string_agg(quote_literal(lexeme), ' | '))
          INTO v_match
          FROM unnest(tsvector_to_array(to_tsvector('english', p_query))) AS lexeme;
        v_query := coalesce(v_match, websearch_to_tsquery('english', p_query));
    END IF;

    IF v_query IS NULL THEN
        RETURN 0;
    END IF;

    RETURN (
        SELECT count(*)
        FROM public.video_transcripts t
        JOIN public.videos v ON v.id = t.video_id
        WHERE t.tsv @@ v_query
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
    );
END;
$$;

COMMENT ON FUNCTION public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean) IS
  'One page of matching transcript utterances, ranked. The whole of
   /transcripts/search, which used to assemble this as a SQL string per request.

   matched_terms is the relevance number and leads the default order; rank is
   ts_rank_cd cover density, a tie-break within a term count and not comparable
   across queries. Snippets come from the expression that decided the match, so
   they always carry their highlight.';

COMMENT ON FUNCTION public.count_transcripts(text, boolean, text, text, text) IS
  'How many utterances match. Counts the same filter as search_transcripts, so
   a page and its total cannot drift apart.';