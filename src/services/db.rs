use sea_orm::{DatabaseConnection, EntityTrait};
use std::time::Instant;

use crate::models::entities::video::{ActiveModel, Column, Entity};
use crate::models::youtube::VideoRecord;

/// Writes or updates collected records in the PostgreSQL database using an upsert
pub async fn save_records(
    db_conn: &DatabaseConnection,
    records: Vec<VideoRecord>,
) -> anyhow::Result<()> {
    let db_start = Instant::now();
    eprintln!("[db] saving {} records...", records.len());

    for record in records {
        let active_model: ActiveModel = record.into();

        Entity::insert(active_model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(Column::Id)
                    .update_columns([
                        Column::Title,
                        Column::WebpageUrl,
                        Column::Duration,
                        Column::DurationString,
                        Column::ChannelId,
                        Column::ChannelName,
                        Column::UploaderId,
                        Column::ViewCount,
                        Column::LikeCount,
                        Column::CommentCount,
                        Column::UploadDate,
                        Column::Timestamp,
                        Column::Description,
                        Column::AgeLimit,
                        Column::IsLive,
                        Column::WasLive,
                        Column::PlaylistId,
                        Column::PlaylistTitle,
                        Column::PlaylistIndex,
                        Column::SubtitleAvailability,
                        Column::Thumbnails,
                        Column::Tags,
                        Column::Categories,
                    ])
                    .to_owned(),
            )
            .exec(db_conn)
            .await?;
    }

    eprintln!("[db] records saved in {:.2?}", db_start.elapsed());
    Ok(())
}
