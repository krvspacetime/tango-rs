-- ---------------------------------------------------------------------------
-- Transcript search: parse the caller's terms once
--
-- `search_transcripts` was correct but paid a cost proportional to the *match
-- set* rather than to the page: the `matched_terms` subplan re-derived the
-- caller's lexemes with `to_tsvector` and a `to_tsquery` for every candidate
-- row, when the same lexemes are already known once per call. Measured with
-- EXPLAIN on a five-term query matching 5,216 cues, that subplan cost 0.010 ms
-- a row, about 50 ms of a 145 ms call.
--
-- Both the any-term match expression and the count already parse the query
-- once; `matched_terms` was the one place that did not. It now counts against
-- `v_terms`, a `tsquery[]` built once from the same lexemes, which drops the
-- per-row cost to ~0.002 ms. The five-term call measured ~145 ms -> ~90 ms; a
-- query returning a page or so - the common case - is unaffected either way.
--
-- What is returned - columns, order, the match and the count - is unchanged.
-- The ordering keys and the snippet are the same expressions in the same shape
-- as 0020; only where `matched_terms` gets its lexemes moves. `ts_headline` is
-- deliberately left in the `hits` projection: the planner keeps it above the
-- top-N sort, so a snippet is already built for the page and not for every
-- match, and moving it would be a change with nothing to gain.
-- ---------------------------------------------------------------------------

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
    -- The caller's terms, parsed once here rather than once per row below.
    --
    -- `matched_terms` counts these against a row's `tsv`. They are the same
    -- lexemes the any-term match is built from, so the count means the same
    -- thing whether the match is any-term or all-term, and stopwords are
    -- already gone - `to_tsvector` drops them, leaving only the terms a caller
    -- can expect to see matched.
    v_terms tsquery[];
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
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= ... ') AS snippet,
               ts_rank_cd(t.tsv, v_query) AS rank,
               -- How many of the caller's terms this row actually satisfies.
               --
               -- Counted per lexeme against the array parsed once above, not by
               -- re-parsing `p_query` for every row, so the cost is a scan of a
               -- few in-memory tsqueries rather than a `to_tsvector` and a
               -- `to_tsquery` per candidate.
               (SELECT count(*)
                  FROM unnest(v_terms) AS term(tsq)
                 WHERE t.tsv @@ term.tsq) AS matched_terms,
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

COMMENT ON FUNCTION public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean) IS
  'One page of matching transcript utterances, ranked. The whole of
   /transcripts/search, which used to assemble this as a SQL string per request.

   matched_terms is the relevance number and leads the default order; rank is
   ts_rank_cd cover density, a tie-break within a term count and not comparable
   across queries. Snippets come from the expression that decided the match, so
   they always carry their highlight.

   The caller''s terms are parsed once per call and counted per row against that
   array, so matched_terms does not re-parse the query for every candidate.';
