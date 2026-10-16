use sea_orm_migration::prelude::*;

/// Removes a function that only ever existed on one database.
///
/// `search_transcripts_old` is the pre-0023 definition of `search_transcripts`,
/// renamed aside during the rewrite and never dropped. It is not in a migration
/// and not referenced in the source, but it was live, and once the RPCs are a
/// documented public interface an undocumented function sitting beside the real
/// one is a thing an integrator can find and reasonably call.
///
/// It is also the concrete form of a caveat raised about the fresh-database
/// story: every check of 0022 and 0023 was run against a database that had been
/// mutated while they were written, so the live schema and the migration
/// sequence could differ, and here they did. This makes them agree again. It
/// does not remove the need to replay the sequence against an empty database.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0025_drop_stray_search_transcripts_old.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // A no-op, and one that cannot be otherwise: the reverse would be
        // recreating a function that was only ever debris, on the single
        // database where it happened to survive. A reverted schema without it
        // is the schema every other database already has.
        Ok(())
    }
}
