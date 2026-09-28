-- 0013: fill in captions_available where the answer is already known.
--
-- `captions_available` was added in 0009, and every video harvested before it
-- has NULL. On the dev database that was 169 of 180 - which makes the column
-- useless for planning, since a reader cannot tell "nobody looked" from
-- "nobody found anything".
--
-- The answers are already in the database, and this derives them rather than
-- guessing:
--
--   - a stored transcript document means yt-dlp fetched that video's captions.
--     That is not evidence it *has* captions; it is proof.
--   - a non-empty manual_langs or auto_langs means the same thing.
--   - a stored availability with both lists empty means it has none, and is
--     just as knowable.
--
-- What is left NULL is a video nothing has ever looked at, and that stays
-- NULL. Defaulting it to false would be the worst possible outcome: the whole
-- reason this column is nullable is that a transcript planner must not read
-- "unknown" as "no captions" and skip a video that has them. Backfilling with
-- the truth for 179 videos and leaving the genuinely unknown ones alone keeps
-- that property intact.
--
-- A video with no evidence at all needs a re-harvest to resolve, and a harvest
-- is not a migration - it costs an API call or a yt-dlp invocation, and doing
-- that here would make applying a schema change unpredictably expensive.
--
-- Idempotent: only NULLs are written, so a re-run finds nothing to do.

-- Has captions: we hold them.
UPDATE public.videos v
SET captions_available = true
WHERE v.captions_available IS NULL
  AND (
    EXISTS (
      SELECT 1 FROM public.video_transcript_documents d WHERE d.video_id = v.id
    )
    OR COALESCE(v.subtitle_availability -> 'manual_langs', '[]'::jsonb) <> '[]'::jsonb
    OR COALESCE(v.subtitle_availability -> 'auto_langs',  '[]'::jsonb) <> '[]'::jsonb
  );

-- Has none: somebody looked and the lists were empty. This is the only case
-- where NULL and false mean the same thing, and it is the case the column was
-- designed to distinguish - so it has to be filled in too, or a planner cannot
-- tell "looked, found nothing" from "never looked".
UPDATE public.videos v
SET captions_available = false
WHERE v.captions_available IS NULL
  AND v.subtitle_availability IS NOT NULL
  AND COALESCE(v.subtitle_availability -> 'manual_langs', '[]'::jsonb) = '[]'::jsonb
  AND COALESCE(v.subtitle_availability -> 'auto_langs',  '[]'::jsonb) = '[]'::jsonb;

COMMENT ON COLUMN public.videos.captions_available IS
  'Whether the video has captions at all.

   false = definitely none. true = it has them, and the tracks may be listed in
   subtitle_availability. NULL = nobody has looked yet, which is NOT the same as
   false, and must never be read as false: a transcript planner that does so
   skips every video it has no evidence about.

   Backfilled in 0013 from transcripts already stored and availability already
   recorded. What remains NULL needs a re-harvest; filling it in a migration
   would mean spending an API call per video to learn something the schema
   cannot know.';
