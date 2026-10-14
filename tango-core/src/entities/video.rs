use crate::models::youtube::VideoRecord;
use sea_orm::ActiveValue::Set;
use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "videos")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub channel_id: String,
    pub title: String,
    #[sea_orm(column_type = "Text")]
    pub description: String,
    pub published_at: DateTimeWithTimeZone,
    pub thumbnail_url: String,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub thumbnails: Option<serde_json::Value>,
    /// Whole seconds. Both backends report duration differently on the wire; see
    /// `crate::duration`.
    pub duration_seconds: Option<i32>,
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub tags: Option<serde_json::Value>,
    pub category_id: Option<String>,
    pub view_count: Option<i64>,
    pub like_count: Option<i64>,
    pub comment_count: Option<i64>,
    pub default_language: Option<String>,
    pub live_broadcast_content: Option<String>,
    /// Which channel tab this video was harvested from. See ChannelAbout for
    /// why the remaining channel statistics are nullable.
    pub source_tab: Option<String>,
    pub stats_refreshed_at: Option<DateTimeWithTimeZone>,
    /// Caption tracks the yt-dlp backend reported, as `{"manual": [...],
    /// "auto": [...]}`.
    ///
    /// `None` means *unknown*, not *none*. The v3 backend cannot see caption
    /// tracks - it would need a separate quota-costing `captions.list` call per
    /// video - so a v3-only harvest leaves this NULL. A source policy reading
    /// NULL as "this video has no captions" would skip videos that have them,
    /// which is why this is nullable and never defaulted to an empty object.
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub subtitle_availability: Option<serde_json::Value>,
    /// Whether the video has captions at all, as a yes/no both backends can
    /// answer.
    ///
    /// `Some(false)` is the only value that lets a transcript fetch be skipped.
    /// `None` is unknown - the v3 backend has not asked - and a planner reading
    /// it as "no captions" would skip videos that have them.
    pub captions_available: Option<bool>,
    pub created_at: DateTimeWithTimeZone,
    pub updated_at: DateTimeWithTimeZone,
    pub transcript_status: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::channel::Entity",
        from = "Column::ChannelId",
        to = "super::channel::Column::Id"
    )]
    Channel,
}

impl Related<super::channel::Entity> for Entity {
    fn to() -> RelationDef {
        Relation::Channel.def() // Changed from .into_ref() to .def()
    }
}

impl ActiveModelBehavior for ActiveModel {}

// ---------------------------------------------------------------------------
// Conversion Logic
// ---------------------------------------------------------------------------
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
        }
    }
}
