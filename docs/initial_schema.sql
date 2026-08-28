-- WARNING: This schema is for context only and is not meant to be run.
-- Table order and constraints may not be valid for execution.

CREATE TABLE public.channels (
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
CREATE TABLE public.videos (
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
  -- Changed to GENERATED ALWAYS AS (...) STORED
  fts tsvector GENERATED ALWAYS AS (setweight(to_tsvector('english'::regconfig, COALESCE(title, ''::text)), 'A'::"char") || setweight(to_tsvector('english'::regconfig, COALESCE(description, ''::text)), 'B'::"char")) STORED,
  transcript_status text NOT NULL DEFAULT 'pending'::text,
  CONSTRAINT videos_pkey PRIMARY KEY (id),
  CONSTRAINT videos_channel_id_fkey FOREIGN KEY (channel_id) REFERENCES public.channels(id)
);
CREATE TABLE public.playlists (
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
CREATE TABLE public.playlist_videos (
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
CREATE TABLE public.video_transcript_documents (
  video_id text NOT NULL,
  body text NOT NULL,
  updated_at timestamp with time zone NOT NULL DEFAULT now(),
  CONSTRAINT video_transcript_documents_pkey PRIMARY KEY (video_id),
  CONSTRAINT video_transcript_documents_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.videos(id)
);
CREATE TABLE public.video_transcripts (
  video_id text NOT NULL,
  cue_index integer NOT NULL,
  start_seconds integer NOT NULL,
  content text NOT NULL,
  CONSTRAINT video_transcripts_pkey PRIMARY KEY (video_id, cue_index),
  CONSTRAINT video_transcripts_video_id_fkey FOREIGN KEY (video_id) REFERENCES public.videos(id)
);
