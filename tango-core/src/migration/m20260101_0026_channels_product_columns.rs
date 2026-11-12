use sea_orm_migration::prelude::*;

/// Adds the site-product columns to `public.channels`: `status`,
/// `membership_open`, and `links`.
///
/// The harvester owns this table, so product-surface columns ride on it
/// instead of a side table: the admin channel editor, the harvest upsert, and
/// the API all read the same row. `status` is the gate the product shows.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0026_channels_product_columns.sql");

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                r#"
                ALTER TABLE public.channels DROP CONSTRAINT IF EXISTS channels_status_check;
                DROP INDEX IF EXISTS channels_status_idx;
                ALTER TABLE public.channels DROP COLUMN IF EXISTS status;
                ALTER TABLE public.channels DROP COLUMN IF EXISTS membership_open;
                ALTER TABLE public.channels DROP COLUMN IF EXISTS links;
                "#,
            )
            .await?;
        Ok(())
    }
}
