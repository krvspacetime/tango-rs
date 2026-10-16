-- ---------------------------------------------------------------------------
-- Transcript search: discussion density, and a require_all that is not a trap
--
-- Two changes, both measured on the sample before being written down.
--
-- 1. context_matches was a +-30 s window and barely discriminated. For
--    `dark root basin` each video's window peaked at 2 while some videos had 18
--    matching cues, so 119 of 165 rows scored 1 and the tie-break above `rank`
--    was close to a coin toss. Widening the window does not just rescale it -
--    the curve changes shape, and the shape is what makes it useful:
--
--        window   rows by score
--        +-30s    1:119  2:32   3:11   4:2   5:1
--        +-120s   1:84   2:34   3:23   4:8   5:14  6:2
--        +-300s   1:53   2:46   3:25   4:9   5:11  6:10  7:9  9:1  12:1
--
--    +-300 s is chosen because it is where the tail appears: a handful of
--    passages in a two-hour podcast carry eight or more mentions in ten
--    minutes, which is what "this segment is about the term" looks like in this
--    corpus. Thirty seconds was measuring the wrong thing - whether the
--    *speaker* said it twice in one breath, which the utterance merge in
--    f5aa277 had already removed from the stored rows.
--
-- 2. require_all demanded every term in the same cue, so `dark root basin`
--    returned nothing - not because no video says it, but because no sixteen-word
--    utterance contains all three. That phrase genuinely appears in no
--    utterance in this corpus; the honest answer to it is zero, not 165 rows
--    that each matched one third of it.
--
--    require_all is now tested where the terms can actually co-occur, in the
--    video's deduplicated body, and the cue scan stays any-term. So a video
--    whose transcript discusses "aaron abandon" - verified to exist as a pair in
--    no cue - returns its cues, with matched_terms naming how much of the query
--    each one carries and ordering them accordingly.
--
--    There is deliberately no fallback to any-term when nothing satisfies the
--    strict query. Silently returning the whole loose set is the failure this
--    flag exists to prevent, and total=0 is predictable, whereas a total that
--    silently means something else depending on whether the phrase exists is
--    not.
--
-- Both forms of the query come from one function, so a page and its total cannot
-- resolve them differently - and they cannot drift when a third is needed.
--
-- Signatures change, so the functions are dropped and recreated rather than
-- replaced - and dropped by their full signatures, because DROP ... IF EXISTS
-- against the wrong argument list is a silent no-op rather than an error.
-- ---------------------------------------------------------------------------

-- Both query forms in one place. The strict form is what a video must satisfy
-- under require_all; the loose form is what the cue scan always uses; and the
-- lexemes behind it, which is what matched_terms counts against.
--
-- `ts_delete(tsv, lex)` removes lexemes, and `length(tsvector)` is a lexeme
-- *count* rather than a character count, so the difference between the two
-- lengths is the number of distinct query lexemes the cue contains - which is
-- one function call per row instead of a subquery per row.
CREATE OR REPLACE FUNCTION public.transcript_query_terms(p_query text)
RETURNS TABLE (strict_q tsquery, loose_q tsquery, lex text[])
LANGUAGE sql
STABLE
SET search_path = ''
AS $$
  SELECT websearch_to_tsquery('english', coalesce(p_query, '')),
         CASE WHEN array_length(lex, 1) IS NULL THEN NULL
              ELSE to_tsquery('simple',
                    (SELECT string_agg('''' || replace(x, '''', '''''') || '''', ' | ')
                       FROM unnest(lex) AS x))
         END,
         lex
  FROM (SELECT tsvector_to_array(to_tsvector('english', coalesce(p_query, ''))) AS lex) l
$$;

DROP FUNCTION IF EXISTS public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean, boolean);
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
SET search_path = ''
AS $$
DECLARE
    v_loose tsquery;
    v_strict tsquery;
    v_lex text[];
    v_exact tsquery;
    v_sort text;
    v_desc boolean;
