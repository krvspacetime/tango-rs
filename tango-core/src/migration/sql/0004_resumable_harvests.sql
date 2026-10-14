-- 0004: resumable harvests, and a way to mark Shorts.
--
-- `harvest_page_token` is the playlistItems page token the next run should
-- resume from. It is written after each page commits, so an interrupted run
-- can continue instead of re-fetching everything it already collected.
--
-- `mark_videos_as_shorts` lets `tango-rs categorize` record that a video
-- appeared in a channel's Shorts tab. It is deliberately a function rather
-- than a loop in the client: the caller has the id set already, and a
-- single statement is atomic.

ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS harvest_page_token text;

COMMENT ON COLUMN public.channels.harvest_page_token IS
  'playlistItems page token to resume an interrupted v3 harvest from. NULL means nothing to resume.';

CREATE OR REPLACE FUNCTION public.mark_videos_as_shorts(p_ids text[])
RETURNS bigint
LANGUAGE plpgsql
AS $$
DECLARE
  updated bigint;
BEGIN
  UPDATE public.videos
  SET source_tab = 'shorts', updated_at = now()
  WHERE id = ANY (p_ids)
    AND (source_tab IS NULL OR source_tab <> 'shorts');

  GET DIAGNOSTICS updated = ROW_COUNT;
  RETURN updated;
END;
$$;
