-- tango-rs bootstrap schema.
--
-- This file IS executable and applies cleanly in the order shown. It is the
-- canonical shape that the SeaORM entities in src/entities/ expect.
--
-- Usage:
--   psql "postgresql://USER:PASS@localhost:5432/DB" -v ON_ERROR_STOP=1 -f docs/initial_schema.sql
--
-- Re-running is safe (all statements are IF NOT EXISTS), but it will NOT
-- migrate an existing database. For a clean rebuild, drop the database first
-- (see docs/setup.md).
--
-- The `fts` columns are GENERATED ... STORED tsvectors, so PostgreSQL keeps
-- them in sync on every INSERT/UPDATE automatically. tango-rs never writes
-- them directly; it only queries them. See docs/commands.md for the SQL to
-- run.

CREATE TABLE IF NOT EXISTS public.channels (
  id text NOT NULL,
  handle text,
  description text,
  uploads_playlist_id text,
  title text,
  thumbnail_url text,
  thumbnails jsonb,
  subscriber_count bigint,
  video_count bigint,
  view_count bigint,
  hidden_subscriber_count boolean,
  stats_refreshed_at timestamp with time zone,
  created_at timestamp with time zone NOT NULL,
  updated_at timestamp with time zone NOT NULL,
  last_full_sync_at timestamp with time zone,
  latest_published_at timestamp with time zone,
  CONSTRAINT channels_pkey PRIMARY KEY (id)
);
CREATE TABLE IF NOT EXISTS public.videos (
  id text NOT NULL,
  channel_id text NOT NULL,
  title text NOT NULL,
  description text NOT NULL DEFAULT ''::text,
  published_at timestamp with time zone NOT NULL,
  thumbnail_url text NOT NULL,
  thumbnails jsonb,
  -- Duration in whole seconds, the canonical form.
  --
  -- The two backends disagree on the wire: the Data API returns ISO 8601
  -- ("PT4M13S") and yt-dlp returns a display string ("4:13"). Both reduce to
  -- seconds without loss, so seconds is what is stored. See src/duration.rs.
  duration_seconds integer,
  tags jsonb,
  category_id text,
  view_count bigint,
  like_count bigint,
  comment_count bigint,
  default_language text,
  live_broadcast_content text,
  -- Which channel tab this video was harvested from: videos, shorts, or live.
  -- NULL when the video came from a playlist or a direct URL, where no single
  -- tab is meaningful. A Short belongs to 'shorts' and a normal upload to
  -- 'videos'; a later harvest from a different tab overwrites the value.
  source_tab text,
  stats_refreshed_at timestamp with time zone,
  created_at timestamp with time zone NOT NULL,
  updated_at timestamp with time zone NOT NULL,
  -- Changed to GENERATED ALWAYS AS (...) STORED
  fts tsvector GENERATED ALWAYS AS (setweight(to_tsvector('english'::regconfig, COALESCE(title, ''::text)), 'A'::"char") || setweight(to_tsvector('english'::regconfig, COALESCE(description, ''::text)), 'B'::"char")) STORED,
  transcript_status text NOT NULL DEFAULT 'pending'::text,
  CONSTRAINT videos_pkey PRIMARY KEY (id),
  CONSTRAINT videos_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES public.channels(id)
);
CREATE TABLE IF NOT EXISTS public.playlists (
  id text NOT NULL,
  channel_id text NOT NULL,
  title text NOT NULL,
  description text NOT NULL DEFAULT ''::text,
  published_at timestamp with time zone NOT NULL,
  thumbnail_url text NOT NULL,
  thumbnails jsonb,
  item_count bigint,
  privacy_status text,
  created_at timestamp with time zone NOT NULL,
  updated_at timestamp with time zone NOT NULL,
  -- Changed to GENERATED ALWAYS AS (...) STORED
  fts tsvector GENERATED ALWAYS AS (setweight(to_tsvector('english'::regconfig, COALESCE(title, ''::text)), 'A'::"char") || setweight(to_tsvector('english'::regconfig, COALESCE(description, ''::text)), 'B'::"char")) STORED,
  CONSTRAINT playlists_pkey PRIMARY KEY (id),
  CONSTRAINT playlists_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES public.channels(id)
);
CREATE TABLE IF NOT EXISTS public.playlist_videos (
  playlist_id text NOT NULL,
  video_id text NOT NULL,
  position integer NOT NULL,
  playlist_item_id text,
  added_at timestamp with time zone,
  created_at timestamp with time zone NOT NULL,
  updated_at timestamp with time zone NOT NULL,
  CONSTRAINT playlist_videos_pkey PRIMARY KEY (playlist_id, video_id),
  CONSTRAINT playlist_videos_playlist_id_fkey FOREIGN KEY (playlist_id) REFERENCES public.playlists(id),
  CONSTRAINT playlist_videos_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.videos(id)
);
CREATE TABLE IF NOT EXISTS public.video_transcript_documents (
  video_id text NOT NULL,
  body text NOT NULL,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcript_documents_pkey PRIMARY KEY (video_id),
  CONSTRAINT video_transcript_documents_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.videos(id)
);
CREATE TABLE IF NOT EXISTS public.video_transcripts (
  video_id text NOT NULL,
  cue_index integer NOT NULL,
  start_seconds integer NOT NULL,
  content text NOT NULL,
  CONSTRAINT video_transcripts_pkey PRIMARY KEY (video_id, cue_index),
  CONSTRAINT video_transcripts_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.videos(id)
);

-- ---------------------------------------------------------------------------
-- Indexes
-- ---------------------------------------------------------------------------
-- The GIN indexes are what make `WHERE fts @@ websearch_to_tsquery(...)` fast.
-- Without them PostgreSQL still returns correct results, but it sequential
-- scans the whole table, which stops being usable in the low thousands of rows.

CREATE INDEX IF NOT EXISTS videos_fts_idx
  ON public.videos USING GIN (fts);
CREATE INDEX IF NOT EXISTS playlists_fts_idx
  ON public.playlists USING GIN (fts);

-- Supporting indexes for the "harvest a whole channel" query shape:
--   WHERE channel_id = $1 ORDER BY published_at DESC
CREATE INDEX IF NOT EXISTS videos_channel_published_idx
  ON public.videos (channel_id, published_at DESC);
CREATE INDEX IF NOT EXISTS videos_duration_idx
  ON public.videos (duration_seconds) WHERE duration_seconds IS NOT NULL;
CREATE INDEX IF NOT EXISTS videos_source_tab_idx
  ON public.videos (source_tab) WHERE source_tab IS NOT NULL;
CREATE INDEX IF NOT EXISTS playlists_channel_idx
  ON public.playlists (channel_id);

-- Reverse lookup: "which playlists does this video belong to?"
CREATE INDEX IF NOT EXISTS playlist_videos_video_idx
  ON public.playlist_videos (video_id);
CREATE INDEX IF NOT EXISTS playlist_videos_playlist_position_idx
  ON public.playlist_videos (playlist_id, position);
