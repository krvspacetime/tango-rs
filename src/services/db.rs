use sea_orm::{ActiveValue::Set, DatabaseConnection, DbErr, EntityTrait};
use std::time::Instant;

use crate::entities::channel;
use crate::entities::video;
use crate::models::youtube::VideoRecord;

pub struct DbService {
    db_conn: DatabaseConnection,
}

impl DbService {
    pub fn new(db_conn: DatabaseConnection) -> Self {
        Self { db_conn }
    }

    /// Safely writes or updates a list of harvested video records
    pub async fn save_records(&self, records: Vec<VideoRecord>) -> anyhow::Result<()> {
        let db_start = Instant::now();
        eprintln!("[db] processing {} database writes...", records.len());

        for record in records {
            // 1. Foreign-Key Protection: Upsert parent channel stub first
            if let Some(ref channel_id) = record.detail.channel_id {
                let channel_title = record
                    .detail
                    .channel
                    .clone()
                    .unwrap_or_else(|| "Unknown Channel".to_string());

                let channel_thumbnail_url = record
                    .detail
                    .thumbnails
                    .as_ref()
                    .and_then(|t| t.first())
                    .map(|t| t.url.clone())
                    .unwrap_or_else(|| "".to_string());

                let now =
                    chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

                let channel_stub = channel::ActiveModel {
                    id: Set(channel_id.clone()),
                    title: Set(Some(channel_title)),
                    thumbnail_url: Set(Some(channel_thumbnail_url)),
                    created_at: Set(now),
                    updated_at: Set(now),
                    ..Default::default()
                };

                // Catch and consume RecordNotInserted error specifically for the channel stub
                match channel::Entity::insert(channel_stub)
                    .on_conflict(
                        sea_orm::sea_query::OnConflict::column(channel::Column::Id)
                            .do_nothing()
                            .to_owned(),
                    )
                    .exec(&self.db_conn)
                    .await
                {
                    Ok(_) => {}
                    Err(DbErr::RecordNotInserted) => {
                        // This is completely expected and safe to ignore.
                        // It means the channel is already present in your database,
                        // so our foreign-key safety constraint is satisfied.
                    }
                    Err(e) => return Err(anyhow::anyhow!(e)),
                }
            }

            // 2. Safe Upsert Video Record (using DO UPDATE, so RecordNotInserted is not thrown here)
            let active_model: video::ActiveModel = record.into();

            video::Entity::insert(active_model)
                .on_conflict(
                    sea_orm::sea_query::OnConflict::column(video::Column::Id)
                        .update_columns([
                            video::Column::Title,
                            video::Column::Description,
                            video::Column::PublishedAt,
                            video::Column::ThumbnailUrl,
                            video::Column::Thumbnails,
                            video::Column::Duration,
                            video::Column::Tags,
                            video::Column::CategoryId,
                            video::Column::ViewCount,
                            video::Column::LikeCount,
                            video::Column::CommentCount,
                            video::Column::DefaultLanguage,
                            video::Column::LiveBroadcastContent,
                            video::Column::StatsRefreshedAt,
                            video::Column::UpdatedAt,
                        ])
                        .to_owned(),
                )
                .exec(&self.db_conn)
                .await?;
        }

        eprintln!(
            "[db] database write batch finished in {:.2?}",
            db_start.elapsed()
        );
        Ok(())
    }
}
