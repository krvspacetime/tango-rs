-- 0003: canonical duration in seconds.
--
-- Replaces the ambiguous `duration` text column with `duration_seconds
-- integer`. Embedded into src/migration/m20260101_000003_duration_seconds.rs
-- and applied by `tango-rs migrate`.
--
-- The Data API returns ISO 8601 ("PT4M13S") and yt-dlp returns a display
-- string ("4:13"). Both ended up in one text column, which made the values
-- incomparable. Whole seconds is what a query actually wants, and both forms
-- reduce to it without loss.

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS duration_seconds integer;

-- ---------------------------------------------------------------------------
-- Backfill
-- ---------------------------------------------------------------------------
-- Both stored formats are handled. Anything that matches neither stays NULL
-- rather than being guessed at, and will be filled by the next harvest of that
-- video - every backend upsert now writes duration_seconds, so a video only
-- stays NULL if it is never harvested again.
--
-- This is deliberately not written in pure SQL. The ISO form needs a real
-- parse, and an approximation here would quietly corrupt data that a later
-- harvest would then leave alone.

DO $$
DECLARE
  row RECORD;
  seconds_part NUMERIC;
  minutes_part NUMERIC;
  hours_part NUMERIC;
  part TEXT;
  computed BIGINT;
BEGIN
  -- Re-running after a successful migration would otherwise fail, because the
  -- column being migrated is dropped at the end of this script.
  --
  -- The loop below uses EXECUTE rather than a static query on purpose. The
  -- guard already returns early once the column is gone, but a static
  -- reference to `duration` is resolved while the block is being prepared -
  -- before the guard can stop it - so a database that has already run this
  -- migration fails on the reference instead of skipping it. EXECUTE defers
  -- planning to the moment the statement actually runs.
  IF NOT EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'public' AND table_name = 'videos'
      AND column_name = 'duration'
  ) THEN
    RETURN;
  END IF;

  FOR row IN EXECUTE
    'SELECT id, duration FROM public.videos
      WHERE duration_seconds IS NULL AND duration IS NOT NULL'
  LOOP
    computed := NULL;
    hours_part := 0;
    minutes_part := 0;
    seconds_part := 0;

    -- ISO 8601, as written by the v3 backend: PT[#H][#M][#S]
    IF row.duration ~ '^PT' THEN
      -- Check the body, not the whole string: the PT prefix itself contains
      -- characters outside this alphabet and would reject every duration.
      IF substring(row.duration from 3) ~ '[^0-9HMS.]' THEN
        CONTINUE;  -- calendar or otherwise unrepresentable duration
      END IF;

      -- substring() with a parenthesised pattern returns the capture group, so
      -- these already exclude the unit letter.
      IF row.duration ~ '([0-9.]+)H' THEN
        part := substring(row.duration from '([0-9.]+)H');
        hours_part := part::NUMERIC * 3600;
      END IF;
      IF row.duration ~ '([0-9.]+)M' THEN
        part := substring(row.duration from '([0-9.]+)M');
        minutes_part := part::NUMERIC * 60;
      END IF;
      IF row.duration ~ '([0-9.]+)S' THEN
        part := substring(row.duration from '([0-9.]+)S');
        seconds_part := part::NUMERIC;
      END IF;

      computed := trunc(hours_part + minutes_part + seconds_part);

    -- Display string, as written by the yt-dlp backend: [H:]MM:SS
    ELSIF row.duration ~ '^[0-9]{1,2}:[0-9]{2}(:[0-9]{2})?$' THEN
      IF array_length(string_to_array(row.duration, ':'), 1) = 3 THEN
        computed := split_part(row.duration, ':', 1)::BIGINT * 3600
                 + split_part(row.duration, ':', 2)::BIGINT * 60
                 + split_part(row.duration, ':', 3)::BIGINT;
      ELSE
        computed := split_part(row.duration, ':', 1)::BIGINT * 60
                 + split_part(row.duration, ':', 2)::BIGINT;
      END IF;
    END IF;

    -- Anything that matched neither format stays NULL rather than being
    -- guessed at. The next harvest of that video fills it.
    IF computed IS NOT NULL THEN
      UPDATE public.videos SET duration_seconds = computed WHERE id = row.id;
    END IF;
  END LOOP;
END $$;

-- Drop the ambiguous text column once everything useful has been copied.
-- A display string can always be regenerated from seconds, and the ISO form
-- was never needed.
ALTER TABLE public.videos DROP COLUMN IF EXISTS duration;

CREATE INDEX IF NOT EXISTS videos_duration_idx
  ON public.videos (duration_seconds) WHERE duration_seconds IS NOT NULL;

-- ---------------------------------------------------------------------------
-- Verify
-- ---------------------------------------------------------------------------
-- Expected: no rows where duration_seconds is null but duration was not, and
-- one spot check that the seconds match what the column used to hold.
--
--   SELECT count(*) FROM videos WHERE duration_seconds IS NULL;
--   SELECT id, duration FROM videos WHERE duration_seconds IS NOT NULL LIMIT 5;
