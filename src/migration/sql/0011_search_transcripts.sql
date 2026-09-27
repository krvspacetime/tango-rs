-- 0011: search transcripts, and give every hit a position to seek to.
--
-- Extends `search_content` rather than adding a second entry point, so that
-- ranking and paging stay in one place. Paging two result sets separately and
-- merging them in the application would give wrong totals and wrong pages,
-- which is the same class of mistake as the `match_tier` ordering this function
-- was originally written to avoid.
--
-- Three changes, and the reasoning behind each:
--
-- 1. match_tier is renumbered to make room.
--
--      2  title or description full-text hit
--      1  fuzzy title match
--      0  transcript full-text hit
--
--    A transcript hit is its own tier rather than a lower `score` because it
--    is weaker evidence of a different kind. A title match says the video is
--    *about* X. A transcript match says X was said somewhere in ninety minutes,
--    which might be an aside. Merging the two onto one numeric score would let
--    a lucky phrase in a long transcript outrank a precise title match, which
--    is the failure the original two-tier split was written to prevent.
--
--    The renumbering is 0 -> 1 and 1 -> 2. Nothing outside this schema depends
--    on the values; `search.rs` passes the column through and `main.rs` prints
--    it.
--
-- 2. A new `start_ms` column on the result.
--
--    NULL for everything that is not a transcript. For a transcript it is the
--    best matching cue's position, which is what makes a result clickable:
--    `player.seekTo(start_ms / 1000)`. Taken from a correlated subquery over
--    the cue table, ranked by the same ts_rank and then by position, so the
--    earliest of several equally good cues wins.
--
-- 3. An `include_transcripts` parameter, defaulting to true.
--
--    Note this is *not* folded into `include_fuzzy`. Fuzzy matching is trigram
--    similarity over titles and has a noise floor; transcript matching is real
--    full-text and is precise. `--no-fuzzy` is a request for precision, and
--    silently dropping precise transcript hits along with the noisy fuzzy ones
--    would not be that.
--
-- Suppression, matching what the fuzzy branches already do: a video whose own
-- title matched is not also returned as a transcript hit. Otherwise the same
-- video appears twice and the weaker row is pure noise.

DROP FUNCTION IF EXISTS public.search_content(text, int, int, boolean, text, regconfig, boolean);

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
    snippet text,
    start_ms integer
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
    v_transcripts boolean;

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
    -- The three-tier ordering is deliberate; see the header.
BEGIN
    v_query := websearch_to_tsquery(text_config, search_query);
    v_offset := (page_num - 1) * page_size;
    v_fuzzy := include_fuzzy;
    v_transcripts := include_transcripts;

    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    IF exact_only THEN
        -- Literal substring match, ranked by word_similarity so that a closer
        -- title sorts first. No transcript branch: `exact_only` is a request
        -- for a literal title match, and reaching into ninety minutes of prose
        -- to find the same string is not what it asks for.
        RETURN QUERY
        SELECT h.id, h.channel_id, h.title, h.description, h.thumbnail_url,
               h.published_at, h.source, h.score, h.match_tier, h.matched_by, h.snippet,
               NULL::integer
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
        ORDER BY h.score DESC, h.source, h.title
        LIMIT page_size OFFSET v_offset;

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
        -- seek position.
        --
        -- One row per (video, language, source), so a video with both a manual
        -- and an auto English transcript appears twice - which is correct:
        -- they are different text, and a caller comparing them needs both.
        --
        -- The correlated subquery finds the best matching cue. Ranking by
        -- ts_rank and then by position means that of several equally good
        -- cues, the earliest wins, which is the one a viewer wants: the first
        -- time the thing was said.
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
                  AND c.tsv @@ v_query
                ORDER BY ts_rank(c.tsv, v_query) DESC, c.start_ms ASC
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
    ORDER BY h.match_tier DESC, h.score DESC, h.source, h.title
    LIMIT page_size OFFSET v_offset;
END;
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, boolean, text, regconfig, boolean, boolean) IS
  'Unified search over videos, playlists and transcripts.

   match_tier 2 = title or description full-text hit
   match_tier 1 = fuzzy title match
   match_tier 0 = transcript full-text hit, with start_ms for click-to-seek

   Transcripts are a separate tier rather than a lower score because they are
   weaker evidence of a different kind: a title match says the video is *about*
   X, a transcript match says X was said somewhere in ninety minutes.

   include_fuzzy defaults to true because trigram matching has a noise floor:
   a nonsense query like ''zzzznotathing'' scores 0.357 against unrelated
   titles, against 0.400 for a genuine typo (''spder man''). No threshold
   separates those cleanly. Pass false when the query is well-formed and
   precision matters more than recall.

   include_transcripts is separate from include_fuzzy on purpose: transcript
   matching is real full-text and is precise, so --no-fuzzy should not discard
   it along with the noisy tier.

   start_ms is the best matching cue''s position, or NULL. Seek with
   player.seekTo(start_ms / 1000).';
