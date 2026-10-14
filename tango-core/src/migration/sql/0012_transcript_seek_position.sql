-- 0012: give a transcript hit a seek position even when no single cue matches.
--
-- 0011 located `start_ms` with the same AND query that matched the document. On
-- the full 179-video corpus that meant most multi-word searches returned no
-- position at all:
--
--   search "escalation"  ->  at 31:10      (one word, 60 matching cues)
--   search "fog machine" ->  (no position)  (no cue contains both words)
--
-- Which loses the whole point of a transcript hit. The document matches because
-- the words appear somewhere across ninety minutes, but a single cue is a
-- sentence or two, and the odds of one containing every term are poor.
--
-- So the two decisions are separated:
--
--   - Which documents match is unchanged. AND. A document matching only some of
--     your terms is not a result, and relaxing that would flood the tier.
--   - Where in the video to point is loosened to any-term. A cue sharing one
--     term is a reasonable place to send someone who asked about two.
--
-- Preference is still given to a cue that matches all of them, via the leading
-- `(c.tsv @@ v_query) DESC` sort key, so this only changes the answer in the
-- case that previously had none. Single-word queries are unaffected:
-- `v_broad` is then identical to `v_query`.
--
-- `v_broad` is built by re-joining the lexemes of the query with `|`, quoting
-- each one. The quoting is what makes it safe: tsquery treats `:` and `(` as
-- syntax, and a lexeme like `c++` would otherwise be a parse error. A query of
-- only stop words yields no lexemes and the aggregate returns NULL, which
-- leaves `start_ms` NULL, exactly the previous behaviour.

-- CREATE OR REPLACE rather than DROP and CREATE: the signature and return type
-- are unchanged, so this is a body edit and does not touch the overload
-- situation 0006 exists to clean up.
CREATE OR REPLACE FUNCTION public.search_content(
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
    -- The same terms, ORed. Used only to locate a cue, never to decide whether
    -- a document matches. See the header.
    v_broad tsquery;
    v_offset int;
    v_fuzzy boolean;
    v_transcripts boolean;
BEGIN
    v_query := websearch_to_tsquery(text_config, search_query);
    v_offset := (page_num - 1) * page_size;
    v_fuzzy := include_fuzzy;
    v_transcripts := include_transcripts;

    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    -- Built after the empty check: tsvector_to_array has no tsquery overload,
    -- so the lexemes come from the tsvector of the same text, which carries the
    -- same set. A query of only stop words yields none, string_agg returns
    -- NULL, and to_tsquery is strict - so v_broad is NULL, matches no cue, and
    -- start_ms stays NULL exactly as it did before.
    v_broad := (
        SELECT to_tsquery(text_config, string_agg(quote_literal(lexeme), ' | '))
        FROM unnest(tsvector_to_array(to_tsvector(text_config, search_query))) AS lexeme
    );

    IF exact_only THEN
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

        -- Fuzzy-only videos, tier 1. Excluded when they also matched the text
        -- index, because the tier ordering would otherwise show them twice.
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

   Which documents match is AND. Where start_ms points is OR: a cue sharing any
   term is offered, but one sharing all of them is preferred. Without that, a
   multi-word query matches a document while no single cue contains every term,
   and the result comes back with no position at all.

   include_fuzzy defaults to true because trigram matching has a noise floor:
   a nonsense query like ''zzzznotathing'' scores 0.357 against unrelated
   titles, against 0.400 for a genuine typo (''spder man''). No threshold
   separates those cleanly. Pass false when the query is well-formed and
   precision matters more than recall.

   include_transcripts is separate from include_fuzzy on purpose: transcript
   matching is real full-text and is precise, so --no-fuzzy should not discard
   it along with the noisy tier.';
