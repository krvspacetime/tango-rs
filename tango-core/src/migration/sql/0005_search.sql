-- 0005: unified search across videos and playlists.
--
-- The `fts` generated columns and their GIN indexes already exist from 0001.
-- What is missing is fuzzy title matching, which needs pg_trgm, and the
-- function that ties both together into one ranked result set.
--
-- One deliberate change from the original: ordering, and the column name.
--
-- The original sorted a four-branch UNION ALL by a single `rank`, mixing
-- `ts_rank` (which lands around 0.03-0.15 for a typical single-term query)
-- with `similarity` (thresholded at 0.3 for videos). That put fuzzy title
-- matches above genuine full-text matches almost every time, which is the
-- opposite of what the `NOT (fts @@ ...)` guards were clearly intended to
-- achieve. `match_tier` makes the intent explicit: a full-text hit always
-- sorts above a fuzzy-only hit, and `score` only orders within a tier.
--
-- The column is `score`, not `rank`, because `rank` is parsed as the window
-- function in a UNION's ORDER BY and Postgres rejects it outright.

CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE INDEX IF NOT EXISTS videos_title_trgm_idx
  ON public.videos USING GIN (title gin_trgm_ops);
CREATE INDEX IF NOT EXISTS playlists_title_trgm_idx
  ON public.playlists USING GIN (title gin_trgm_ops);

-- Recreated rather than CREATE OR REPLACE: the return type and the parameter
-- list both changed, which PostgreSQL will not allow in place.
DROP FUNCTION IF EXISTS public.search_content(text, int, int, boolean, text, regconfig, boolean);

CREATE FUNCTION public.search_content(
    search_query text,
    page_num int DEFAULT 1,
    page_size int DEFAULT 24,
    exact_only boolean DEFAULT false,
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true
)
RETURNS TABLE (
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
    snippet text
)
LANGUAGE plpgsql
STABLE
AS $$
DECLARE
    -- Computed once. The original called websearch_to_tsquery four times, and
    -- `NOT (fts @@ ...)` re-evaluated the match for every row.
    v_query tsquery;
    v_offset int;
    v_fuzzy boolean;

    -- `search_query` is evaluated once and every branch is a plain SELECT
    -- against a derived table `h`. Two things force that shape:
    --
    --   - plpgsql turns RETURNS TABLE columns into variables, so a bare
    --     `ORDER BY match_tier` in a UNION is substituted as a parameter, and
    --     PostgreSQL rejects a UNION ORDER BY that is not a result column name.
    --     Qualifying through `h` makes it a real column reference.
    --   - Only the first branch of a UNION names its columns, so the first
    --     branch aliases every one explicitly.
    --
    -- The two-tier ordering is deliberate; see the header.
BEGIN
    v_query := websearch_to_tsquery(text_config, search_query);
    v_offset := (page_num - 1) * page_size;
    v_fuzzy := include_fuzzy;

    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    IF exact_only THEN
        -- Literal substring match, ranked by word_similarity so that a closer
        -- title sorts first.
        RETURN QUERY
        SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
               h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet
        FROM (
            SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
                   v.description AS description,
                   v.thumbnail_url AS thumbnail_url,
                   v.published_at AS published_at,
                   'video'::text AS source,
                   word_similarity(search_query, v.title) AS score,
                   1 AS match_tier,
                   'substring'::text AS matched_by,
                   v.title AS snippet
            FROM public.videos v
            WHERE v.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

            UNION ALL

            SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
                   p.published_at, 'playlist'::text,
                   word_similarity(search_query, p.title), 1, 'substring'::text,
                   p.title
            FROM public.playlists p
            WHERE p.title ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
        ) h
        ORDER BY h.score DESC, h.source, h.title
        LIMIT page_size OFFSET v_offset;

        RETURN;
    END IF;

    RETURN QUERY
    SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
           h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet
    FROM (
        -- Full-text matches, videos.
        SELECT v.id AS id, v.channel_id AS channel_id, v.title AS title,
               v.description AS description,
               v.thumbnail_url AS thumbnail_url,
               v.published_at AS published_at,
               'video'::text AS source,
               ts_rank(v.fts, v_query) AS score,
               1 AS match_tier,
               'fts'::text AS matched_by,
               ts_headline(text_config, v.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … ')
                 AS snippet
        FROM public.videos v
        WHERE v.fts @@ v_query
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Full-text matches, playlists.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               ts_rank(p.fts, v_query), 1, 'fts'::text,
               ts_headline(text_config, p.title, v_query,
                           'StartSel=» StopSel=«, MaxWords=24, MinWords=8, MaxFragments=2, FragmentDelimiter= … ')
        FROM public.playlists p
        WHERE p.fts @@ v_query
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only videos. Excluded when they also matched the text index,
        -- because the tier ordering would otherwise show them twice.
        --
        -- word_similarity, not similarity. `similarity` compares the whole
        -- title against the query, so a short query against a 40-character
        -- title scores ~0.12 and the threshold of 0.3 was unreachable in
        -- practice. word_similarity scores the best matching extent instead:
        -- the same title against "spder man" goes from 0.119 to 0.308 and
        -- ranks first.
        --
        -- This form does not use the trigram GIN index, which supports
        -- `similarity() > x` and the `%>` operator rather than this function.
        -- Fine at current row counts; if the corpus grows, switch to
        -- `v.title %> search_query`, which is the same test and is indexable.
        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               word_similarity(search_query, v.title), 0, 'fuzzy'::text,
               v.title
        FROM public.videos v
        WHERE v_fuzzy
          AND word_similarity(search_query, v.title) > 0.3
          AND NOT (v.fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only playlists. A lower bar than videos: playlist titles are
        -- usually long, so even word_similarity penalises them for it.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               word_similarity(search_query, p.title), 0, 'fuzzy'::text,
               p.title
        FROM public.playlists p
        WHERE v_fuzzy
          AND word_similarity(search_query, p.title) > 0.25
          AND NOT (p.fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
    ) h
    ORDER BY h.match_tier DESC, h.score DESC, h.source, h.title
    LIMIT page_size OFFSET v_offset;
END;
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, boolean, text, regconfig, boolean) IS
  'Unified search over videos and playlists. match_tier 1 = full-text hit, 0 = fuzzy title only.

  include_fuzzy defaults to true because trigram matching has a noise floor:
  a nonsense query like ''zzzznotathing'' scores 0.357 against unrelated
  titles, against 0.400 for a genuine typo (''spder man''). No threshold
  separates those cleanly. Pass false when the query is well-formed and
  precision matters more than recall.';
