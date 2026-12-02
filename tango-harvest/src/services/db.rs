use sea_orm::{
    ActiveValue::Set, ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, DbBackend,
    DbErr, EntityTrait, QueryFilter, QuerySelect, Statement, TransactionTrait,
};
use std::collections::HashSet;
use std::time::Instant;

use crate::models::youtube::{
    ChannelAbout, Chapter, PlaylistDetail, SubtitleAvailability, VideoRecord,
};
use crate::models::youtube_v3::{ChannelDetails, PlaylistMemberRow, PlaylistRow, VideoRow};
use crate::status::StatusReport;
use crate::transcript::ParsedCue;
use crate::transcript_filter::VideoScope;
use tango_core::entities::channel;
use tango_core::entities::chapter;
use tango_core::entities::playlist;
use tango_core::entities::playlist_video;
use tango_core::entities::transcript;
use tango_core::entities::transcript_document;
use tango_core::entities::video;

/// Cue rows per INSERT when storing a transcript.
///
/// Eight parameters per row and a 65,535-parameter ceiling per statement, so
/// the arithmetic limit is 8,191 rows. This is 1,000: comfortably under it, and
/// a smaller statement plans faster. See the call site for why it is not one
/// statement at all.
const TRANSCRIPT_CUE_BATCH: usize = 1_000;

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

    /// Which of `ids` are not in the database.
    ///
    /// Used before a chapter run so an explicitly named video that was never
    /// harvested is reported as such, rather than silently matching nothing and
    /// looking like a video with no chapters. Ordered as the caller passed them.
    pub async fn missing_video_ids(&self, ids: &[String]) -> anyhow::Result<Vec<String>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = video::Entity::find()
            .select_only()
            .column(video::Column::Id)
            .filter(video::Column::Id.is_in(ids.iter().cloned()))
            .into_tuple::<String>()
            .all(&self.db_conn)
            .await?;
        let found: HashSet<String> = rows.into_iter().collect();
        Ok(ids
            .iter()
            .filter(|id| !found.contains(*id))
            .cloned()
            .collect())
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

    /// The `UC...` id for an `@handle`, for a caller that has only the handle.
    pub async fn channel_id_for_handle(&self, handle: &str) -> anyhow::Result<Option<String>> {
        let row = self
            .db_conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id FROM public.channels WHERE handle = $1",
                [handle.to_string().into()],
            ))
            .await?;
        match row {
            Some(row) => Ok(Some(row.try_get("", "id")?)),
            None => Ok(None),
        }
    }

    /// Totals for the whole database, or one channel.
    ///
    /// Two aggregates rather than seven counts, and the difference matters on a
    /// remote instance: this is a status check, and it should not cost a round
    /// trip per line item.
    ///
    /// `channel_id` of `None` means every channel. Written as one query with a
    /// parameter so the two cases cannot drift apart.
    pub async fn channel_status(&self, channel_id: Option<&str>) -> anyhow::Result<StatusReport> {
        let sql = "SELECT \
            (SELECT count(*) FROM public.channels c \
              WHERE $1::text IS NULL OR c.id = $1) AS channels, \
            (SELECT count(*) FROM public.channels c \
              WHERE c.last_full_sync_at IS NOT NULL \
                AND ($1::text IS NULL OR c.id = $1)) AS channels_fully_synced, \
            (SELECT count(*) FROM public.videos v \
              WHERE $1::text IS NULL OR v.channel_id = $1) AS videos, \
            (SELECT count(*) FROM public.playlists p \
              WHERE $1::text IS NULL OR p.channel_id = $1) AS playlists, \
            (SELECT count(DISTINCT d.video_id) FROM public.video_transcript_documents d \
              JOIN public.videos v ON v.id = d.video_id \
              WHERE $1::text IS NULL OR v.channel_id = $1) AS videos_with_transcripts, \
            -- Mirrors transcript_targets() exactly. It used to filter on
            -- captions_available, which made this number disagree with what the
            -- command would actually do - the same mistake 0015 fixed, in a
            -- second place. A status that under-reports outstanding work is
            -- worse than none.
            (SELECT count(*) FROM public.videos v \
              WHERE (v.subtitle_availability IS NULL \
                 OR COALESCE(v.subtitle_availability->'manual_langs','[]'::jsonb) <> '[]'::jsonb \
                 OR COALESCE(v.subtitle_availability->'auto_langs','[]'::jsonb) <> '[]'::jsonb) \
                AND NOT EXISTS (SELECT 1 FROM public.video_transcript_documents d \
                                 WHERE d.video_id = v.id) \
                AND ($1::text IS NULL OR v.channel_id = $1)) AS transcripts_pending, \
            (SELECT count(*) FROM public.videos v \
              WHERE v.subtitle_availability IS NOT NULL \
                AND COALESCE(v.subtitle_availability->'manual_langs','[]'::jsonb) = '[]'::jsonb \
                AND COALESCE(v.subtitle_availability->'auto_langs','[]'::jsonb) = '[]'::jsonb \
                AND ($1::text IS NULL OR v.channel_id = $1)) AS videos_no_captions, \
            (SELECT count(*) FROM public.videos v \
              WHERE v.captions_available IS FALSE \
                AND v.subtitle_availability IS NULL \
                AND ($1::text IS NULL OR v.channel_id = $1)) AS videos_unchecked_creator_captions";

        let row = self
            .db_conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [channel_id.map(str::to_string).into()],
            ))
            .await?;

        let Some(row) = row else {
            return Ok(StatusReport::default());
        };

        // Every count is a `bigint`, and sqlx-postgres has no u64 codec.
        let read = |name: &str| -> anyhow::Result<u64> {
            let v: i64 = row.try_get("", name)?;
            Ok(v.max(0) as u64)
        };

        Ok(StatusReport {
            channels: read("channels")?,
            channels_fully_synced: read("channels_fully_synced")?,
            videos: read("videos")?,
            playlists: read("playlists")?,
            videos_with_transcripts: read("videos_with_transcripts")?,
            transcripts_pending: read("transcripts_pending")?,
            videos_no_captions: read("videos_no_captions")?,
            videos_unchecked_creator_captions: read("videos_unchecked_creator_captions")?,
        })
    }

    /// The high-water mark an incremental harvest stops at, and whether it
    /// applies to *this* filter.
    ///
    /// Returns `(latest_published_at, applies_to_current_filter)`. The caller
    /// should only act on the boundary when the timestamp is present.
    ///
    /// Two things have to line up, and both are silent failures if they do not:
    ///
    ///   - `is_complete`. `latest_published_at` alone does not mean "everything
    ///     below this is stored". A previous run that hit `--limit` records the
    ///     newest video it saw and stops, so the watermark sits at the top of a
    ///     *partial* harvest.
    ///   - the filter identity. A run that kept only Game of Thrones did not
    ///     store the rest, so an unfiltered - or differently filtered - run
    ///     must not stop at the same point. That is what 0016 exists for.
    pub async fn channel_harvest_watermark(
        &self,
        channel_id: &str,
        filter_identity: &str,
    ) -> anyhow::Result<(Option<chrono::DateTime<chrono::FixedOffset>>, bool)> {
        let row = self
            .db_conn
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT c.latest_published_at, c.last_full_sync_at, \
                 coalesce(c.last_full_sync_filter, 'all') AS filter \
                 FROM public.channels c WHERE c.id = $1",
                [channel_id.into()],
            ))
            .await?;

        let Some(row) = row else {
            return Ok((None, false));
        };
        let latest: Option<chrono::DateTime<chrono::FixedOffset>> =
            row.try_get("", "latest_published_at")?;
        let last_full: Option<chrono::DateTime<chrono::FixedOffset>> =
            row.try_get("", "last_full_sync_at")?;
        let stored_filter: String = row.try_get("", "filter")?;

        Ok((
            latest,
            latest.is_some() && last_full.is_some() && stored_filter == filter_identity,
        ))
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
        filter_identity: &str,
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
            update = update
                .col_expr(
                    channel::Column::LastFullSyncAt,
                    sea_orm::sea_query::Expr::value(now),
                )
                // Stored with the waterline so the next run can tell whether
                // the boundary below it was written by a run that kept the same
                // videos. Without this, a filtered run stops at an unfiltered
                // harvest's waterline and walks past everything it excluded.
                .col_expr(
                    channel::Column::LastFullSyncFilter,
                    sea_orm::sea_query::Expr::value(filter_identity),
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
                chapters_status: Set("pending".to_string()),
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

    // -----------------------------------------------------------------------
    // Transcripts
    // -----------------------------------------------------------------------

    /// Videos worth attempting a transcript fetch for, newest first.
    ///
    /// Accepts a `UC...` id or an `@handle`; a URL is reduced by the caller to
    /// one of those first, so both are matched in the same query.
    ///
    /// The filter is *not* `captions_available IS DISTINCT FROM false`, and
    /// that is a correction rather than a preference.
    ///
    /// `captions_available` comes from the Data API's `contentDetails.caption`,
    /// which reports whether the **creator published** caption tracks. It says
    /// nothing about YouTube's auto-generated ones, and most videos with any
    /// speech at all have those. Verified on the dev database: of 151 videos
    /// marked false, every one checked had `en` and `en-orig` auto-captions.
    /// Skipping on that column silently refuses to fetch transcripts that are
    /// there.
    ///
    /// What *does* settle it is having looked: a stored `subtitle_availability`
    /// with both lists empty means yt-dlp found nothing. Everything else is
    /// either known to have captions or never examined, and both are worth the
    /// call.
    pub async fn transcript_targets(
        &self,
        filter: &VideoScope,
        limit: u64,
        skip_existing: bool,
    ) -> anyhow::Result<Vec<TranscriptTarget>> {
        let skip = if skip_existing {
            "AND NOT EXISTS (SELECT 1 FROM public.video_transcript_documents d              WHERE d.video_id = v.id)"
        } else {
            ""
        };
        // The filter's clause and its placeholders are built together, so they
        // cannot drift out of step.
        let (clause, filter_values) = filter.where_clause();

        let mut values = filter_values;
        values.push((limit as i64).into());
        // The limit's own placeholder, not a hardcoded `$1`. The filter
        // occupies `$1..$n`, and a fixed `$1` here collides with its first
        // value: `--min-duration 600` silently became "limit 600" instead of
        // erroring, which looks like a large result set rather than a bug.
        let limit_pos = values.len();

        let sql = format!(
            "SELECT v.id, v.subtitle_availability, v.captions_available              FROM public.videos v              JOIN public.channels c ON c.id = v.channel_id              WHERE TRUE                AND (v.subtitle_availability IS NULL                  OR COALESCE(v.subtitle_availability->'manual_langs', '[]'::jsonb) <> '[]'::jsonb                  OR COALESCE(v.subtitle_availability->'auto_langs',  '[]'::jsonb) <> '[]'::jsonb)                {clause}                {skip}              ORDER BY v.published_at DESC              LIMIT ${limit_pos}",
        );

        let rows = self
            .db_conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                &sql,
                values,
            ))
            .await
            .map_err(|e| anyhow::anyhow!("could not list transcript targets: {e}"))?;

        let mut targets = Vec::with_capacity(rows.len());
        for row in rows {
            let availability: Option<serde_json::Value> =
                row.try_get("", "subtitle_availability")?;
            // NULL here means unknown, not empty. A JSON null or a missing key
            // is treated the same way rather than becoming an empty list.
            let availability = match availability {
                Some(serde_json::Value::Object(map)) => {
                    serde_json::from_value(serde_json::Value::Object(map)).ok()
                }
                _ => None,
            };
            targets.push(TranscriptTarget {
                id: row.try_get("", "id")?,
                availability,
            });
        }
        Ok(targets)
    }

    /// Records which caption tracks a video has, so discovery is paid once.
    ///
    /// The fetch is the expensive half of a transcript pass and discovery is a
    /// separate yt-dlp invocation, so discarding this would mean paying for it
    /// again on every run.
    pub async fn save_subtitle_availability(
        &self,
        video_id: &str,
        availability: &SubtitleAvailability,
    ) -> anyhow::Result<()> {
        let json = serde_json::to_value(availability)?;
        video::Entity::update_many()
            .col_expr(
                video::Column::SubtitleAvailability,
                sea_orm::sea_query::Expr::cust(format!(
                    "'{}'::jsonb",
                    json.to_string().replace('\'', "''")
                )),
            )
            .filter(video::Column::Id.eq(video_id))
            .exec(&self.db_conn)
            .await?;
        Ok(())
    }

    /// Replaces one transcript: cues and deduplicated document together.
    ///
    /// Delete-then-insert rather than an upsert, because a re-fetch is a
    /// replacement — YouTube can re-cut a caption track, leaving stale cues
    /// behind that no longer correspond to any timestamp in the new file.
    pub async fn save_transcript(
        &self,
        video_id: &str,
        lang: &str,
        source: &str,
        cues: &[ParsedCue],
        document: &str,
    ) -> anyhow::Result<()> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        let txn = self.db_conn.begin().await?;

        transcript::Entity::delete_many()
            .filter(transcript::Column::VideoId.eq(video_id))
            .filter(transcript::Column::Lang.eq(lang))
            .filter(transcript::Column::Source.eq(source))
            .exec(&txn)
            .await?;

        transcript_document::Entity::delete_many()
            .filter(transcript_document::Column::VideoId.eq(video_id))
            .filter(transcript_document::Column::Lang.eq(lang))
            .filter(transcript_document::Column::Source.eq(source))
            .exec(&txn)
            .await?;

        if !cues.is_empty() {
            let rows: Vec<transcript::ActiveModel> = cues
                .iter()
                .map(|cue| transcript::ActiveModel {
                    video_id: Set(video_id.to_string()),
                    lang: Set(lang.to_string()),
                    source: Set(source.to_string()),
                    cue_index: Set(cue.index),
                    start_ms: Set(cue.start_ms),
                    end_ms: Set(cue.end_ms),
                    content: Set(cue.text.clone()),
                    updated_at: Set(now),
                })
                .collect();

            // Batched, because one statement cannot hold them all. A cue row
            // binds 8 parameters and the PostgreSQL wire protocol caps a
            // statement at 65,535 of them, so anything past 8,191 cues in one
            // video fails before it reaches the server.
            //
            // That is not a hypothetical ceiling: YouTube's own automatic
            // captions are sometimes word-level, and a two-hour podcast then
            // arrives as 9,000-12,000 cues. Eleven of forty videos in the first
            // real run failed this way, every one of them a long podcast, and
            // the error is sqlx's "too many arguments for query: 73384" rather
            // than anything about captions - which is why it looks like a
            // network failure and is not.
            //
            // The batch is well under the limit rather than flush against it:
            // 1,000 rows is 8,000 parameters, and a smaller statement plans
            // faster as well as binding faster.
            for batch in rows.chunks(TRANSCRIPT_CUE_BATCH) {
                transcript::Entity::insert_many(batch.to_vec())
                    .exec(&txn)
                    .await?;
            }
        }

        transcript_document::Entity::insert(transcript_document::ActiveModel {
            video_id: Set(video_id.to_string()),
            lang: Set(lang.to_string()),
            source: Set(source.to_string()),
            body: Set(document.to_string()),
            updated_at: Set(now),
        })
        .exec(&txn)
        .await?;

        txn.commit().await?;
        Ok(())
    }

    /// Records how a transcript attempt ended.
    ///
    /// Free text with no CHECK, deliberately. The vocabulary is still being
    /// settled, and a constraint guessed now is as awkward to remove as the
    /// primary key on the transcript tables would have been.
    pub async fn set_transcript_status(&self, video_id: &str, status: &str) -> anyhow::Result<()> {
        video::Entity::update_many()
            .col_expr(
                video::Column::TranscriptStatus,
                sea_orm::sea_query::Expr::value(status),
            )
            .filter(video::Column::Id.eq(video_id))
            .exec(&self.db_conn)
            .await?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Chapters
    // -----------------------------------------------------------------------

    /// Videos worth a chapter fetch, newest first.
    ///
    /// Deliberately not filtered the way `transcript_targets` is. There is no
    /// cheap "this video has no chapters" signal to skip on - the Data API does
    /// not carry one and yt-dlp only says so in the payload the fetch would
    /// spend a call to get - so every matching video is a target. What saves a
    /// call is `skip_existing`, which trusts `chapters_status` from a previous
    /// run (or from the yt-dlp harvest, which fills chapters for free).
    pub async fn chapter_targets(
        &self,
        scope: &VideoScope,
        limit: u64,
        skip_existing: bool,
    ) -> anyhow::Result<Vec<ChapterTarget>> {
        let skip = if skip_existing {
            "AND v.chapters_status NOT IN ('fetched', 'no_chapters')"
        } else {
            ""
        };
        let (clause, filter_values) = scope.where_clause();

        let mut values = filter_values;
        values.push((limit as i64).into());
        // The limit's own placeholder, not a hardcoded `$1`: the scope occupies
        // `$1..$n` and a fixed index would collide with its first value.
        let limit_pos = values.len();

        let sql = format!(
            "SELECT v.id \
             FROM public.videos v \
             JOIN public.channels c ON c.id = v.channel_id \
             WHERE TRUE \
               {clause} \
               {skip} \
             ORDER BY v.published_at DESC \
             LIMIT ${limit_pos}",
        );

        let rows = self
            .db_conn
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                &sql,
                values,
            ))
            .await
            .map_err(|e| anyhow::anyhow!("could not list chapter targets: {e}"))?;

        let mut targets = Vec::with_capacity(rows.len());
        for row in rows {
            targets.push(ChapterTarget {
                id: row.try_get("", "id")?,
            });
        }
        Ok(targets)
    }

    /// Replaces one video's chapters and records the outcome.
    ///
    /// Delete-then-insert rather than an upsert, for the same reason transcripts
    /// work that way: a re-fetch is a replacement. YouTube can re-cut a video's
    /// chapters, and rows from the old list that no longer exist would otherwise
    /// linger under an index the new list reuses.
    ///
    /// The status is written in the same transaction as the rows, so a video is
    /// never left claiming `fetched` with no chapters stored.
    pub async fn save_chapters(
        &self,
        video_id: &str,
        chapters: &[Chapter],
    ) -> anyhow::Result<usize> {
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        let txn = self.db_conn.begin().await?;

        chapter::Entity::delete_many()
            .filter(chapter::Column::VideoId.eq(video_id))
            .exec(&txn)
            .await?;

        if !chapters.is_empty() {
            let rows: Vec<chapter::ActiveModel> = chapters
                .iter()
                .map(|chapter| chapter::ActiveModel {
                    video_id: Set(video_id.to_string()),
                    chapter_index: Set(chapter.index),
                    start_ms: Set(chapter.start_ms),
                    end_ms: Set(chapter.end_ms),
                    title: Set(chapter.title.clone()),
                    updated_at: Set(now),
                })
                .collect();

            // A chapter list is small (tens, not thousands), but the batch is
            // kept for consistency with the transcript writer and to bound a
            // pathological payload.
            for batch in rows.chunks(TRANSCRIPT_CUE_BATCH) {
                chapter::Entity::insert_many(batch.to_vec())
                    .exec(&txn)
                    .await?;
            }
        }

        let status = if chapters.is_empty() {
            "no_chapters"
        } else {
            "fetched"
        };
        video::Entity::update_many()
            .col_expr(
                video::Column::ChaptersStatus,
                sea_orm::sea_query::Expr::value(status),
            )
            .filter(video::Column::Id.eq(video_id))
            .exec(&txn)
            .await?;

        txn.commit().await?;
        Ok(chapters.len())
    }

    /// Records how a chapter attempt ended, without touching the rows.
    ///
    /// Used for a failure, where there is nothing to store but the fact that
    /// the video was tried. Free text with no CHECK, as `transcript_status` is.
    pub async fn set_chapters_status(&self, video_id: &str, status: &str) -> anyhow::Result<()> {
        video::Entity::update_many()
            .col_expr(
                video::Column::ChaptersStatus,
                sea_orm::sea_query::Expr::value(status),
            )
            .filter(video::Column::Id.eq(video_id))
            .exec(&self.db_conn)
            .await?;
        Ok(())
    }
}

/// A video queued for a transcript attempt, with whatever is already known
/// about its caption tracks.
pub struct TranscriptTarget {
    pub id: String,
    /// `None` means the track list has never been fetched, which is different
    /// from "this video has no captions".
    pub availability: Option<SubtitleAvailability>,
}

/// A video queued for a chapter fetch. The id is all the pass needs: unlike a
/// transcript there is no stored track list to resolve against first.
pub struct ChapterTarget {
    pub id: String,
}
