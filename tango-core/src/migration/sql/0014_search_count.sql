-- 0014: an exact count for search, from the same function that produces the page.
--
-- `search_content` does its own paging, so a caller had no way to know the
-- total number of matches - which is what a pager needs. The obvious fix is a
-- second function that counts, and the obvious problem with that is that it is
-- a *second* copy of the four search branches, free to drift from the first.
-- The reference implementation hit exactly this and solved it with a
-- `search_content_count` RPC written alongside the search RPC.
--
-- So instead of copying anything, this splits the existing function in two:
--
--   search_all_hits()   the branches. One definition, one ranking.
--   search_content()    orders and pages. No branches.
--   search_content_count()  counts what search_all_hits() returns.
--
-- The page and the total now come from the same query by construction, so they
-- cannot disagree - which is a stronger guarantee than "we wrote both and
-- checked they matched".
--
-- A composite type rather than `RETURNS TABLE` on purpose. `RETURNS TABLE`
-- turns its column names into plpgsql variables, which is what forced the
-- original to route every UNION through a derived table `h` purely to qualify
-- its ORDER BY. `RETURNS SETOF <composite>` does not, so the branches are
-- ordinary SQL again. The derived table is kept anyway where it is still doing
-- real work, and `rank` is still avoided as a name for the same reason it
-- always was: PostgreSQL parses it as the window function.
--
-- A side benefit: the function that features actually change is now
-- `search_all_hits`, and it is stable. The last four migrations each had to
-- re-issue the whole 200-line body because the branches lived in the same
-- place as the paging.

DROP FUNCTION IF EXISTS public.search_content(text, int, int, boolean, text, regconfig, boolean, boolean);

-- The row type. Named once so the two functions cannot disagree about its
-- shape, which is the same reason the function body is not duplicated.
CREATE TYPE public.search_hit AS (
    id text,
    channel_id text,
    title text,
    description text,
    thumbnail_url text,
    published_at timestamptz,
    source text,
    score float4,
    match_tier int,
    matched_by text,
    snippet text,
    start_ms integer
);

-- Every hit, in ranking order, unpaged.
CREATE FUNCTION public.search_all_hits(
    search_query text,
    exact_only boolean DEFAULT false,
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    include_transcripts boolean DEFAULT true
)
RETURNS SETOF public.search_hit
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    -- Computed once. The original called websearch_to_tsquery four times, and
    -- `NOT (fts @@ ...)` re-evaluated the match for every row.
    v_query tsquery;
    -- The same terms, ORed. Used only to locate a cue, never to decide whether
    -- a document matches. See the note at the cue subquery.
    v_broad tsquery;
    v_fuzzy boolean;
    v_transcripts boolean;
