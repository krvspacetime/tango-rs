-- 0010: document the download URLs now stored with caption availability.
--
-- A comment-only migration. `subtitle_availability` is jsonb, so adding a key
-- to it needs no DDL and no backfill; the shape simply widens, and
-- `#[serde(default)]` reads an older row as an empty list rather than failing.
--
-- The value of storing the URLs is that a transcript pass makes one yt-dlp call
-- per video instead of two. The yt-dlp payload already carries a signed
-- `timedtext` URL for every WebVTT track, so downloading the file is a plain
-- GET: measured 2026-09-28 at ~700ms against ~15s for a yt-dlp fetch, which
-- re-extracts the YouTube webpage to find a URL the payload already contained.
-- Ten videos went from 285s to 108s on the pass that populates this, and to
-- 17s on the next.
--
-- Why a comment and not something more: the URLs are signed and expire, about
-- six hours out. They are worth storing precisely because they are used within
-- one run, and are re-derived when they stop working. They are not a durable
-- record of where a transcript came from, and the transcript rows deliberately
-- do not keep them.

COMMENT ON COLUMN public.videos.subtitle_availability IS
  'Caption tracks the yt-dlp backend saw:
     {"manual_langs": [...], "auto_langs": [...],
      "tracks": [{"lang": "en", "source": "manual", "url": "https://..."}]}

   NULL means unknown, not none: the v3 backend cannot see caption tracks, so a
   v3-only harvest leaves this NULL. Machine translations (tlang) are excluded
   by inspect_subtitles and never appear here.

   tracks holds signed timedtext URLs, which expire in about six hours. A row
   written before 0010 has no tracks key and deserialises to an empty list,
   which the transcript command answers by rediscovering. A missing key means
   "no usable URL", never "no captions".';
