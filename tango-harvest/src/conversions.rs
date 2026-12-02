//! Source records into SeaORM active models.
//!
//! `tango-core` describes the tables. This module is the one place that knows
//! how a yt-dlp payload fills a `videos` row, which is why it lives in the
//! harvester rather than in the entity crate.

use crate::models::youtube::VideoRecord;
use sea_orm::ActiveValue::Set;
use tango_core::entities::video::ActiveModel;

impl From<VideoRecord> for ActiveModel {
    fn from(record: VideoRecord) -> Self {
        let detail = record.detail;

        // Convert raw UNIX epoch seconds (e.g. 1704067200) directly to DateTimeWithTimeZone
        let published_at = match detail.timestamp {
            Some(ts) => {
                let utc_dt =
                    chrono::DateTime::from_timestamp(ts, 0).unwrap_or_else(|| chrono::Utc::now());
                utc_dt.with_timezone(&chrono::FixedOffset::east_opt(0).unwrap())
            }
            None => chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap()),
        };

        // Extract the best available thumbnail URL
        let thumbnail_url = detail
            .thumbnails
            .as_ref()
            .and_then(|t| t.first())
            .map(|t| t.url.clone())
            .unwrap_or_else(|| "".to_string());

        let thumbnails_json = serde_json::to_value(&detail.thumbnails).ok();
        let tags_json = serde_json::to_value(&detail.tags).ok();
        let description = detail.description.unwrap_or_default();

        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());

        ActiveModel {
            id: Set(detail.id),
            channel_id: Set(detail
                .channel_id
                .unwrap_or_else(|| "unknown_channel".to_string())),
            title: Set(detail.title),
            description: Set(description),
            published_at: Set(published_at),
            thumbnail_url: Set(thumbnail_url),
            thumbnails: Set(thumbnails_json),
            // yt-dlp already reports whole seconds as a float; the display
            // string it also provides is regenerable and is not stored.
            duration_seconds: Set(detail.duration.map(|d| d.round() as i32)),
            tags: Set(tags_json),
            category_id: Set(detail.categories.and_then(|c| c.first().cloned())),
            view_count: Set(detail.view_count.map(|v| v as i64)),
            like_count: Set(detail.like_count.map(|v| v as i64)),
            comment_count: Set(detail.comment_count.map(|v| v as i64)),
            default_language: Set(None),
            live_broadcast_content: Set(Some(if detail.is_live.unwrap_or(false) {
                "live".to_string()
            } else {
                "none".to_string()
            })),
            source_tab: Set(record.source_tab),
            // The only backend that can see caption tracks. Serialised rather
            // than stored as two array columns because it is one value with a
            // known shape, and because the manual/auto split is the axis a
            // source policy resolves over.
            subtitle_availability: Set(serde_json::to_value(&record.subtitle_availability).ok()),
            // Derived from the same result, so the two cannot disagree: a video
            // with no tracks has empty lists and this false.
            captions_available: Set(Some(
                !record.subtitle_availability.manual_langs.is_empty()
                    || !record.subtitle_availability.auto_langs.is_empty(),
            )),
            stats_refreshed_at: Set(Some(now)),
            created_at: Set(now),
            updated_at: Set(now),
            transcript_status: Set("pending".to_string()),
            // A yt-dlp harvest stores chapters from the same payload; a v3
            // harvest cannot see them, so this stays pending until the chapters
            // pass runs. Not in the conflict-update list below, so a re-harvest
            // does not erase a completed chapter status.
            chapters_status: Set("pending".to_string()),
        }
    }
}
