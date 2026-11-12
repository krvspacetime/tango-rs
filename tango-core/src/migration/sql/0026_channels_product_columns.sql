-- 0026: product-gate columns on public.channels.
--
-- These are the site-product columns the reaactmucho stack needs on the
-- corpus channels table: how the channel is surfaced in the product
-- (`status`), whether membership is open for joining (`membership_open`), and
-- the external links the admin editor manages (`links`). They ride along with
-- the harvest data on the same row rather than living in a side table, which
-- keeps the admin channel editor and the harvest upsert step on one table.
--
-- Additive only; released migrations stay frozen.
ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS status text NOT NULL DEFAULT 'draft';

ALTER TABLE public.channels
  DROP CONSTRAINT IF EXISTS channels_status_check;

ALTER TABLE public.channels
  ADD CONSTRAINT channels_status_check
  CHECK (status IN ('draft', 'published'));

ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS membership_open boolean NOT NULL DEFAULT false;

ALTER TABLE public.channels
  ADD COLUMN IF NOT EXISTS links jsonb NOT NULL DEFAULT '[]'::jsonb
    CONSTRAINT channels_links_is_array CHECK (jsonb_typeof(links) = 'array');

CREATE INDEX IF NOT EXISTS channels_status_idx
  ON public.channels (status);