BEGIN
    SELECT loose_q, strict_q, lex
      INTO v_loose, v_strict, v_lex
      FROM public.transcript_query_terms(p_query);

    IF v_loose IS NULL THEN
        RETURN;
    END IF;

    v_sort := lower(btrim(coalesce(p_sort_by, 'rank')));
    IF v_sort NOT IN ('rank', 'published_at', 'view_count', 'start_ms') THEN
        RAISE EXCEPTION 'unknown transcript sort key: %', p_sort_by
            USING HINT = 'Expected one of: rank, published_at, view_count, start_ms';
    END IF;
    v_desc := coalesce(p_sort_desc, true);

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
               ts_rank_cd(t.tsv, v_loose) AS rank,
               -- Distinct query lexemes this cue carries. Always the loose
               -- count: under require_all it is what says how much of the query
               -- each cue of a qualifying video actually holds.
               (length(t.tsv) - length(ts_delete(t.tsv, v_lex)))::bigint AS matched_terms,
               -- How densely this moment is discussed: matching cues within
               -- +-300 s of this one, same video and track. A wide window,
               -- because the question is "is this passage about the term", and
               -- that plays out over minutes rather than seconds.
               count(*) OVER (
                   PARTITION BY t.video_id, t.lang, t.source
                   ORDER BY t.start_ms
                   RANGE BETWEEN 300000 PRECEDING AND 300000 FOLLOWING
               ) AS context_matches,
               v.published_at,
               v.view_count
        FROM public.video_transcripts t
        JOIN public.videos v ON v.id = t.video_id
        WHERE t.tsv @@ v_loose
          AND (NOT p_exact OR to_tsvector('simple', t.content) @@ v_exact)
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
          -- The all-term test, asked where the terms can co-occur. A cue scan
          -- cannot be the test: that is the bug this replaces. Probed through
          -- the document table's GIN, only for the tracks of this row's video,
          -- so a manual track in another language cannot qualify a video.
          AND (NOT p_require_all OR EXISTS (
              SELECT 1 FROM public.video_transcript_documents d
              WHERE d.video_id = t.video_id
                AND d.lang = t.lang
                AND d.source = t.source
                AND d.tsv @@ v_strict))
    ),
    -- The page is settled here, before any snippet exists. The window function
    -- above stops the planner from lifting ts_headline over the top-N sort on
    -- its own - measured, it then ran for every match rather than the page.
    page AS (
        SELECT * FROM hits h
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
           -- Headlined against the loose query, so a hit always carries the
           -- match that put it in this set.
           ts_headline('english', p.content, v_loose,
                       'StartSel=», StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
           p.rank,
           p.matched_terms,
           p.context_matches,
           p.published_at,
           p.view_count
    FROM page p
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

DROP FUNCTION IF EXISTS public.count_transcripts(text, boolean, text, text, text, boolean);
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
SET search_path = ''
AS $$
DECLARE
    v_loose tsquery;
    v_strict tsquery;
    v_exact tsquery;
BEGIN
    SELECT loose_q, strict_q
      INTO v_loose, v_strict
      FROM public.transcript_query_terms(p_query);

    IF v_loose IS NULL THEN
        RETURN 0;
    END IF;

    IF p_exact THEN
        v_exact := phraseto_tsquery('simple', p_query);
    END IF;

    RETURN (
        SELECT count(*)
        FROM public.video_transcripts t
        WHERE t.tsv @@ v_loose
          AND (NOT p_exact OR to_tsvector('simple', t.content) @@ v_exact)
          AND (p_video_id IS NULL OR t.video_id = p_video_id)
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
          AND (NOT p_require_all OR EXISTS (
              SELECT 1 FROM public.video_transcript_documents d
              WHERE d.video_id = t.video_id
                AND d.lang = t.lang
                AND d.source = t.source
                AND d.tsv @@ v_strict))
    );
END;
$$;

-- ---------------------------------------------------------------------------
-- search_video_transcript: every match in one video, for "5 more matches" below
-- a result. The `video_id` filter on the main endpoint already returns a
-- video's matching cues; this adds what that cannot - a sequential `moment`
-- number, so a client can group the rolling repeats around one mention without
-- recomputing the gap itself.
--
-- One row per matching cue in playback order, capped at 200.
-- ---------------------------------------------------------------------------
DROP FUNCTION IF EXISTS public.search_video_transcript(text, text, text, text);
CREATE OR REPLACE FUNCTION public.search_video_transcript(
    p_video_id text,
    p_query text,
    p_lang text DEFAULT NULL,
    p_source text DEFAULT NULL
)
RETURNS TABLE (
    cue_index integer,
    start_ms integer,
    end_ms integer,
    content text,
    snippet text,
    matched_terms bigint,
    moment integer,
    url text
)
LANGUAGE plpgsql
STABLE
SET search_path = ''
AS $$
DECLARE
    v_loose tsquery;
    v_lex text[];
BEGIN
    SELECT loose_q, lex
      INTO v_loose, v_lex
      FROM public.transcript_query_terms(p_query);

    IF v_loose IS NULL OR p_video_id IS NULL THEN
        RETURN;
    END IF;

    RETURN QUERY
    WITH matched AS (
        SELECT t.cue_index,
               t.start_ms,
               t.end_ms,
               t.content,
               (length(t.tsv) - length(ts_delete(t.tsv, v_lex)))::bigint AS matched_terms
        FROM public.video_transcripts t
        WHERE t.video_id = p_video_id
          AND (p_lang IS NULL OR t.lang = p_lang)
          AND (p_source IS NULL OR t.source = p_source)
          AND t.tsv @@ v_loose
    ),
    -- Marked in its own step: Postgres forbids nesting one window function
    -- inside another, so the lag cannot be computed inside the running sum.
    gapped AS (
        SELECT m.*,
               coalesce(m.start_ms - lag(m.start_ms) OVER (ORDER BY m.start_ms) > 10000,
                        true) AS new_moment
        FROM matched m
    )
    SELECT g.cue_index,
           g.start_ms,
           g.end_ms,
           g.content,
           ts_headline('english', g.content, v_loose,
                       'StartSel=», StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2'),
           g.matched_terms,
           -- A mention more than 10 s after the previous one is a new moment.
           (sum(g.new_moment::int) OVER (ORDER BY g.start_ms))::integer AS moment,
           'https://www.youtube.com/watch?v=' || p_video_id
             || '&t=' || (g.start_ms / 1000) || 's'
    FROM gapped g
    ORDER BY g.start_ms
    LIMIT 200;
END;
$$;

COMMENT ON FUNCTION public.transcript_query_terms(text) IS
  'The two forms a transcript query takes, built once. strict_q is what a video
   must satisfy under require_all - all terms, plus whatever "phrases", -negation
   and OR websearch_to_tsquery understood. loose_q is every lexeme OR''d, and is
   what the cue scan always uses, because a cue can hold one term of a phrase the
   video discusses. lex is what matched_terms counts against.

   loose_q is NULL when the query reduces to nothing but stop words, which every
   caller treats as "match nothing" rather than as an empty tsquery.';

COMMENT ON FUNCTION public.search_video_transcript(text, text, text, text) IS
  'Every matching cue in one video, in playback order, each with a sequential
   moment number: cues more than 10 s apart begin a new moment, so the rolling
   repeats around one mention can be grouped by the caller. Capped at 200 rows.';

COMMENT ON FUNCTION public.search_transcripts(text, int, int, boolean, text, text, text, text, boolean, boolean) IS
  'One page of matching transcript utterances, ranked. matched_terms (distinct
   query terms in the cue) leads the order, then context_matches (matching cues
   within +-300 s, a discussion-density signal), then cover density.

   p_require_all is satisfied at video level, against the deduplicated body,
   because no sixteen-word utterance can be expected to hold a phrase that the
   transcript discusses. There is no fallback: if no video satisfies it, the
   answer is zero cues. p_exact matches literally and adjacently.';

COMMENT ON FUNCTION public.count_transcripts(text, boolean, text, text, text, boolean) IS
  'How many utterances match. Resolves its query through transcript_query_terms,
   the same function the page uses, so a total and a page cannot disagree.';
