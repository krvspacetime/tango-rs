use sea_orm::{ActiveValue::Set, DatabaseConnection, DbErr, EntityTrait};
use std::time::Instant;

use crate::entities::channel;
use crate::entities::playlist;
use crate::entities::playlist_video;
use crate::entities::video;
use crate::models::youtube::{PlaylistDetail, VideoRecord};

pub struct DbService {
    db_conn: DatabaseConnection,
}

impl DbService {
    pub fn new(db_conn: DatabaseConnection) -> Self {
        Self { db_conn }
    }

    pub async fn save_records(&self, records: Vec<VideoRecord>) -> anyhow::Result<()> {
        let db_start = Instant::now();
        eprintln!("[db] processing {} database writes...", records.len());

        for record in records {
            self.ensure_channel_stub(
                &record.detail.channel_id,
                &record.detail.channel,
                &record.detail.thumbnails,
            )
            .await?;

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

    /// Writes/updates playlist details into PostgreSQL [3.1.2]
    pub async fn save_playlist(&self, playlist: PlaylistDetail) -> anyhow::Result<()> {
        let db_start = Instant::now();

        let channel_id = playlist
            .channel_id
            .clone()
            .unwrap_or_else(|| "unknown_channel".to_string());
        self.ensure_channel_stub(
            &playlist.channel_id,
            &playlist.channel,
            &playlist.thumbnails,
        )
        .await?;

        let thumbnail_url = playlist
            .thumbnails
            .as_ref()
            .and_then(|t| t.first())
            .map(|t| t.url.clone())
            .unwrap_or_else(|| "".to_string());

        let thumbnails_json = serde_json::to_value(&playlist.thumbnails).ok();
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        let active_model = playlist::ActiveModel {
            id: Set(playlist.id),
            channel_id: Set(channel_id),
            title: Set(playlist.title),
            description: Set(playlist.description.unwrap_or_default()),
            published_at: Set(now),
            thumbnail_url: Set(thumbnail_url),
            thumbnails: Set(thumbnails_json),
            item_count: Set(playlist.entries.as_ref().map(|e| e.len() as i64)),
            privacy_status: Set(Some("public".to_string())),
            created_at: Set(now),
            updated_at: Set(now),
        };

        playlist::Entity::insert(active_model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(playlist::Column::Id)
                    .update_columns([
                        playlist::Column::Title,
                        playlist::Column::Description,
                        playlist::Column::ThumbnailUrl,
                        playlist::Column::Thumbnails,
                        playlist::Column::ItemCount,
                        playlist::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec(&self.db_conn)
            .await?;

        eprintln!("[db] saved playlist metadata in {:.2?}", db_start.elapsed());
        Ok(())
    }

    /// Links a video with a playlist at a specific positional order inside the junction table
    pub async fn save_playlist_video_relation(
        &self,
        playlist_id: String,
        video_id: String,
        position: i32,
    ) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        let active_model = playlist_video::ActiveModel {
            playlist_id: Set(playlist_id),
            video_id: Set(video_id),
            position: Set(position),
            playlist_item_id: Set(None),
            added_at: Set(Some(now)),
            created_at: Set(now),
            updated_at: Set(now),
        };

        playlist_video::Entity::insert(active_model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::columns([
                    playlist_video::Column::PlaylistId,
                    playlist_video::Column::VideoId,
                ])
                .update_column(playlist_video::Column::Position)
                .to_owned(),
            )
            .exec(&self.db_conn)
            .await?;

        Ok(())
    }

    /// Ensures a parent channel stub exists to satisfy Foreign-Key constraints
    async fn ensure_channel_stub(
        &self,
        channel_id_opt: &Option<String>,
        channel_name_opt: &Option<String>,
        thumbnails_opt: &Option<Vec<crate::models::youtube::Thumbnail>>,
    ) -> anyhow::Result<()> {
        if let Some(channel_id) = channel_id_opt {
            let channel_title = channel_name_opt
                .clone()
                .unwrap_or_else(|| "Unknown Channel".to_string());

            let channel_thumbnail_url = thumbnails_opt
                .as_ref()
                .and_then(|t| t.first())
                .map(|t| t.url.clone())
                .unwrap_or_else(|| "".to_string());

            let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

            let channel_stub = channel::ActiveModel {
                id: Set(channel_id.clone()),
                title: Set(Some(channel_title)),
                thumbnail_url: Set(Some(channel_thumbnail_url)),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            };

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
                Err(DbErr::RecordNotInserted) => {}
                Err(e) => return Err(anyhow::anyhow!(e)),
            }
        }
        Ok(())
    }
}