BEGIN
    v_query := websearch_to_tsquery(text_config, search_query);
    v_fuzzy := include_fuzzy;
    v_transcripts := include_transcripts;

    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    -- Built after the empty check: tsvector_to_array has no tsquery overload,
    -- so the lexemes come from the tsvector of the same text, which carries the
    -- same set. A query of only stop words yields none, the aggregate returns
    -- NULL, and to_tsquery is strict - so v_broad is NULL, matches no cue, and
    -- start_ms stays NULL.
    v_broad := (
        SELECT to_tsquery(text_config, string_agg(quote_literal(lexeme), ' | '))
        FROM unnest(tsvector_to_array(to_tsvector(text_config, search_query))) AS lexeme
    );

    IF exact_only THEN
        -- Literal substring match, ranked by word_similarity so that a closer
        -- title sorts first. No transcript branch: `exact_only` is a request
        -- for a literal title match, and reaching into ninety minutes of prose
        -- to find the same string is not what it asks for.
        RETURN QUERY
        SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
               h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet,
               h.start_ms
        FROM (
            SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
                   v.description AS description,
                   v.thumbnail_url AS thumbnail_url,
                   v.published_at AS published_at,
                   'video'::text AS source,
                   word_similarity(search_query, v.title) AS score,
                   2 AS match_tier,
                   'substring'::text AS matched_by,
                   v.title AS snippet,
                   NULL::integer AS start_ms
            FROM public.videos v
            WHERE v.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

            UNION ALL

            SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
                   p.published_at, 'playlist'::text,
                   word_similarity(search_query, p.title), 2, 'substring'::text,
                   p.title, NULL::integer
            FROM public.playlists p
            WHERE p.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
        ) h
        ORDER BY h.score DESC, h.source, h.title;
        RETURN;
    END IF;

    RETURN QUERY
    SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
           h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet,
           h.start_ms
    FROM (
        -- Full-text matches, videos. Tier 2.
        SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
               v.description AS description,
               v.thumbnail_url AS thumbnail_url,
               v.published_at AS published_at,
               'video'::text AS source,
               ts_rank(v.fts, v_query) AS score,
               2 AS match_tier,
               'fts'::text AS matched_by,
               ts_headline(text_config, v.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … ')
                 AS snippet,
               NULL::integer AS start_ms
        FROM public.videos v
        WHERE v.fts @@ v_query
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Full-text matches, playlists. Tier 2.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               ts_rank(p.fts, v_query), 2, 'fts'::text,
               ts_headline(text_config, p.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … '),
               NULL::integer
        FROM public.playlists p
        WHERE p.fts @@ v_query
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)

        UNION ALL

        -- Transcript documents. Tier 0, and the only branch that produces a
        -- seek position. One row per (video, language, source).
        SELECT d.video_id, v.channel_id, v.title, v.description,
               v.thumbnail_url, v.published_at, 'transcript'::text,
               ts_rank(d.tsv, v_query), 0, 'transcript'::text,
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
                LIMIT 1)
        FROM public.video_transcript_documents d
        JOIN public.videos v ON v.id = d.video_id
        WHERE v_transcripts
          AND d.tsv @@ v_query
          -- Same suppression as the fuzzy branches: if the video's own metadata
          -- matched, that is the stronger result and this row is duplication.
          AND NOT (v.fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only videos. Excluded when they also matched the text index,
        -- because the tier ordering would otherwise show them twice. Tier 1.
        --
        -- word_similarity, not similarity. `similarity` compares the whole
        -- title against the query, so a short query against a 40-character
        -- title scores ~0.12 and the threshold of 0.3 was unreachable in
        -- practice. word_similarity scores the best matching extent instead.
        --
        -- This form does not use the trigram GIN index, which supports
        -- `similarity() > x` and the `%>` operator rather than this function.
        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               word_similarity(search_query, v.title), 1, 'fuzzy'::text,
               v.title, NULL::integer
        FROM public.videos v
        WHERE v_fuzzy
          AND word_similarity(search_query, v.title) > 0.3
          AND NOT (v.fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only playlists. A lower bar than videos: playlist titles are
        -- usually long, so even word_similarity penalises them for it. Tier 1.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               word_similarity(search_query, p.title), 1, 'fuzzy'::text,
               p.title, NULL::integer
        FROM public.playlists p
        WHERE v_fuzzy
          AND word_similarity(search_query, p.title) > 0.25
          AND NOT (p.fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
    ) h
    -- The three tiers, strongest first. Transcripts last because they are
    -- weaker evidence of a different kind: a title match says the video is
    -- *about* X, a transcript match says X was said somewhere in it.
    ORDER BY h.match_tier DESC, h.score DESC, h.source, h.title;
END;
$$;

-- One page of hits. Paging only; every rule about what matches and in what
-- order lives in search_all_hits.
CREATE FUNCTION public.search_content(
    search_query text,
    page_num int DEFAULT 1,
    page_size int DEFAULT 24,
    exact_only boolean DEFAULT false,
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    include_transcripts boolean DEFAULT true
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
        search_query, exact_only, p_channel_id, text_config, include_fuzzy, include_transcripts
    )
    LIMIT greatest(coalesce(page_size, 24), 1)
    OFFSET greatest(coalesce(v_offset, 0), 0);
END;
$$;

-- The exact number of matches, for a pager.
--
-- Deliberately counts search_all_hits() rather than reimplementing anything, so
-- the total and the page cannot disagree: they are the same query.
CREATE FUNCTION public.search_content_count(
    search_query text,
    exact_only boolean DEFAULT false,
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    include_transcripts boolean DEFAULT true
)
RETURNS bigint
LANGUAGE sql
STABLE
AS $$
    SELECT count(*)
    FROM public.search_all_hits(
        search_query, exact_only, p_channel_id, text_config, include_fuzzy, include_transcripts
    );
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, boolean, text, regconfig, boolean, boolean) IS
  'Unified search over videos, playlists and transcripts, one ranked page.

   What matches and in what order is entirely search_all_hits(); this only
   pages. For a total, call search_content_count() - it counts the same
   function, so the two cannot drift apart.

   match_tier 2 = title or description full-text hit
   match_tier 1 = fuzzy title match
   match_tier 0 = transcript full-text hit, with start_ms for click-to-seek

   include_fuzzy defaults to true because trigram matching has a noise floor:
   a nonsense query like ''zzzznotathing'' scores 0.357 against unrelated
   titles, against 0.400 for a genuine typo (''spder man'').

   include_transcripts is separate from include_fuzzy on purpose: transcript
   matching is real full-text and is precise, so --no-fuzzy should not discard
   it along with the noisy tier.';

COMMENT ON FUNCTION public.search_all_hits(text, boolean, text, regconfig, boolean, boolean) IS
  'Every search hit, ranked, unpaged. The single definition of what matches.

   Split out of search_content in 0014 so that a count could be exact without
   a second copy of these branches drifting from the first. Nothing should
   re-implement this; the paged and counting wrappers are thin.';

COMMENT ON FUNCTION public.search_content_count(text, boolean, text, regconfig, boolean, boolean) IS
  'Exact number of hits for a search. Counts search_all_hits(), so it cannot
   disagree with the page search_content() returns.';
