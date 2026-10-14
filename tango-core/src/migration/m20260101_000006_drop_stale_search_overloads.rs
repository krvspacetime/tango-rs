use sea_orm_migration::prelude::*;

/// Drops `search_content` overloads that are not the current signature.
///
/// 0005 recreates the function because its parameter list and return type
/// changed, but its `DROP FUNCTION IF EXISTS` names only the new signature. A
/// database whose 0005 predates `include_fuzzy` is left with two overloads that
/// differ only by a defaulted trailing argument, and PostgreSQL cannot resolve
/// a call that names no parameter unique to the newer one.
///
/// That hits `doctor`'s own search check and every bare call in
/// bench/search-queries.sql. It does not hit `search.rs`, which passes all
/// seven arguments positionally and so resolves by arity - which is why this
/// stayed hidden in the diagnostic rather than surfacing as a failed search.
///
/// Naming the stale signature would repair that one database and leave the next
/// signature change to reintroduce the same trap, so this drops every overload
/// that is not the current one.
///
/// Idempotent: a clean database, or a re-run, drops nothing.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0006_drop_stale_search_overloads.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // Deliberately empty, and the only migration here without a real
        // reverse. Reverting it would mean recreating an ambiguous overload,
        // and the ambiguous state is the entire reason this migration exists -
        // there is no version of it worth returning to.
        //
        // A no-op is still safe rather than merely convenient: the current
        // function is never touched, so a reverted schema searches correctly.
        // It just stops being the thing that can drift back into ambiguity.
        Ok(())
    }
}
