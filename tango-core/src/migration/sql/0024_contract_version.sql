-- ---------------------------------------------------------------------------
-- The public RPC contract gets a version.
--
-- The search functions have been a de facto public interface since 0020: a
-- database is enough to search the corpus, and nothing on that path requires
-- tango-api. What was missing was any way for a caller to know which revision
-- of that interface they were talking to.
--
-- 0023 is the reason this is not theoretical. It changed `require_all` from
-- "every term in one cue" to "every term anywhere in the video's body" and
-- widened the `context_matches` window from +-30 s to +-300 s. Both are visible
-- in the numbers a caller receives, and neither is visible in the signature
-- they compiled against, so a caller on the other side of that migration saw
-- only its own results change.
--
-- The rule, which docs/rpc.md states for integrators: any migration that
-- changes a public function's signature, its semantics, or a documented column
-- of its result must update this function in the same migration.
--
-- 1.0.0 is declared at 0023. It describes the interface as it now stands,
-- including the pre-contract history rather than pretending the interface
-- began here.
-- ---------------------------------------------------------------------------

CREATE OR REPLACE FUNCTION public.tango_contract_version()
RETURNS text
LANGUAGE sql
STABLE
SET search_path = ''
AS $$
  SELECT '1.0.0'
$$;

COMMENT ON FUNCTION public.tango_contract_version() IS
  'The version of the SQL RPC contract this database implements. A caller that
   pins a contract version can assert it at startup rather than discovering a
   semantic change in its own results, which is what happened to anyone on the
   far side of 0023. Bumped in the same migration that changes any public
   signature, semantics, or documented result column. See docs/rpc.md.';
