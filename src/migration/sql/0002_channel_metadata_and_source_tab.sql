-- 0002: channel metadata, harvest tab, and sync tracking.
--
-- For databases created before the harvest work. `docs/initial_schema.sql`
-- already contains these columns, so a fresh install does not need this file.
--
-- Safe to re-run: every statement is IF NOT EXISTS.
--
--   psql "postgresql://USER:PASS@localhost:5432/DB" -v ON_ERROR_STOP=1 \
--        -f docs/migrations/0002_channel_metadata_and_source_tab.sql
--
-- There is no migration runner yet, so this is applied by hand. See
-- docs/todo.md before adding further migrations.

-- ---------------------------------------------------------------------------
-- channels: real channel metadata
-- ---------------------------------------------------------------------------
-- Channel rows used to be stubs written only to satisfy the videos foreign
-- key, leaving every statistic column NULL. yt-dlp's /about tab supplies the
-- handle, title, description, thumbnails, and subscriber count. video_count,
-- view_count, and hidden_subscriber_count remain NULL until the YouTube Data
-- API v3 backend fills them in.

ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS description text;

-- ---------------------------------------------------------------------------
-- videos: which tab a video came from
-- ---------------------------------------------------------------------------
-- Without this, a Short and a normal upload are indistinguishable once they are
-- in the table, because the flat channel listing reports the same fields for
-- both. NULL means the video was harvested from a playlist or a direct URL,
-- where no single tab applies.

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS source_tab text;

-- ---------------------------------------------------------------------------
-- Backfill
-- ---------------------------------------------------------------------------
-- Best-effort reconstruction for rows harvested before this column existed.
-- A Short is at most 60 seconds; anything longer is a normal upload. Live
-- streams are already flagged by live_broadcast_content. These are inferences
-- from data already stored, not new knowledge, and a later harvest overwrites
-- them with the real tab.
--
-- The minute field is deliberately anchored to a single digit. Without it
-- "10:00" matches the same shape as "0:45" and a ten-minute video would be
-- labelled a Short.
--
-- This infers from `duration`, which 0003 replaces. So the reference is built
-- dynamically and skipped when the column is already gone: a database that
-- had 0003 applied by hand before adopting the migrator would otherwise fail
-- here on a column that no longer exists. The backfill is an inference from
-- data we already have, so losing it costs nothing - the next harvest sets
-- source_tab from the tab it actually came from, which is better than an
-- inference in any case.

DO $$
DECLARE
  has_duration BOOLEAN;
BEGIN
  SELECT EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'videos'
      AND column_name = 'duration'
  ) INTO has_duration;

  IF NOT has_duration THEN
    RETURN;
  END IF;

  EXECUTE $sql$
    UPDATE public.videos
    SET source_tab = CASE
      WHEN live_broadcast_content = 'live' THEN 'live'
      WHEN duration ~ '^[0-9]:[0-9]{2}$'
       AND split_part(duration, ':', 1)::int * 60
         + split_part(duration, ':', 2)::int <= 60
        THEN 'shorts'
      ELSE 'videos'
    END
    WHERE source_tab IS NULL
  $sql$;
END $$;

CREATE INDEX IF NOT EXISTS videos_source_tab_idx
  ON public.videos (source_tab) WHERE source_tab IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Record what this migration did
-- ---------------------------------------------------------------------------
-- last_full_sync_at stays NULL. It means "this channel is known to be
-- completely harvested", which is not true of any database migrated this way:
-- a previous run may have been truncated by --limit.
