-- 0008: persist caption availability, and key transcripts by source.
--
-- Two prerequisites for transcript work, both of which are cheap now and not
-- cheap once transcripts exist.
--
-- 1. videos.subtitle_availability
--
--    tango-rs has derived caption availability from every yt-dlp payload since
--    it was written, and thrown it away. `inspect_subtitles` returns a
--    `SubtitleAvailability` that reaches the JSON snapshot and nowhere else.
--    Nothing in the database records which languages a video has, so there is
--    no way to ask "which transcripts should I fetch" without re-harvesting
--    every video with yt-dlp - which is the most expensive way to find out
--    something the previous harvest already knew.
--
--    Stored as jsonb rather than two array columns because it is one value with
--    a known shape, already modelled by `SubtitleAvailability`, and because the
--    manual/auto split is the axis a source policy resolves over. `tags` and
--    `thumbnails` are jsonb for the same reason.
--
--    Nullable, and NULL means *unknown*, not *no captions*. That distinction is
--    the whole reason the column is nullable rather than defaulting to an empty
--    object: the v3 backend cannot see caption tracks at all (it would need a
--    separate quota-costing captions.list call per video), so every v3-only
--    harvest leaves this NULL. A default of '{}' would turn "we never looked"
--    into "there are none", and a transcript policy would then correctly
--    conclude that the video has nothing to fetch - which is the kind of
--    fabricated value that is indistinguishable from a real one once stored.
--
--    There is no backfill. The data was never persisted, so it exists only in
--    any `--output` snapshots still on disk. Re-harvesting a video with yt-dlp
--    fills it; that is a harvest, not a migration.
--
-- 2. source on the transcript tables
--
--    0007 keyed transcripts on (video_id, lang), which permits exactly one
--    transcript per language and has nowhere to record whether it was
--    human-written or machine-generated. That is the single biggest quality
--    signal in a transcript, and the axis `SubtitleSourcePolicy` resolves over,
--    so a policy that chose AUTO_THEN_MANUAL would have to either discard the
--    manual track or mislabel what it stored.
--
--    Keying on (video_id, lang, source) lets a video carry both, and keeps the
--    stored rows distinguishable after the fact - which matters because the
--    policy that chose them is not recorded anywhere.

-- Refuse to reshape non-empty transcript tables. Same reasoning as 0007: these
-- are still reserved, and if that is ever untrue this should be a backfill
-- rather than a drop.
--
-- Depends on the caller aborting on error. The migrator runs each migration in
-- a transaction so a raise rolls the whole thing back; psql without
-- -v ON_ERROR_STOP=1 reports the error and carries on to the DROP anyway.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM public.video_transcripts)
       OR EXISTS (SELECT 1 FROM public.video_transcript_documents) THEN
        RAISE EXCEPTION
            'transcript tables are not empty: 0008 reshapes them to add source, which would discard the rows';
    END IF;
END
$$;

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS subtitle_availability jsonb;

COMMENT ON COLUMN public.videos.subtitle_availability IS
  'Caption tracks the yt-dlp backend saw, as {"manual_langs": [...], "auto_langs": [...]}.

   NULL means unknown, not none: the v3 backend cannot see caption tracks, so a
   v3-only harvest leaves this NULL. Machine translations (tlang) are excluded
   by inspect_subtitles and never appear here.';

DROP TABLE IF EXISTS public.video_transcripts;
DROP TABLE IF EXISTS public.video_transcript_documents;

CREATE TABLE public.video_transcript_documents (
  video_id text NOT NULL,
  lang text NOT NULL,
  -- 'manual' or 'auto': human-written versus machine-generated. Part of the key
  -- so a video can carry both, since a source policy has to choose between them
  -- and the choice is not recoverable from the row afterwards.
  source text NOT NULL,
  body text NOT NULL,
  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, body)) STORED,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcript_documents_pkey PRIMARY KEY (video_id, lang, source),
  CONSTRAINT video_transcript_documents_source_check
    CHECK (source IN ('manual', 'auto')),
  CONSTRAINT video_transcript_documents_video_id_fkey
    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
);

CREATE INDEX video_transcript_documents_tsv_idx
  ON public.video_transcript_documents USING GIN (tsv);

CREATE TABLE public.video_transcripts (
  video_id text NOT NULL,
  lang text NOT NULL,
  source text NOT NULL,
  cue_index integer NOT NULL,
  start_ms integer NOT NULL,
  end_ms integer NOT NULL,
  content text NOT NULL,
  tsv tsvector GENERATED ALWAYS AS (to_tsvector('english'::regconfig, content)) STORED,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcripts_pkey PRIMARY KEY (video_id, lang, source, cue_index),
  CONSTRAINT video_transcripts_source_check CHECK (source IN ('manual', 'auto')),
  -- Cues come from a subtitle file and are not worth trusting blindly: a
  -- negative or inverted timestamp would break every seek built on it.
  CONSTRAINT video_transcripts_start_ms_check CHECK (start_ms >= 0),
  CONSTRAINT video_transcripts_end_ms_check CHECK (end_ms >= start_ms),
  CONSTRAINT video_transcripts_video_id_fkey
    FOREIGN KEY (video_id) REFERENCES public.videos(id) ON DELETE CASCADE
);

CREATE INDEX video_transcripts_tsv_idx
  ON public.video_transcripts USING GIN (tsv);

-- Scoped lookup: "the cues of this video in this language and source, in order".
-- The GIN index above cannot serve this; without it a per-video transcript read
-- is a scan.
CREATE INDEX video_transcripts_video_lang_start_idx
  ON public.video_transcripts (video_id, lang, source, start_ms);
