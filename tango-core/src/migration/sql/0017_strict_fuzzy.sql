-- 0017: fuzzy title matching matches whole words, not fragments of them.
--
-- The old gate was `word_similarity(search_query, title) > 0.3` for videos and
-- `> 0.25` for playlists. Those were chosen as guesses at a noise floor, and for
-- one query the floor is not a guess at all - it is arithmetic:
--
--   word_similarity('podracing', 'Podcast')                = 0.300
--   word_similarity('podracing', 'Podracing explained...') = 1.000
--
-- "pod" is the query's first trigram and the start of "Podcast", so every title
-- in a podcast channel scores exactly the floor, and a `> 0.3` gate admits all
-- of them by a rounding hair. Measured on 8,748 harvested videos:
--
--   word_similarity > 0.3   737 hits     <- almost every podcast episode
--   word_similarity > 0.4    35 hits
--   word_similarity > 0.5     2 hits     <- the two videos actually about it
--
-- `search ?q=podracing` reported `total: 739` - 737 videos and 2 playlists -
-- so the two real answers were rows 1 and 2 of page 1 and the other 30 pages
-- were the floor, ordered alphabetically because they all tie.
--
-- The fix is strictness, not a higher number. `strict_word_similarity` only
-- considers extents bounded by non-word characters, so "pod" inside "Podcast"
-- is not a candidate and the floor drops to 0.200:
--
--   strict_word_similarity('podracing', 'Podcast') = 0.200
--
-- Strictness costs nothing for the case the 0.3 was chosen for. A typo is a
-- whole-word difference, not a fragment of one, and both scorers agree on it:
--
--   strict_word_similarity('spder man', 'Blood Pact: Spider-Man (Pt. 1)')
--     = word_similarity('spder man', 'Blood Pact: Spider-Man (Pt. 1)') = 0.615
--
-- which clears pg_trgm's own default threshold of 0.5 with room to spare. The
-- same query drops from 737 hits to 23: the two real videos, and twenty titles
-- whose word "Racing" is a genuine fuzzy match for half the query.
--
-- The threshold is `pg_trgm.strict_word_similarity_threshold` (0.5 by default)
-- and is deliberately not hardcoded here. The operator is indexable only
-- because the threshold comes from the GUC; a literal comparison would be a
-- function call on every row, which is what the 0011-era comment already
-- complained about. The GIN index on `videos.title` serves `<%` directly.
--
-- The playlist branch loses its 0.25 exception for the same reason it existed:
-- long playlist titles were penalised by non-strict matching, and strictness
-- removes that penalty, so both kinds now share one gate. Two thresholds for
-- one question is how the floor got to be wrong in the first place.

-- CREATE OR REPLACE, not a drop and recreate: the signature and return type are
-- unchanged, so a caller - including the paged and counting wrappers below -
-- keeps working against the same function identity.

CREATE OR REPLACE FUNCTION public.search_all_hits(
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
        -- `search_query <% v.title` is strict word similarity above
        -- pg_trgm.strict_word_similarity_threshold, and it replaced
        -- `word_similarity(search_query, v.title) > 0.3`. Two reasons, both
        -- measured in the header: the old form matched the query's trigrams
        -- against a fragment of any word, so a whole podcast back catalogue
        -- scored exactly the floor; and a function call on every row cannot use
        -- the GIN trigram index, while the operator can.
        --
        -- Note the argument order: the query is the needle, the title the
        -- haystack. `v.title <% search_query` reads plausibly and is a
        -- different test, which returns almost nothing.
        --
        -- The score is the function the operator is built on, so the number in
        -- the response is the number the gate applied.
        SELECT v.id, v.channel_id, v.title, v.description, v.thumbnail_url,
               v.published_at, 'video'::text,
               strict_word_similarity(search_query, v.title), 1, 'fuzzy'::text,
               v.title, NULL::integer
        FROM public.videos v
        WHERE v_fuzzy
          AND search_query <% v.title
          AND NOT (v.fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only playlists. The same gate as videos: the 0.25 this branch
        -- used to get was a discount for long titles that only non-strict
        -- matching imposed. Tier 1.
        SELECT p.id, p.channel_id, p.title, p.description, p.thumbnail_url,
               p.published_at, 'playlist'::text,
               strict_word_similarity(search_query, p.title), 1, 'fuzzy'::text,
               p.title, NULL::integer
        FROM public.playlists p
        WHERE v_fuzzy
          AND search_query <% p.title
          AND NOT (p.fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
    ) h
    -- The three tiers, strongest first. Transcripts last because they are
    -- weaker evidence of a different kind: a title match says the video is
    -- *about* X, a transcript match says X was said somewhere in it.
    ORDER BY h.match_tier DESC, h.score DESC, h.source, h.title;
END;
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, boolean, text, regconfig, boolean, boolean) IS
  'Unified search over videos, playlists and transcripts, one ranked page.

   What matches and in what order is entirely search_all_hits(); this only
   pages. For a total, call search_content_count() - it counts the same
   function, so the two cannot drift apart.

   match_tier 2 = title or description full-text hit
   match_tier 1 = fuzzy title match, a whole word within
   pg_trgm.strict_word_similarity_threshold of the query
   match_tier 0 = transcript full-text hit, with start_ms for click-to-seek

   include_fuzzy defaults to true. The fuzzy tier is strict word matching, so
   a query cannot match a fragment of a longer word: ''podracing'' does not
   match ''Podcast'', where a non-strict comparison scored both at exactly
   0.300 and put every podcast episode on the result pages. Pass false when
   the query is well-formed and precision matters more than recall.

   include_transcripts is separate from include_fuzzy on purpose: transcript
   matching is real full-text and is precise, so --no-fuzzy should not discard
   it along with the noisy tier.';

COMMENT ON FUNCTION public.search_all_hits(text, boolean, text, regconfig, boolean, boolean) IS
  'Every search hit, ranked, unpaged. The single definition of what matches.

   Split out of search_content in 0014 so that a count could be exact without
   a second copy of these branches drifting from the first. Nothing should
   re-implement this; the paged and counting wrappers are thin.

   The fuzzy branches use strict word similarity (''query <% title''), gated by
   pg_trgm.strict_word_similarity_threshold and served by the GIN trigram
   index. The 0.3 floor they replaced was not above the noise: for
   ''podracing'' it was exactly it, because the query''s first trigram is the
   start of the word ''Podcast''. Raise the GUC to admit shorter matches, not
   the code.';

COMMENT ON FUNCTION public.search_content_count(text, boolean, text, regconfig, boolean, boolean) IS
  'Exact number of hits for a search. Counts search_all_hits(), so it cannot
   disagree with the page search_content() returns.';
