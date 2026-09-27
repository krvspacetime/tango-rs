use sea_orm_migration::prelude::*;

/// Adds real channel metadata and the harvest-tab column.
///
/// `channels` rows used to be stubs written only to satisfy the videos foreign
/// key, leaving every statistic NULL. `videos.source_tab` records which tab a
/// video came from, which the flat listing could not otherwise say.
#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = include_str!("sql/0002_channel_metadata_and_source_tab.sql");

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
                ALTER TABLE public.videos DROP COLUMN IF EXISTS source_tab;
                ALTER TABLE public.channels DROP COLUMN IF EXISTS description;
                "#,
            )
            .await?;
        Ok(())
    }
}
