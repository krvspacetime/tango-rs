-- 0016: record which filter a completed harvest used.
--
-- Filtering changes what "complete" means. A run that kept only Game of
-- Thrones videos walked the whole channel, but it did not store the rest, and
-- the incremental boundary is defined as "everything below the waterline is
-- stored" - which is now false for a different filter.
--
-- Without this column, `tango-rs --include "game of thrones" @channel` would
-- arm the boundary on the strength of a previous *unfiltered* harvest and walk
-- straight past every video it was supposed to fetch. That is the same failure
-- as trusting a truncated run's waterline, which 0015-era code already guards
-- against, and it is silent: the run reports itself complete.
--
-- So the filter's identity is stored beside the waterline, and the boundary
-- arms only when the stored identity matches the one being used now. A
-- different filter re-walks, which is the correct and only safe answer.
--
-- NULL on a channel that has never been harvested with the current schema.

ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS last_full_sync_filter text;

COMMENT ON COLUMN public.channels.last_full_sync_filter IS
  'Identity of the title filter used by the run that set last_full_sync_at.
   ''all'' for an unfiltered run.

   The incremental boundary arms only when this matches the filter being used
   now: a harvest that kept a subset has not stored the videos it excluded, so
   a different filter must not stop at the same waterline.';
