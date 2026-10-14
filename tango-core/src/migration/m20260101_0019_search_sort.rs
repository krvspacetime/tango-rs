use sea_orm_migration::prelude::*;

/// Lets a search be sorted: `relevance` (default), `published_at` or `title`.
///
/// Sorting lives inside `search_all_hits`, not in the paging wrapper, because
/// `search_content` applies `LIMIT ... OFFSET` to whatever the function
/// returned. Sorting afterwards would reorder whichever rows relevance had
/// already chosen, so page 2 of a date-sorted search would be the second-best
/// ten matches rather than the next ten.
///
/// Sorting by anything but relevance discards the tier ordering. That is what
/// the request means — "the newest of whatever matched" — and it is why `desc`
/// has no effect on `relevance`, which is always best-first. `score` is not
/// offered as a key: ts_rank is not comparable across tiers, which is the
/// reason the tiers exist.
///
/// `search_content_count` is unchanged and takes no sort. Order cannot change
/// how many rows match, and a count that took arguments it ignored would be a
/// second thing to keep in step.
///
/// The `h.id` tiebreak appended here fixes a latent paging bug rather than
/// adding an option: the previous order ended at `h.title`, which is not
/// unique, so two rows identical in every other respect could swap between two
/// pages of the same request.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0019_search_sort.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // A no-op, like 0010 through 0018. The reverse means reinstating the
        // previous two function bodies, which is the duplication 0014 exists to
        // prevent, and would drop the `h.id` tiebreak a revert should not be
        // allowed to lose. A reverted search still sorts by relevance.
        Ok(())
    }
}
