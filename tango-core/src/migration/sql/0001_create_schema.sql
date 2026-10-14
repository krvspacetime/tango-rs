-- 0001: the initial schema.
--
-- Historical, not current. What 0002 adds (channels.description,
-- videos.source_tab) and what 0003 adds (videos.duration_seconds, replacing
-- videos.duration) are deliberately absent, so that replaying the sequence
-- reproduces the real order of change against an existing database as well as
-- a fresh one.
--
-- Embedded into src/migration/m20260101_000001_create_schema.rs and applied by
-- `tango-rs migrate`. To change the schema, add a migration - do not edit this.

CREATE TABLE IF NOT EXISTS public.channels (
  id text NOT NULL,
  handle text,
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
  duration text,
  tags jsonb,
  category_id text,
  view_count bigint,
  like_count bigint,
  comment_count bigint,
  default_language text,
  live_broadcast_content text,
  stats_refreshed_at timestamp with time zone,
  created_at timestamp with time zone NOT NULL,
  updated_at timestamp with time zone NOT NULL,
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
CREATE INDEX IF NOT EXISTS playlists_channel_idx
  ON public.playlists (channel_id);

-- Reverse lookup: "which playlists does this video belong to?"
CREATE INDEX IF NOT EXISTS playlist_videos_video_idx
  ON public.playlist_videos (video_id);
CREATE INDEX IF NOT EXISTS playlist_videos_playlist_position_idx
  ON public.playlist_videos (playlist_id, position);
