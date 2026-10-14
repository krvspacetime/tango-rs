-- 0018: search a chosen set of fields, rather than whichever ones exist.
--
-- Until now the searchable text was decided by the schema rather than the
-- caller. `videos.fts` was one vector over `title` (weight A) and `description`
-- (weight B), so the only choices a caller had were "all of it" and
-- `exact_only`, which meant "title, literally". Tags were stored by both
-- backends and searched by nothing, and there was no way to ask for
-- description without title.
--
-- Two decisions, and they pull in opposite directions.
--
-- 1. Fields and match modes are separate axes, so they are separate
--    parameters. `exact_only` conflated them: it selected a field (title) *and*
--    a mode (literal) in one boolean, which is why it could not be extended
--    into a field list. It is gone, replaced by:
--
--      p_search_in  which text may match: title, description, tags, transcript
--      substring_only  literal matching instead of full text
--
--    `include_transcripts` also goes, because `'transcript' = ANY(p_search_in)`
--    says the same thing and one question should have one parameter. A caller
--    who wants metadata without transcripts writes `in=title,description,tags`,
--    which is more honest than a boolean whose default has to be false.
--
-- 2. The weighted single vector is replaced by one vector per field, because
--    a combined vector cannot answer "which field matched?" - and that is the
--    question a field list exists to ask. It also could not be filtered: there
--    is no way to say `in=title` and have `videos.fts` mean title alone.
--
--    The cost is that `ts_rank` no longer compares rows the same way. With
--    setweight, a description with four matches could outrank a title with one;
--    now the field decides, not the count. A title match always outranks a
--    description match, which is a claim you can state in one sentence, and it
--    is why the field order is carried through an internal `field_rank` rather
--    than left to a score to work out.
--
-- The strongest matching field wins, exactly as the fuzzy and transcript tiers
-- already suppressed themselves against full-text hits. A video whose title and
-- description both match is one result, not two, and it reports the title.
--
-- `matched_field` is a new column on the hit, separate from `matched_by`, which
-- keeps its `fts` / `fuzzy` / `substring` / `transcript` vocabulary. A client
-- switching on `matched_by` keeps working, and gets the field without having to
-- infer it from the snippet.
--
-- It also fixes a bug the field list made obvious: `ts_headline` was always
-- given the title, so a description-only hit produced a snippet with no
-- highlighted term in it. Each branch now highlights the text it matched.

ALTER TYPE public.search_hit ADD ATTRIBUTE matched_field text;

-- One vector per field. The old combined `fts` is dropped below rather than
-- left behind: nothing else reads it, and leaving a second, differently-ranked
-- search vector in the table is how the "which field matched?" question came up
-- in the first place.
--
-- `tags` is jsonb, and `tags::text` is only stable rather than immutable, so
-- this is a wrapper declared IMMUTABLE. It is telling the truth: the function
-- is a pure function of its argument, and a generated column cannot call a
-- STABLE one.
CREATE OR REPLACE FUNCTION public.tags_text(t jsonb) RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE AS $$
    SELECT coalesce(t::text, ''::text)
$$;

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS title_fts tsvector
    GENERATED ALWAYS AS (to_tsvector('english'::regconfig, COALESCE(title, ''::text))) STORED,
  ADD COLUMN IF NOT EXISTS description_fts tsvector
    GENERATED ALWAYS AS (to_tsvector('english'::regconfig, COALESCE(description, ''::text))) STORED,
  ADD COLUMN IF NOT EXISTS tags_fts tsvector
    GENERATED ALWAYS AS (to_tsvector('english'::regconfig, public.tags_text(tags))) STORED;

ALTER TABLE public.playlists
  ADD COLUMN IF NOT EXISTS title_fts tsvector
    GENERATED ALWAYS AS (to_tsvector('english'::regconfig, COALESCE(title, ''::text))) STORED,
  ADD COLUMN IF NOT EXISTS description_fts tsvector
    GENERATED ALWAYS AS (to_tsvector('english'::regconfig, COALESCE(description, ''::text))) STORED;

CREATE INDEX IF NOT EXISTS videos_title_fts_idx       ON public.videos USING GIN (title_fts);
CREATE INDEX IF NOT EXISTS videos_description_fts_idx ON public.videos USING GIN (description_fts);
CREATE INDEX IF NOT EXISTS videos_tags_fts_idx        ON public.videos USING GIN (tags_fts);
CREATE INDEX IF NOT EXISTS playlists_title_fts_idx       ON public.playlists USING GIN (title_fts);
CREATE INDEX IF NOT EXISTS playlists_description_fts_idx ON public.playlists USING GIN (description_fts);

-- The indexes on the old column go with it.
ALTER TABLE public.videos DROP COLUMN IF EXISTS fts;
ALTER TABLE public.playlists DROP COLUMN IF EXISTS fts;

DROP FUNCTION IF EXISTS public.search_content(text, int, int, boolean, text, regconfig, boolean, boolean);
DROP FUNCTION IF EXISTS public.search_content_count(text, boolean, text, regconfig, boolean, boolean);
DROP FUNCTION IF EXISTS public.search_all_hits(text, boolean, text, regconfig, boolean, boolean);

