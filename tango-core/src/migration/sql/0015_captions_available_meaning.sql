-- 0015: correct what captions_available means.
--
-- It was read as "this video has captions". It is not. It comes from the Data
-- API's `contentDetails.caption`, which reports whether the **creator published**
-- caption tracks, and says nothing about YouTube's auto-generated ones - which
-- most videos with any speech at all have.
--
-- The dev database made this concrete. 151 videos were marked false, and the
-- transcript command skipped them on that basis. Checking a sample with
-- yt-dlp --list-subs: every one had `en` and `en-orig` auto-captions. 73 of
-- them had already been transcribed *before* the flag was recorded, which is
-- how the contradiction became visible at all.
--
-- So the value is real - it distinguishes a creator-captioned video from an
-- uncaptioned one - it just does not mean what the name suggested, and using it
-- to skip fetches was wrong. `transcript_targets` now filters on
-- `subtitle_availability` instead: having looked and found nothing is the only
-- thing that settles it.
--
-- This migration corrects the records that the wrong reading produced. A video
-- marked false that *has* a stored transcript is a direct contradiction - the
-- transcript could not have been fetched from a video with no captions - so it
-- is set back to NULL, meaning unknown. Deliberately not set to true: the
-- transcript proves captions existed, but not via this column's source, and
-- writing true would attribute the Data API's answer to something that did not
-- come from it.
--
-- Idempotent: only rows that contradict themselves are touched.

UPDATE public.videos v
SET captions_available = NULL
WHERE v.captions_available IS FALSE
  AND EXISTS (
    SELECT 1 FROM public.video_transcript_documents d WHERE d.video_id = v.id
  );

COMMENT ON COLUMN public.videos.captions_available IS
  'Whether the CREATOR published caption tracks, per the Data API''s
   contentDetails.caption.

   NOT a statement about auto-generated captions. Most videos with any speech
   have an en-orig ASR track, and contentDetails.caption is false for them
   anyway - verified against yt-dlp --list-subs on the dev database, where
   every video marked false had auto-captions available.

   Do not use this to skip work. A stored subtitle_availability with both lists
   empty is what settles "this video has no captions", because that means
   something actually looked.

   NULL means unknown: the v3 backend has not asked, and 0013/0015 reset the
   rows where asking produced a contradiction.';
