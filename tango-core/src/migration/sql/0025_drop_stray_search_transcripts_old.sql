-- ---------------------------------------------------------------------------
-- Drop the stray `search_transcripts_old`.
--
-- It appears in no migration and is referenced nowhere in the source: it is the
-- nine-argument pre-0023 definition, renamed aside while the require_all and
-- context_matches rewrite was being tested, and then left on the database that
-- existed. A database built by replaying the migrations has never had it, so
-- this statement is a no-op there.
--
-- Its whole purpose is to make the live database agree with what the migration
-- sequence describes, which matters the moment the RPCs are documented as a
-- public interface: `search_transcripts_old` looks like part of that interface
-- from the outside, and it is not, and it existed only here.
--
-- Recorded as a migration rather than dropped by hand, because the migration
-- list is where this project keeps the record of what changed and why.
--
-- The argument list is spelled out in full. `DROP FUNCTION IF EXISTS` against
-- the wrong signature is a silent no-op rather than an error, which is the trap
-- 0023 documents two files over.
-- ---------------------------------------------------------------------------

DROP FUNCTION IF EXISTS public.search_transcripts_old(
    text, integer, integer, boolean, text, text, text, text, boolean
);
