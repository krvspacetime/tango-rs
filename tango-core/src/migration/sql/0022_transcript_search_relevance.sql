-- ---------------------------------------------------------------------------
-- Transcript search: rank by discussion density, an exact-match opt-in, and a
-- snippet built only for the page
--
-- Three changes, all about *which* of the matching cues are worth returning
-- and what it costs to say which.
--
-- 1. Relevance. The default order was `matched_terms DESC, rank DESC,
--    start_ms ASC`. For a single-term query every row has matched_terms = 1,
--    so the order fell through to ts_rank_cd, which for one term is 0.1 x
--    occurrences and ignores spacing (see docs/transcript-search-review.md
--    section 7). That ranked a stutter above a considered mention: "race,
--    race, race, race" scored 0.4 and led the set.
--
--    The tie-break is now context_matches: how many matching cues sit within
--    +-30 s of this one, in the same video and track. That is a discussion
--    signal - the endpoint exists to answer "where was this said", and a cue
--    in the middle of a conversation about the term is a better answer than
--    an isolated one - and one speaker repeating a word cannot inflate it.
--    The review doc proposed exactly this (§7/§8). `rank` is kept below it,
--    so nothing that read the float loses it.
--
-- 2. Exact matching. p_exact (off by default) requires the query's words to
--    appear literally and adjacently, via phraseto_tsquery on the `simple`
--    configuration - no stemming, so ?q=racing&exact=true stops returning
--    cues whose only match is "race" or "races". The English index still
--    drives the scan (a stemmed match is a superset of the literal one) and
--    the literal phrase is a filter on the rows it returns. The snippet is
--    built on the same expression, so an exact hit highlights the literal
--    term rather than a stemmed neighbour the caller did not ask for.
--
-- 3. The snippet is built after the page is chosen. ts_headline is the
--    expensive part of a row, and the window function added by (1) stops the
--    planner from lifting it over the top-N sort on its own - measured, it
--    then ran for all 4,170 matches of 'game' rather than the 24 returned
--    (169 ms against 73 ms). The page is selected in `page` first and the
--    snippet is built in the outer projection over those 24 rows, so the cost
--    of a snippet is paid for a result, not for a candidate.
--
-- Signatures change - a new trailing parameter, and context_matches in the
-- result - so both functions are dropped and recreated rather than replaced.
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
    p_sort_desc boolean DEFAULT true,
    p_exact boolean DEFAULT false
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
    context_matches bigint,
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
    -- The caller's terms, parsed once here rather than once per row below.
    v_terms tsquery[];
    -- The literal, adjacent query for the exact opt-in, built once too.
    v_exact tsquery;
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

    v_terms := ARRAY(
        SELECT to_tsquery('english', quote_literal(lexeme))
        FROM unnest(tsvector_to_array(to_tsvector('english', p_query))) AS lexeme
    );

    IF p_exact THEN
        v_exact := phraseto_tsquery('simple', p_query);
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
               ts_rank_cd(t.tsv, v_query) AS rank,
               -- How many of the caller's terms this row actually satisfies.
               (SELECT count(*)
                  FROM unnest(v_terms) AS term(tsq)
                 WHERE t.tsv @@ term.tsq) AS matched_terms,
               -- How many matching cues are within +-30 s of this one in the
               -- same track. The relevance tie-break: a term mentioned once
               -- inside a conversation about it scores higher than the same
               -- term dropped once into an unrelated aside.
               count(*) OVER (
                   PARTITION BY t.video_id, t.lang, t.source
                   ORDER BY t.start_ms
                   RANGE BETWEEN 30000 PRECEDING AND 30000 FOLLOWING
               ) AS context_matches,
               v.published_at,
               v.view_count
        FROM public.video_transcripts t
        JOIN public.videos v ON v.id = t.video_id
        WHERE t.tsv @@ v_query
          -- Literal, adjacent match on request. `simple` does not stem, so
          -- "racing" is not satisfied by "race"; the words must also be
          -- adjacent, so a phrase query stays a phrase.
          AND (NOT p_exact OR to_tsvector('simple', t.content) @@ v_exact)
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
    ),
    -- The page is settled here, before any snippet exists. The subquery has a
    -- LIMIT, so the planner cannot pull it up into the projection below and
    -- ts_headline runs for the page rather than for every match.
    page AS (
        SELECT * FROM hits h
        -- Relevance means "how many terms matched, in how busy a
        -- neighbourhood", so both lead rather than the float. When something
        -- else is chosen it leads instead, with relevance as the tie-break,
        -- so two calls asking for the same page get the same page in the same
        -- order. The trailing columns make that order total: without them two
        -- cues that agree on every key above could swap between requests.
        ORDER BY
            CASE WHEN v_sort = 'rank' THEN h.matched_terms END DESC NULLS LAST,
            CASE WHEN v_sort = 'rank' THEN h.context_matches END DESC NULLS LAST,
            CASE WHEN v_sort = 'rank' THEN h."rank" END DESC NULLS LAST,
            CASE WHEN v_sort = 'published_at' AND v_desc THEN h.published_at END DESC NULLS LAST,
            CASE WHEN v_sort = 'published_at' AND NOT v_desc THEN h.published_at END ASC NULLS LAST,
            CASE WHEN v_sort = 'view_count' AND v_desc THEN h.view_count END DESC NULLS LAST,
            CASE WHEN v_sort = 'view_count' AND NOT v_desc THEN h.view_count END ASC NULLS LAST,
            CASE WHEN v_sort = 'start_ms' AND v_desc THEN h.start_ms END DESC NULLS LAST,
            CASE WHEN v_sort = 'start_ms' AND NOT v_desc THEN h.start_ms END ASC NULLS LAST,
            h.matched_terms DESC,
            h.context_matches DESC,
            h."rank" DESC NULLS LAST,
            h.start_ms ASC,
            h.video_id ASC,
            h.lang ASC,
            h.source ASC,
            h.cue_index ASC
        LIMIT greatest(coalesce(p_limit, 24), 0)
        OFFSET greatest(coalesce(p_offset, 0), 0)
    )
    SELECT p.video_id,
           p.video_title,
           p.lang,
           p.source,
           p.cue_index,
           p.start_ms,
           p.end_ms,
           p.content,
           -- Headline against whatever decided the match. ts_headline parses
           -- the document with the configuration it is given, so the
           -- configuration and the query have to agree: 'simple' with the
           -- literal phrase, or v_exact would never be found in an 'english'
           -- parse and the snippet would fall back to the opening words.
           ts_headline(CASE WHEN p_exact THEN 'simple'::regconfig ELSE 'english'::regconfig END,
                       p.content,
                       CASE WHEN p_exact THEN v_exact ELSE v_query END,
                       'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= ... ') AS snippet,
           p.rank,
           p.matched_terms,
           p.context_matches,
           p.published_at,
           p.view_count
    FROM page p
    -- A CTE scan carries no order of its own, so the page is ordered again
    -- here - over the 24 rows of the page, and only so the client sees them
    -- as they were selected.
    ORDER BY
        CASE WHEN v_sort = 'rank' THEN p.matched_terms END DESC NULLS LAST,
        CASE WHEN v_sort = 'rank' THEN p.context_matches END DESC NULLS LAST,
        CASE WHEN v_sort = 'rank' THEN p."rank" END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND v_desc THEN p.published_at END DESC NULLS LAST,
        CASE WHEN v_sort = 'published_at' AND NOT v_desc THEN p.published_at END ASC NULLS LAST,
        CASE WHEN v_sort = 'view_count' AND v_desc THEN p.view_count END DESC NULLS LAST,
        CASE WHEN v_sort = 'view_count' AND NOT v_desc THEN p.view_count END ASC NULLS LAST,
        CASE WHEN v_sort = 'start_ms' AND v_desc THEN p.start_ms END DESC NULLS LAST,
        CASE WHEN v_sort = 'start_ms' AND NOT v_desc THEN p.start_ms END ASC NULLS LAST,
        p.matched_terms DESC,
        p.context_matches DESC,
        p."rank" DESC NULLS LAST,
        p.start_ms ASC,
        p.video_id ASC,
        p.lang ASC,
        p.source ASC,
        p.cue_index ASC;
