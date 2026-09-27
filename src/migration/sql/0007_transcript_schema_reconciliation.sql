-- 0007: reconcile the reserved transcript tables with what indexing needs.
--
-- Both tables were created by 0001 as placeholders and nothing has ever
-- written to them. They are reshaped here rather than patched, because
-- reshaping is cheap while they are empty and is not cheap afterwards.
--
-- Three mismatches, in rough order of what they cost to fix late:
--
--   1. No `lang`. The primary key was `video_id` alone, so a video could hold
--      exactly one transcript, forever. The moment a second language is indexed
--      the key has to change, and changing a primary key on a populated table
--      means re-keying every cue.
--
--      This exposes a gap that this migration deliberately does not paper over.
--      tango-rs derives caption availability from every yt-dlp payload, but does
--      not persist it: `SubtitleAvailability` reaches the JSON snapshot and
--      nowhere else, and `videos` has no column for it. Which languages a video
--      has is therefore known for exactly as long as the harvest that found it.
--      Fetching transcripts later needs a durable record of what to fetch, and
--      that has to be decided before an ingestion path exists - not here.
--
--   2. `start_seconds` with no end. Seconds is right for
--      `videos.duration_seconds`, which is a duration, but a *position* needs
--      millisecond resolution: a seek that is one second out lands visibly in
--      the wrong place. Without `end_ms` a cue has no duration either, so
--      nothing can say where one cue stops and the next begins.
--
--      Replaced rather than supplemented. `start_seconds` and `start_ms` holding
--      the same instant is two sources of truth that can disagree, and the
--      integer-seconds column is strictly the lossy one.
--
--   3. No full-text index. Searching transcripts is the entire reason to store
--      them, and a bare `content` column cannot be searched without reading
--      every row. `tsv` is a GENERATED column, so PostgreSQL maintains it on
--      write exactly as it does for `videos.fts` and `playlists.fts`; adding one
--      later means rewriting the whole table.
--
-- Names stay tango-rs's own. `content` is kept over the reference project's
-- `text`, and the table names are not changed to `transcript_segments` /
-- `transcript_documents`. Nothing reads these columns yet, and matching this
-- project's conventions is worth more than matching a reference repo's.
--
-- Two choices that differ from what you would copy from the reference schema,
-- and one it deliberately leaves alone:
--
--   - ON DELETE CASCADE. The reference schema cascades too, so this is not a
--     divergence from it - it is a divergence from this project's other foreign
--     keys, none of which cascade. A transcript is derived data with no meaning
--     once its video is gone, and without the cascade a single indexed
--     transcript would make `videos` undeletable.
--
--   - `videos.transcript_status` is left alone. Its vocabulary has not been
--     decided, and a CHECK constraint guessing at it now would have to be
--     altered later - the same trap as a primary key guessed from incomplete
--     requirements. It stays permissive until the ingestion path is designed.
--
-- A limitation worth stating plainly: the tsvector config is fixed at
-- 'english' here, because a GENERATED column cannot take a runtime parameter.
-- `tango-rs search --lang` selects the configuration at query time, so
-- transcript search cannot honour a non-English config until this is addressed.
-- That is a real limitation, and cheaper to discover now than after indexing.

-- Refuse to run against data rather than discarding it. These tables are
-- reserved and empty today; if that is ever not true, this migration is the
-- wrong tool and should be rewritten as a re-keying backfill.
--
-- The guard depends on the caller aborting on error. `tango-rs migrate` runs
-- each migration in a transaction, so a raise here rolls the whole thing back
-- and the DROP below never executes. Running this file by hand with psql does
-- NOT: without -v ON_ERROR_STOP=1, psql reports the error and carries on to the
-- DROP anyway. Use ON_ERROR_STOP=1, or run it through the migrator.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM public.video_transcripts)
       OR EXISTS (SELECT 1 FROM public.video_transcript_documents) THEN
        RAISE EXCEPTION
            'transcript tables are not empty: 0007 reshapes them by dropping and recreating, which would discard the rows';
    END IF;
END
$$;

DROP TABLE IF EXISTS public.video_transcripts;
DROP TABLE IF EXISTS public.video_transcript_documents;

-- The deduped prose body, one row per video and language. Used to answer
-- "which videos mention X", with no timestamp yet.
CREATE TABLE public.video_transcript_documents (
  video_id text NOT NULL,
  lang text NOT NULL,
  body text NOT NULL,
  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, body)) STORED,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcript_documents_pkey PRIMARY KEY (video_id, lang),
  CONSTRAINT video_transcript_documents_video_id_fkey
    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
);

CREATE INDEX video_transcript_documents_tsv_idx
  ON public.video_transcript_documents USING GIN (tsv);

-- Per-cue rows, the click-to-seek table. Text is NOT deduplicated across cues,
-- which is the point: every hit maps to an exact `start_ms`. The deduplicated
-- body lives in video_transcript_documents instead.
CREATE TABLE public.video_transcripts (
  video_id text NOT NULL,
  lang text NOT NULL,
  cue_index integer NOT NULL,
  start_ms integer NOT NULL,
  end_ms integer NOT NULL,
  content text NOT NULL,
  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, content)) STORED,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcripts_pkey PRIMARY KEY (video_id, lang, cue_index),
  -- Cues come from a subtitle file and are not worth trusting blindly: a
  -- negative or inverted timestamp would break every seek built on it.
  CONSTRAINT video_transcripts_start_ms_check CHECK (start_ms >= 0),
  CONSTRAINT video_transcripts_end_ms_check CHECK (end_ms >= start_ms),
  CONSTRAINT video_transcripts_video_id_fkey
    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
);

CREATE INDEX video_transcripts_tsv_idx
  ON public.video_transcripts USING GIN (tsv);

-- Scoped lookup: "the cues of this video in this language, in order". The GIN
-- index above cannot serve this; without this one a per-video transcript read
-- is a scan.
CREATE INDEX video_transcripts_video_lang_start_idx
  ON public.video_transcripts (video_id, lang, start_ms);
