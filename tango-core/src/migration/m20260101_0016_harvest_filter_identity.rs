use sea_orm_migration::prelude::*;

/// Records which title filter a completed harvest used.
///
/// Filtering changes what "complete" means. A run that kept only Game of
/// Thrones videos walked the whole channel, but it did not store the rest, and
/// the incremental boundary is defined as "everything below the waterline is
/// stored" — which is now false for a different filter.
///
/// Without this, `--include "game of thrones" @channel` would arm the boundary
/// on the strength of a previous *unfiltered* harvest and walk straight past
/// every video it was supposed to fetch, reporting itself complete. Same
/// failure as trusting a truncated run's waterline, and equally silent.
///
/// The filter's identity is stored beside the waterline, and the boundary arms
/// only when it matches the filter in use now.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0016_harvest_filter_identity.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Reversible without consequence: every existing row is NULL, and a
        // NULL identity simply never matches, which disarms the boundary until
        // the next completed run writes one. Safe, and strictly more
        // conservative than the unfiltered default of "all".
        manager
            .get_connection()
            .execute_unprepared(
                "ALTER TABLE public.channels \
                 DROP COLUMN IF EXISTS last_full_sync_filter;",
            )
            .await?;
        Ok(())
    }
}
