-- 0009: record whether a video has captions at all, from the Data API.
--
-- `videos.subtitle_availability` (0008) says which languages exist and whether
-- each is manual or auto. The v3 backend cannot fill it: the track list needs a
-- `captions.list` call per video, at 50 quota units each, so a 500-video
-- channel would cost 25,000 units against a 10,000 daily budget.
--
-- What the API *does* give, in `contentDetails` and already requested as part
-- of every video fetch, is `caption`: a boolean saying whether captions exist
-- at all. It was being discarded, because the response model only captured
-- `duration` from that section.
--
-- The value is the ability to skip. A transcript workflow otherwise spends a
-- ~11s yt-dlp call to discover that a video has no captions, and on YouTube
-- most videos do have auto-generated ones, so the savings are modest - but
-- this costs no extra quota, since the field is already in every response, and
-- "definitely no" is worth more than "unknown" when planning a run.
--
-- Three states, and the distinction is load-bearing:
--
--   false  - the API or yt-dlp says there are no captions. Skip.
--   true   - something says captions exist, but the languages may still be
--            unknown. Worth attempting.
--   NULL   - nobody has looked. Worth attempting.
--
-- So `NULL` is never "no", the same rule as 0008. A planner must treat both
-- true and NULL as "maybe", and only false as a skip.
--
-- Invariant with subtitle_availability: `captions_available = false` implies
-- the availability lists are both empty. The yt-dlp path sets both from the
-- same `inspect_subtitles` result, so they cannot disagree. The v3 path leaves
-- subtitle_availability NULL, which is the "know they exist, do not know
-- which" state.

ALTER TABLE public.videos
  ADD COLUMN IF NOT EXISTS captions_available boolean;

-- Backfill for videos already harvested with yt-dlp, where the availability
-- lists are known and so the boolean is derivable. Restricted to rows where
-- subtitle_availability IS NOT NULL: a NULL there means "never looked", and
-- guessing from it would fabricate the very distinction above.
--
-- Idempotent: re-running re-derives the same value from the same source.
UPDATE public.videos
SET captions_available = (
        COALESCE(subtitle_availability->'manual_langs', '[]'::jsonb) <> '[]'::jsonb
     OR COALESCE(subtitle_availability->'auto_langs',  '[]'::jsonb) <> '[]'::jsonb
     )
WHERE subtitle_availability IS NOT NULL
  AND captions_available IS DISTINCT FROM (
        COALESCE(subtitle_availability->'manual_langs', '[]'::jsonb) <> '[]'::jsonb
     OR COALESCE(subtitle_availability->'auto_langs',  '[]'::jsonb) <> '[]'::jsonb
     );

COMMENT ON COLUMN public.videos.captions_available IS
  'Whether the video has captions at all.

   false = definitely none, skip a transcript fetch. true = captions exist but
   the languages may be unknown. NULL = nobody has looked, which is NOT the
   same as false.

   The v3 backend sets this from contentDetails.caption, which costs no extra
   quota because contentDetails is already requested. It cannot set
   subtitle_availability, which needs a per-video captions.list call.';
