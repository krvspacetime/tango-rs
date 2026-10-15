use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::pagination::PaginationParams;
use crate::services::channels::{
    DEFAULT_CHANNELS_DESC, DEFAULT_CHANNELS_PAGE_SIZE, DEFAULT_CHANNELS_SORT_BY,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetChannelsParams {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub sort_by: Option<ChannelSortBy>,
    pub desc: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListChannelsParams {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub sort_by: ChannelSortBy,
    pub desc: bool,
}

impl From<GetChannelsParams> for ListChannelsParams {
    fn from(p: GetChannelsParams) -> Self {
        Self {
            pagination: PaginationParams {
                page: p.page.unwrap_or(1),
                page_size: p.page_size.unwrap_or(DEFAULT_CHANNELS_PAGE_SIZE),
            },
            sort_by: p.sort_by.unwrap_or(DEFAULT_CHANNELS_SORT_BY),
            desc: p.desc.unwrap_or(DEFAULT_CHANNELS_DESC),
        }
    }
}

/// A channel, as harvested.
///
/// The richest row in the schema, and the one a v3 harvest fills completely -
/// handle, subscriber and lifetime view counts, and whether the last full sync
/// reached the end. `last_full_sync_at` is the field worth surfacing: a channel
/// with a null value is *partly* harvested, not finished, and a caller paging
/// its videos should know which they have.
#[derive(Debug, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub handle: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub thumbnail_url: String,
    pub thumbnails: Option<Value>,
    pub subscriber_count: Option<i64>,
    /// Filled by the v3 backend only. The yt-dlp path leaves it null rather
    /// than zeroing it, so a null here means "not known", not "zero".
    pub video_count: Option<i64>,
    /// Lifetime views across the channel, v3 only.
    pub view_count: Option<i64>,
    /// Nullable because it is a tri-state, not a boolean: YouTube omits the
    /// field when it has not computed the value. Null is unknown.
    pub hidden_subscriber_count: Option<bool>,
    pub uploads_playlist_id: Option<String>,
    pub stats_refreshed_at: Option<DateTime<Utc>>,
    /// When the channel was harvested all the way to the end. Null means the
    /// last run stopped early, so the video list may be partial.
    pub last_full_sync_at: Option<DateTime<Utc>>,
    pub latest_published_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// A ready-to-open link, using the handle where there is one.
    pub url: String,
    /// Whether the last harvest reached the end of the channel. False here
    /// means the video list may be partial.
    pub fully_harvested: bool,
}

impl Channel {
    /// Must be used in every SELECT that feeds `from_row`.
    ///
    /// `harvest_page_token` is deliberately absent: it is resume state for the
    /// harvester, not channel data, and publishing it would tell anyone where
    /// an interrupted run stopped.
    pub const COLUMNS: &'static str = "c.id, c.handle, c.title, c.description, \
         c.thumbnail_url, c.thumbnails, c.subscriber_count, c.video_count, \
         c.view_count, c.hidden_subscriber_count, c.uploads_playlist_id, \
         c.stats_refreshed_at, c.last_full_sync_at, c.latest_published_at, \
         c.created_at, c.updated_at";

    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        let id: String = row.try_get("", "id")?;
        let handle: Option<String> = row.try_get("", "handle")?;
        let last_full_sync_at: Option<DateTime<Utc>> = row.try_get("", "last_full_sync_at")?;

        Ok(Self {
            url: match &handle {
                Some(handle) => format!("https://www.youtube.com/{handle}"),
                None => format!("https://www.youtube.com/channel/{id}"),
            },
            fully_harvested: last_full_sync_at.is_some(),
            id,
            handle,
            title: row.try_get("", "title")?,
            description: row.try_get("", "description")?,
            thumbnail_url: row.try_get("", "thumbnail_url")?,
            thumbnails: row.try_get("", "thumbnails")?,
            subscriber_count: row.try_get("", "subscriber_count")?,
            video_count: row.try_get("", "video_count")?,
            view_count: row.try_get("", "view_count")?,
            hidden_subscriber_count: row.try_get("", "hidden_subscriber_count")?,
            uploads_playlist_id: row.try_get("", "uploads_playlist_id")?,
            stats_refreshed_at: row.try_get("", "stats_refreshed_at")?,
            last_full_sync_at,
            latest_published_at: row.try_get("", "latest_published_at")?,
            created_at: row.try_get("", "created_at")?,
            updated_at: row.try_get("", "updated_at")?,
        })
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChannelSortBy {
    Title,
    SubscriberCount,
    VideoCount,
    ViewCount,
    CreatedAt,
    UpdatedAt,
    LastFullSyncAt,
}

impl ChannelSortBy {
    pub fn as_column(&self) -> &'static str {
        match self {
            ChannelSortBy::Title => "title",
            ChannelSortBy::SubscriberCount => "subscriber_count",
            ChannelSortBy::VideoCount => "video_count",
            ChannelSortBy::ViewCount => "view_count",
            ChannelSortBy::CreatedAt => "created_at",
            ChannelSortBy::UpdatedAt => "updated_at",
            ChannelSortBy::LastFullSyncAt => "last_full_sync_at",
        }
    }
}