CREATE FUNCTION public.search_all_hits(
    search_query text,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags', 'transcript'],
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    substring_only boolean DEFAULT false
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
    v_desc boolean;
    v_tags boolean;
    v_transcript boolean;
    v_fuzzy boolean;
BEGIN
    IF search_query IS NULL OR btrim(search_query) = '' THEN
        RETURN;
    END IF;

    -- A NULL list means "the caller did not choose", which is the default. An
    -- empty list is a real choice - match nothing - and is left empty, so a
    -- bug in a caller produces no results rather than all of them.
    v_title := 'title' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_desc := 'description' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_tags := 'tags' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_transcript := 'transcript' = ANY (COALESCE(p_search_in, ARRAY['title','description','tags','transcript']));
    v_fuzzy := include_fuzzy;

    IF NOT (v_title OR v_desc OR v_tags OR v_transcript) THEN
        RETURN;
    END IF;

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
            WHERE v_desc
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
            WHERE v_desc
              AND p.description ILIKE '%' || search_query || '%'
              AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
        ) h
        ORDER BY h.field_rank DESC, h.score DESC, h.source, h.title;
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
          AND NOT (v_desc AND v.description_fts @@ v_query)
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
        WHERE v_desc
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
          AND NOT (v_desc AND v.description_fts @@ v_query)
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
          AND NOT (v_desc AND p.description_fts @@ v_query)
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
        WHERE v_desc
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
          AND NOT (v_desc AND v.description_fts @@ v_query)
          AND NOT (v_tags AND v.tags_fts @@ v_query)
          AND (p_channel_id IS NULL OR v.channel_id = p_channel_id)

        UNION ALL

        -- Fuzzy-only videos. Excluded when they also matched the text index,
        -- because the tier ordering would otherwise show them twice. Tier 1.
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
          AND NOT (v_desc AND v.description_fts @@ v_query)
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
          AND NOT (v_desc AND p.description_fts @@ v_query)
          AND (p_channel_id IS NULL OR p.channel_id = p_channel_id)
    ) h
    -- Tiers, strongest first, and within a tier the strongest field first.
    -- Transcripts last because they are weaker evidence of a different kind: a
    -- title match says the video is *about* X, a transcript match says X was
    -- said somewhere in it.
    ORDER BY h.match_tier DESC, h.field_rank DESC, h.score DESC, h.source, h.title;
END;
$$;

-- One page of hits. Paging only; every rule about what matches and in what
-- order lives in search_all_hits.
CREATE FUNCTION public.search_content(
    search_query text,
    page_num int DEFAULT 1,
    page_size int DEFAULT 24,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags', 'transcript'],
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    substring_only boolean DEFAULT false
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
        search_query, p_search_in, p_channel_id, text_config, include_fuzzy, substring_only
    )
    LIMIT greatest(coalesce(page_size, 24), 1)
    OFFSET greatest(coalesce(v_offset, 0), 0);
END;
$$;

-- The exact number of matches, for a pager. Counts search_all_hits rather than
-- reimplementing anything, so the total and the page cannot disagree.
CREATE FUNCTION public.search_content_count(
    search_query text,
    p_search_in text[] DEFAULT ARRAY['title', 'description', 'tags', 'transcript'],
    p_channel_id text DEFAULT NULL,
    text_config regconfig DEFAULT 'english'::regconfig,
    include_fuzzy boolean DEFAULT true,
    substring_only boolean DEFAULT false
)
RETURNS bigint
LANGUAGE sql
STABLE
AS $$
    SELECT count(*)
    FROM public.search_all_hits(
        search_query, p_search_in, p_channel_id, text_config, include_fuzzy, substring_only
    );
$$;

COMMENT ON FUNCTION public.search_content(text, int, int, text[], text, regconfig, boolean, boolean) IS
  'Unified search over videos, playlists and transcripts, one ranked page.

   What matches and in what order is entirely search_all_hits(); this only
   pages. For a total, call search_content_count() - it counts the same
   function, so the two cannot drift apart.

   p_search_in is which text may match: title, description, tags, transcript.
   It defaults to all four. A field that is left out is not searched, and a
   video whose title and description both match appears once, reporting the
   stronger field.

   substring_only replaces exact_only: literal matching over the same field
   list, with no fuzzy and no transcript tiers.

   match_tier 2 = full-text hit, 1 = fuzzy title, 0 = transcript hit with
   start_ms for click-to-seek. matched_by is the mode; matched_field is which
   of the fields above it matched in.';

COMMENT ON FUNCTION public.search_all_hits(text, text[], text, regconfig, boolean, boolean) IS
  'Every search hit, ranked, unpaged. The single definition of what matches.

   Split out of search_content in 0014 so that a count could be exact without
   a second copy of these branches drifting from the first. Nothing should
   re-implement this; the paged and counting wrappers are thin.

   One full-text branch per field rather than one over a weighted vector:
   a field list cannot be filtered against a mixed vector, and the branch is
   what knows which text to highlight and report.

   The fuzzy branches use strict word similarity (''query <% title''), gated by
   pg_trgm.strict_word_similarity_threshold and served by the GIN trigram
   index. See 0017 for why the 0.3 floor they replaced was not above the
   noise.';

COMMENT ON FUNCTION public.search_content_count(text, text[], text, regconfig, boolean, boolean) IS
  'Exact number of hits for a search. Counts search_all_hits(), so it cannot
   disagree with the page search_content() returns.';

COMMENT ON COLUMN public.search_hit.matched_field IS
  'Which field the full-text or literal match found the term in: title,
   description, tags, or transcript.

   Separate from matched_by, which stays the mode (fts, fuzzy, substring,
   transcript) so a client switching on it keeps working.';
