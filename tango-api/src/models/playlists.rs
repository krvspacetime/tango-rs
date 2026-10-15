use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::pagination::PaginationParams;
use crate::services::playlists::{
    DEFAULT_PLAYLISTS_DESC, DEFAULT_PLAYLISTS_PAGE_SIZE, DEFAULT_PLAYLISTS_SORT_BY,
};

#[derive(Debug, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub published_at: DateTime<Utc>,
    pub thumbnail_url: String,
    pub thumbnails: Option<Value>,
    /// YouTube's own count, and only present when the API supplied it. A
    /// playlist discovered by yt-dlp has null here, and the real number is the
    /// length of its membership rather than anything stored.
    pub item_count: Option<i64>,
    /// `public`, or null for playlists synthesised by the yt-dlp path.
    pub privacy_status: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// A ready-to-open playlist link.
    pub url: String,
}

impl Playlist {
    pub const COLUMNS: &'static str = "p.id, p.channel_id, p.title, p.description, \
         p.published_at, p.thumbnail_url, p.thumbnails, p.item_count, \
         p.privacy_status, p.created_at, p.updated_at";

    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        Ok(Self {
            id: row.try_get("", "id")?,
            channel_id: row.try_get("", "channel_id")?,
            title: row.try_get("", "title")?,
            description: row.try_get("", "description")?,
            published_at: row.try_get("", "published_at")?,
            thumbnail_url: row.try_get("", "thumbnail_url")?,
            thumbnails: row.try_get("", "thumbnails")?,
            item_count: row.try_get("", "item_count")?,
            privacy_status: row.try_get("", "privacy_status")?,
            created_at: row.try_get("", "created_at")?,
            updated_at: row.try_get("", "updated_at")?,
            url: format!(
                "https://www.youtube.com/playlist?list={}",
                row.try_get::<String>("", "id")?
            ),
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetPlaylistsParams {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub sort_by: Option<PlaylistsSortBy>,
    pub desc: Option<bool>,
    pub channel_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListPlaylistsParams {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub sort_by: PlaylistsSortBy,
    pub desc: bool,
    pub channel_id: Option<String>,
}

impl From<GetPlaylistsParams> for ListPlaylistsParams {
    fn from(p: GetPlaylistsParams) -> Self {
        Self {
            pagination: PaginationParams {
                page: p.page.unwrap_or(1),
                page_size: p.page_size.unwrap_or(DEFAULT_PLAYLISTS_PAGE_SIZE),
            },
            sort_by: p.sort_by.unwrap_or(DEFAULT_PLAYLISTS_SORT_BY),
            desc: p.desc.unwrap_or(DEFAULT_PLAYLISTS_DESC),
            channel_id: p.channel_id,
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistsSortBy {
    Title,
    PublishedAt,
    ItemCount,
    CreatedAt,
    UpdatedAt,
}

impl PlaylistsSortBy {
    pub fn as_column(&self) -> &'static str {
        match self {
            PlaylistsSortBy::Title => "title",
            PlaylistsSortBy::PublishedAt => "published_at",
            PlaylistsSortBy::ItemCount => "item_count",
            PlaylistsSortBy::CreatedAt => "created_at",
            PlaylistsSortBy::UpdatedAt => "updated_at",
        }
    }
}

/// A video as it appears in a playlist, with its position.
#[derive(Debug, Serialize, Deserialize)]
pub struct PlaylistVideo {
    /// Position within the playlist. Null where membership came from an uploads
    /// linkage rather than a real playlist order.
    pub position: Option<i32>,
    /// The API's own playlist-item id. Only the v3 backend supplies one, and
    /// unlike `playlist_id` it survives the entry being moved.
    pub playlist_item_id: Option<String>,
    pub video: crate::models::videos::Video,
}

impl PlaylistVideo {
    /// `playlist_videos` carries no timestamps of its own, so this is the join
    /// that has to be spelled out: every column, from both tables.
    pub const COLUMNS: &'static str = "pv.position, pv.playlist_item_id, \
         v.id, v.channel_id, v.title, v.description, v.published_at, \
         v.thumbnail_url, v.thumbnails, v.tags, v.category_id, v.duration_seconds, \
         v.view_count, v.like_count, v.comment_count, v.default_language, \
         v.live_broadcast_content, v.source_tab, v.transcript_status, \
         v.captions_available, v.stats_refreshed_at, v.created_at, v.updated_at";

    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        Ok(Self {
            position: row.try_get("", "position")?,
            playlist_item_id: row.try_get("", "playlist_item_id")?,
            video: crate::models::videos::Video::from_row(row)?,
        })
    }
}
