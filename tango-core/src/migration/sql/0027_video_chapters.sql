-- 0027: chapter rows and per-video chapter fetch state.
--
-- Chapters are yt-dlp-only: the Data API has no field for them, which is why
-- they are a separate pass rather than something the v3 harvest could fill.
-- Each row is one chapter of one video, in listing order. The status column
-- records the outcome of a chapters pass on the video row, so "checked, none"
-- is distinguishable from "never checked" - most videos have no chapters.
--
-- Additive only; released migrations stay frozen.
CREATE TABLE IF NOT EXISTS public.video_chapters (
  video_id      text        NOT NULL REFERENCES public.videos(id) ON DELETE CASCADE,
  chapter_index integer     NOT NULL,
  start_ms      integer     NOT NULL,
  end_ms        integer     NOT NULL,
  title         text        NOT NULL,
  updated_at    timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (video_id, chapter_index)
);

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS chapters_status text NOT NULL DEFAULT 'pending';