END;
$$;

CREATE OR REPLACE FUNCTION public.count_transcripts(
    p_query text,
    p_require_all boolean DEFAULT false,
    p_video_id text DEFAULT NULL,
    p_lang text DEFAULT NULL,
    p_source text DEFAULT NULL,
    p_exact boolean DEFAULT false
)
RETURNS bigint
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    v_query tsquery;
    v_match tsquery;
    v_exact tsquery;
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

    IF p_exact THEN
        v_exact := phraseto_tsquery('simple', p_query);
    END IF;

    RETURN (
        SELECT count(*)
        FROM public.video_transcripts t
        JOIN public.videos v ON v.id = t.video_id
        WHERE t.tsv @@ v_query
          AND (NOT p_exact OR to_tsvector('simple', t.content) @@ v_exact)
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
    );
END;
$$;

COMMENT ON FUNCTION public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean, boolean) IS
  'One page of matching transcript utterances, ranked. The whole of
   /transcripts/search, which used to assemble this as a SQL string per request.

   matched_terms is the distinct-term count and leads the default order;
   context_matches (matching cues within +-30 s) is the tie-break, a discussion
   signal rather than the ts_rank_cd occurrence count, which for one term is
   only how often the speaker repeated it. rank is kept as a lower tie-break.

   p_exact matches the query literally and adjacently (no stemming), so
   "racing" is not satisfied by "race".

   The page is selected before any snippet is built, so ts_headline runs for
   the returned rows rather than for every match. Snippets come from the
   expression that decided the match, so they always carry their highlight.';

COMMENT ON FUNCTION public.count_transcripts(text, boolean, text, text, text, boolean) IS
  'How many utterances match. Counts the same filter as search_transcripts, so
   a page and its total cannot drift apart.';
