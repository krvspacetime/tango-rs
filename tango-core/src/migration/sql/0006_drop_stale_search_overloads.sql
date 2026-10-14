-- 0006: drop stale search_content overloads.
--
-- 0005 recreates search_content rather than replacing it, because the return
-- type and the parameter list both changed and PostgreSQL will not allow that
-- in place. Its `DROP FUNCTION IF EXISTS` names only the *new* signature, so a
-- database whose 0005 predates the `include_fuzzy` parameter is left holding
-- both of these:
--
--   search_content(text, int, int, boolean, text, regconfig)          stale
--   search_content(text, int, int, boolean, text, regconfig, boolean) current
--
-- Two overloads that differ only by a defaulted trailing argument are the case
-- PostgreSQL cannot resolve: any call that omits `include_fuzzy` and is still
-- a candidate for both is "ambiguous", because the older function has no such
-- parameter to exclude it. `include_fuzzy` is the discriminator.
--
-- What that breaks, measured against this database rather than assumed:
--
--   - `tango-rs doctor`'s search check, which calls
--     search_content('tango', page_size := 1). `page_size` is a shared
--     parameter, so it is ambiguous, and doctor reports a search failure and
--     tells you to run `migrate` on a database that is already migrated.
--   - Every bare `search_content('spider')` call in bench/search-queries.sql,
--     plus the ones naming only shared parameters (`exact_only`, `page_num`,
--     `page_size`, `p_channel_id`).
--
-- What it does *not* break: `tango-rs search` itself. `search.rs` passes all
-- seven arguments positionally, and arity alone rules the six-argument
-- function out. So the application kept working, which is precisely why the
-- damage stayed hidden in a diagnostic and a benchmark file rather than
-- surfacing as a failed harvest.
--
-- The fix is deliberately *not* to name the stale signature. Doing that repairs
-- this one database and leaves the next signature change to walk straight back
-- into the same trap, because the failure mode is a property of how PostgreSQL
-- resolves overloaded calls rather than of any particular signature. So this
-- drops every overload that is not the current one, whatever shape it has.
--
-- Idempotent: on a clean database, or on a re-run, the loop iterates zero
-- times and nothing is dropped.

DO $$
DECLARE
    -- The current signature, spelled exactly as `search.rs` binds it. Resolving
    -- a regprocedure to an oid compares argument types as well as arity, so a
    -- hypothetical seven-argument overload with different types would be caught
    -- here too, where a bare `pronargs = 7` check would let it survive.
    --
    -- This cast fails if the current function is absent. That is deliberate:
    -- 0005 always runs first, so its absence means the schema is already broken
    -- and the migration should say so rather than quietly dropping everything
    -- it finds.
    v_current oid := 'public.search_content(text, int, int, boolean, text, regconfig, boolean)'::regprocedure::oid;
    v_stale record;
BEGIN
    FOR v_stale IN
        SELECT p.oid
        FROM pg_proc p
        JOIN pg_namespace n ON n.oid = p.pronamespace
        WHERE n.nspname = 'public'
          AND p.proname = 'search_content'
          AND p.oid <> v_current
    LOOP
        RAISE NOTICE 'dropping stale search_content overload: %',
            v_stale.oid::regprocedure;
        EXECUTE format('DROP FUNCTION IF EXISTS %s', v_stale.oid::regprocedure);
    END LOOP;
END
$$;
