use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, DatabaseConnection, DbErr, EntityTrait, QueryFilter,
    QuerySelect,
};
use std::collections::HashSet;
use std::time::Instant;

use crate::entities::channel;
use crate::entities::playlist;
use crate::entities::playlist_video;
use crate::entities::video;
use crate::models::youtube::{ChannelAbout, PlaylistDetail, VideoRecord};
use crate::models::youtube_v3::{ChannelDetails, PlaylistMemberRow, PlaylistRow, VideoRow};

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
                            video::Column::DurationSeconds,
                            video::Column::Tags,
                            video::Column::CategoryId,
                            video::Column::ViewCount,
                            video::Column::LikeCount,
                            video::Column::CommentCount,
                            video::Column::DefaultLanguage,
                            video::Column::LiveBroadcastContent,
                            video::Column::SubtitleAvailability,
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

    /// Every video id already stored, for skipping on a resumed harvest.
    ///
    /// Loaded once per run rather than queried per video: a channel with
    /// hundreds of videos would otherwise pay a round trip for each one.
    pub async fn existing_video_ids(&self) -> anyhow::Result<HashSet<String>> {
        let rows = video::Entity::find()
            .select_only()
            .column(video::Column::Id)
            .into_tuple::<String>()
            .all(&self.db_conn)
            .await?;
        Ok(rows.into_iter().collect())
    }

    /// The page token an interrupted harvest should resume from, if any.
    pub async fn harvest_resume_token(&self, channel_id: &str) -> anyhow::Result<Option<String>> {
        let token = channel::Entity::find_by_id(channel_id.to_string())
            .select_only()
            .column(channel::Column::HarvestPageToken)
            .into_tuple::<Option<String>>()
            .one(&self.db_conn)
            .await?;
        Ok(token.flatten())
    }

    pub async fn set_harvest_resume_token(
        &self,
        channel_id: &str,
        token: Option<&str>,
    ) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        channel::Entity::update_many()
            .col_expr(
                channel::Column::HarvestPageToken,
                sea_orm::sea_query::Expr::value(token.map(|t| t.to_string())),
            )
            .col_expr(
                channel::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(channel::Column::Id.eq(channel_id))
            .exec(&self.db_conn)
            .await?;
        Ok(())
    }

    /// Marks the given videos as having appeared in their channel's Shorts tab.
    ///
    /// Returns how many rows actually changed. Videos that were never harvested
    /// are silently absent: the Data API has no Shorts tab, so this is the only
    /// place that fact can come from, and a Short we have not harvested has
    /// no row to mark.
    pub async fn mark_videos_as_shorts(&self, ids: &[String]) -> anyhow::Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let result = video::Entity::update_many()
            .col_expr(
                video::Column::SourceTab,
                sea_orm::sea_query::Expr::value("shorts".to_string()),
            )
            .col_expr(
                video::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(
                    chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap()),
                ),
            )
            .filter(video::Column::Id.is_in(ids.to_vec()))
            // `source_tab <> 'shorts'` is NULL, not true, for a NULL column, so
            // it would silently skip every unclassified video - which is
            // exactly the set this command exists to fill in.
            .filter(
                Condition::any()
                    .add(video::Column::SourceTab.is_null())
                    .add(video::Column::SourceTab.ne("shorts")),
            )
            .exec(&self.db_conn)
            .await?;
        Ok(result.rows_affected)
    }

    /// Records that a channel has been completely harvested.
    ///
    /// `last_full_sync_at` is the only answer to "do I have everything from
    /// this channel?", so it is written only when a run actually reached the
    /// end. A run cut short by `--limit` must not set it, or a truncated
    /// harvest would be indistinguishable from a complete one.
    pub async fn mark_channel_synced(
        &self,
        channel_id: &str,
        latest_published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
        complete: bool,
    ) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        let mut update = channel::Entity::update_many()
            .col_expr(
                channel::Column::UpdatedAt,
                sea_orm::sea_query::Expr::value(now),
            )
            .filter(channel::Column::Id.eq(channel_id));

        if let Some(latest) = latest_published_at {
            update = update.col_expr(
                channel::Column::LatestPublishedAt,
                sea_orm::sea_query::Expr::value(latest),
            );
        }
        if complete {
            update = update.col_expr(
                channel::Column::LastFullSyncAt,
                sea_orm::sea_query::Expr::value(now),
            );
        }

        update.exec(&self.db_conn).await?;
        Ok(())
    }

    /// Upserts real channel metadata over whatever stub exists.
    ///
    /// `video_count`, lifetime `view_count`, and `hidden_subscriber_count` are
    /// left untouched: yt-dlp does not expose them, and zeroing them on every
    /// yt-dlp run would erase whatever the v3 backend recorded.
    pub async fn save_channel_metadata(&self, about: &ChannelAbout) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        let title = about
            .title
            .clone()
            .or_else(|| about.channel.clone())
            .unwrap_or_else(|| "Unknown Channel".to_string());

        // yt-dlp reports the handle as the entry id, e.g. "@veritasium".
        let handle = about.handle.clone().filter(|h| h.starts_with('@'));

        let thumbnail_url = about
            .thumbnails
            .as_ref()
            .and_then(|t| t.last())
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let thumbnails_json = serde_json::to_value(&about.thumbnails).ok();

        let model = channel::ActiveModel {
            id: Set(about.channel_id.clone()),
            handle: Set(handle),
            description: Set(about.description.clone()),
            title: Set(Some(title)),
            thumbnail_url: Set(Some(thumbnail_url)),
            thumbnails: Set(thumbnails_json),
            subscriber_count: Set(about.channel_follower_count.map(|c| c as i64)),
            stats_refreshed_at: Set(Some(now)),
            // Required even though the row usually already exists: Postgres
            // validates the proposed tuple before resolving the conflict.
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        };

        channel::Entity::insert(model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(channel::Column::Id)
                    .update_columns([
                        channel::Column::Handle,
                        channel::Column::Description,
                        channel::Column::Title,
                        channel::Column::ThumbnailUrl,
                        channel::Column::Thumbnails,
                        channel::Column::SubscriberCount,
                        channel::Column::StatsRefreshedAt,
                        channel::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec(&self.db_conn)
            .await?;

        Ok(())
    }

    /// Links a harvested video to its channel's uploads playlist.
    ///
    /// A channel's flat listing already reports the uploads playlist id and
    /// each video's index within it, so this only needs the two identifiers.
    pub async fn save_uploads_playlist(
        &self,
        playlist_id: &str,
        playlist_title: &str,
        channel_id: &str,
    ) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        let model = playlist::ActiveModel {
            id: Set(playlist_id.to_string()),
            channel_id: Set(channel_id.to_string()),
            title: Set(playlist_title.to_string()),
            // The uploads playlist has no description or real publish date;
            // recorded as empty and now rather than left NULL, matching how
            // discovered playlists are stored.
            description: Set(String::new()),
            published_at: Set(now),
            thumbnail_url: Set(String::new()),
            thumbnails: Set(None),
            item_count: Set(None),
            privacy_status: Set(Some("public".to_string())),
            created_at: Set(now),
            updated_at: Set(now),
        };

        match playlist::Entity::insert(model)
            .on_conflict(
                // A discovered harvest of the same playlist will have real
                // metadata; do not overwrite it with these placeholders.
                sea_orm::sea_query::OnConflict::column(playlist::Column::Id)
                    .do_nothing()
                    .to_owned(),
            )
            .exec(&self.db_conn)
            .await
        {
            Ok(_) => Ok(()),
            // A no-op conflict returns no rows, which sea-orm surfaces as an
            // error. The row already exists, which is the desired outcome.
            Err(DbErr::RecordNotInserted) => Ok(()),
            Err(e) => Err(anyhow::anyhow!(e)),
        }
    }

    /// Upserts a channel resolved through the Data API.
    ///
    /// Unlike the yt-dlp metadata path this fills every statistic column,
    /// because the API is the only source for `video_count`, `view_count`, and
    /// `hidden_subscriber_count`.
    pub async fn save_channel_v3(&self, details: &ChannelDetails) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        let thumbnails_json = serde_json::to_value(&details.thumbnails).ok();

        let model = channel::ActiveModel {
            id: Set(details.id.clone()),
            handle: Set(details.handle.clone()),
            description: Set(details.description.clone()),
            uploads_playlist_id: Set(Some(details.uploads_playlist_id.clone())),
            title: Set(Some(details.title.clone())),
            thumbnail_url: Set(Some(details.thumbnail_url.clone())),
            thumbnails: Set(thumbnails_json),
            subscriber_count: Set(details.subscriber_count),
            video_count: Set(details.video_count),
            view_count: Set(details.view_count),
            hidden_subscriber_count: Set(details.hidden_subscriber_count),
            stats_refreshed_at: Set(details.stats_refreshed_at),
            created_at: Set(now),
            updated_at: Set(now),
            ..Default::default()
        };

        channel::Entity::insert(model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(channel::Column::Id)
                    .update_columns([
                        channel::Column::Handle,
                        channel::Column::Description,
                        channel::Column::UploadsPlaylistId,
                        channel::Column::Title,
                        channel::Column::ThumbnailUrl,
                        channel::Column::Thumbnails,
                        channel::Column::SubscriberCount,
                        channel::Column::VideoCount,
                        channel::Column::ViewCount,
                        channel::Column::HiddenSubscriberCount,
                        channel::Column::StatsRefreshedAt,
                        channel::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec(&self.db_conn)
            .await?;

        Ok(())
    }

    /// Upserts videos produced by the Data API backend.
    ///
    /// `source_tab` is intentionally excluded from the conflict update: the
    /// API cannot determine it, and writing NULL here would erase a value a
    /// yt-dlp harvest had already established.
    pub async fn save_videos_v3(&self, rows: Vec<VideoRow>) -> anyhow::Result<()> {
        for row in rows {
            let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
            let model = video::ActiveModel {
                id: Set(row.id),
                channel_id: Set(row.channel_id),
                title: Set(row.title),
                description: Set(row.description),
                published_at: Set(row.published_at),
                thumbnail_url: Set(row.thumbnail_url),
                thumbnails: Set(row.thumbnails),
                duration_seconds: Set(row.duration_seconds),
                tags: Set(row.tags),
                category_id: Set(row.category_id),
                view_count: Set(row.view_count),
                like_count: Set(row.like_count),
                comment_count: Set(row.comment_count),
                default_language: Set(row.default_language),
                live_broadcast_content: Set(row.live_broadcast_content),
                captions_available: Set(row.captions_available),
                source_tab: sea_orm::ActiveValue::NotSet,
                // Deliberately not Set(None): the API cannot see caption tracks,
                // so writing NULL here would erase the record a yt-dlp harvest
                // established, exactly as source_tab would be erased above.
                subtitle_availability: sea_orm::ActiveValue::NotSet,
                stats_refreshed_at: Set(Some(now)),
                created_at: Set(now),
                updated_at: Set(now),
                transcript_status: Set("pending".to_string()),
            };

            video::Entity::insert(model)
                .on_conflict(
                    sea_orm::sea_query::OnConflict::column(video::Column::Id)
                        .update_columns([
                            video::Column::ChannelId,
                            video::Column::Title,
                            video::Column::Description,
                            video::Column::PublishedAt,
                            video::Column::ThumbnailUrl,
                            video::Column::Thumbnails,
                            video::Column::DurationSeconds,
                            video::Column::Tags,
                            video::Column::CategoryId,
                            video::Column::ViewCount,
                            video::Column::LikeCount,
                            video::Column::CommentCount,
                            video::Column::DefaultLanguage,
                            video::Column::LiveBroadcastContent,
                            video::Column::CaptionsAvailable,
                            video::Column::SubtitleAvailability,
                            video::Column::StatsRefreshedAt,
                            video::Column::UpdatedAt,
                        ])
                        .to_owned(),
                )
                .exec(&self.db_conn)
                .await?;
        }
        Ok(())
    }

    pub async fn save_playlists_v3(&self, rows: Vec<PlaylistRow>) -> anyhow::Result<()> {
        for row in rows {
            let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
            let model = playlist::ActiveModel {
                id: Set(row.id),
                channel_id: Set(row.channel_id),
                title: Set(row.title),
                description: Set(row.description),
                published_at: Set(row.published_at),
                thumbnail_url: Set(row.thumbnail_url),
                thumbnails: Set(row.thumbnails),
                item_count: Set(row.item_count),
                privacy_status: Set(row.privacy_status),
                created_at: Set(now),
                updated_at: Set(now),
            };

            playlist::Entity::insert(model)
                .on_conflict(
                    sea_orm::sea_query::OnConflict::column(playlist::Column::Id)
                        .update_columns([
                            playlist::Column::ChannelId,
                            playlist::Column::Title,
                            playlist::Column::Description,
                            playlist::Column::PublishedAt,
                            playlist::Column::ThumbnailUrl,
                            playlist::Column::Thumbnails,
                            playlist::Column::ItemCount,
                            playlist::Column::PrivacyStatus,
                            playlist::Column::UpdatedAt,
                        ])
                        .to_owned(),
                )
                .exec(&self.db_conn)
                .await?;
        }
        Ok(())
    }

    pub async fn save_playlist_members_v3(
        &self,
        members: Vec<PlaylistMemberRow>,
    ) -> anyhow::Result<()> {
        for member in members {
            let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
            let model = playlist_video::ActiveModel {
                playlist_id: Set(member.playlist_id),
                video_id: Set(member.video_id),
                position: Set(member.position),
                playlist_item_id: Set(member.playlist_item_id),
                added_at: Set(member.added_at),
                created_at: Set(now),
                updated_at: Set(now),
            };

            playlist_video::Entity::insert(model)
                .on_conflict(
                    sea_orm::sea_query::OnConflict::columns([
                        playlist_video::Column::PlaylistId,
                        playlist_video::Column::VideoId,
                    ])
                    .update_columns([
                        playlist_video::Column::Position,
                        playlist_video::Column::PlaylistItemId,
                        playlist_video::Column::AddedAt,
                        playlist_video::Column::UpdatedAt,
                    ])
                    .to_owned(),
                )
                .exec(&self.db_conn)
                .await?;
        }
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
