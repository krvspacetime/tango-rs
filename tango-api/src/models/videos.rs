use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::models::pagination::PaginationParams;
use crate::services::videos::{
    DEFAULT_VIDEOS_DESC, DEFAULT_VIDEOS_PAGE_SIZE, DEFAULT_VIDEOS_SORT_BY,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GetVideosParams {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub sort_by: Option<VideoSortBy>,
    pub desc: Option<bool>,
    pub channel_id: Option<String>,
    /// Only videos that already have a stored transcript. Kept separate from
    /// `transcript_status` because that is a tri-state, not a boolean.
    pub has_transcript: Option<bool>,
    /// Only videos with a stored chapter list. "Checked and none" is not the
    /// same as "has chapters"; this matches rows, so it is false for both.
    pub has_chapters: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListVideosParams {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub sort_by: VideoSortBy,
    pub desc: bool,
    pub channel_id: Option<String>,
    pub has_transcript: Option<bool>,
    pub has_chapters: Option<bool>,
}

impl From<GetVideosParams> for ListVideosParams {
    fn from(p: GetVideosParams) -> Self {
        Self {
            pagination: PaginationParams {
                page: p.page.unwrap_or(1),
                page_size: p.page_size.unwrap_or(DEFAULT_VIDEOS_PAGE_SIZE),
            },
            sort_by: p.sort_by.unwrap_or(DEFAULT_VIDEOS_SORT_BY),
            desc: p.desc.unwrap_or(DEFAULT_VIDEOS_DESC),
            channel_id: p.channel_id,
            has_transcript: p.has_transcript,
            has_chapters: p.has_chapters,
        }
    }
}

/// A video, as the API returns it.
///
/// Deliberately not the table row. Two columns are withheld:
///
///   - `fts` is a tsvector, which serialises to a meaningless string and is an
///     implementation detail of search.
///   - `subtitle_availability` holds **signed `timedtext` URLs**. Publishing
///     those hands a working credential to anyone who can read the API, so the
///     only fact worth exposing is `captions_available`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Video {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub published_at: DateTime<Utc>,
    pub thumbnail_url: String,
    pub thumbnails: Option<Value>,
    pub tags: Option<Value>,
    pub category_id: Option<String>,
    /// Whole seconds, and named as the column is. The column is not called
    /// `duration`, and it is an integer, not a string.
    pub duration_seconds: Option<i32>,
    pub view_count: Option<i64>,
    pub like_count: Option<i64>,
    pub comment_count: Option<i64>,
    pub default_language: Option<String>,
    pub live_broadcast_content: Option<String>,
    /// Which channel tab this came from: `videos`, `shorts`, `live`,
    /// `playlists`, or null where no single tab applies.
    pub source_tab: Option<String>,
    /// `pending`, `fetched`, `no_transcript` or `failed`. Free text with no
    /// CHECK constraint, so treat an unrecognised value as unknown rather than
    /// assuming it is one of these.
    pub transcript_status: String,
    /// Whether the video's chapters have been checked: `pending`, `fetched`,
    /// `no_chapters`, or `failed`. Free text with no CHECK.
    pub chapters_status: String,
    /// Whether the video has captions. `None` is unknown, *not* "no": the v3
    /// backend cannot see caption tracks, so a v3-only harvest leaves it NULL.
    pub captions_available: Option<bool>,
    pub stats_refreshed_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// A ready-to-open link. Present so a consumer never has to build a
    /// YouTube URL, and never has to get the format wrong.
    pub url: String,
}

/// Reads a video out of a row selected with [`Video::columns`].
///
/// Done by hand rather than with a derive so the SELECT list and the struct
/// cannot drift: adding a column to one without the other is a runtime error,
/// not a compile error, which is the failure mode this project keeps meeting.
impl Video {
    /// Must be used in every SELECT that feeds `from_row`.
    pub const COLUMNS: &'static str = "v.id, v.channel_id, v.title, v.description, \
         v.published_at, v.thumbnail_url, v.thumbnails, v.tags, v.category_id, \
         v.duration_seconds, v.view_count, v.like_count, v.comment_count, \
         v.default_language, v.live_broadcast_content, v.source_tab, \
         v.transcript_status, v.captions_available, v.stats_refreshed_at, \
         v.created_at, v.updated_at, v.chapters_status";

    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        Ok(Self {
            id: row.try_get("", "id")?,
            channel_id: row.try_get("", "channel_id")?,
            title: row.try_get("", "title")?,
            description: row.try_get("", "description")?,
            published_at: row.try_get("", "published_at")?,
            thumbnail_url: row.try_get("", "thumbnail_url")?,
            thumbnails: row.try_get("", "thumbnails")?,
            tags: row.try_get("", "tags")?,
            category_id: row.try_get("", "category_id")?,
            duration_seconds: row.try_get("", "duration_seconds")?,
            view_count: row.try_get("", "view_count")?,
            like_count: row.try_get("", "like_count")?,
            comment_count: row.try_get("", "comment_count")?,
            default_language: row.try_get("", "default_language")?,
            live_broadcast_content: row.try_get("", "live_broadcast_content")?,
            source_tab: row.try_get("", "source_tab")?,
            transcript_status: row.try_get("", "transcript_status")?,
            chapters_status: row.try_get("", "chapters_status")?,
            captions_available: row.try_get("", "captions_available")?,
            stats_refreshed_at: row.try_get("", "stats_refreshed_at")?,
            created_at: row.try_get("", "created_at")?,
            updated_at: row.try_get("", "updated_at")?,
            url: format!(
                "https://www.youtube.com/watch?v={}",
                row.try_get::<String>("", "id")?
            ),
        })
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VideoSortBy {
    Title,
    PublishedAt,
    ViewCount,
    LikeCount,
    CommentCount,
    /// Sorts on `duration_seconds`. The column is not called `duration`.
    Duration,
    CreatedAt,
    UpdatedAt,
}

impl VideoSortBy {
    pub fn as_column(&self) -> &'static str {
        match self {
            VideoSortBy::Title => "title",
            VideoSortBy::PublishedAt => "published_at",
            VideoSortBy::ViewCount => "view_count",
            VideoSortBy::LikeCount => "like_count",
            VideoSortBy::CommentCount => "comment_count",
            VideoSortBy::Duration => "duration_seconds",
            VideoSortBy::CreatedAt => "created_at",
            VideoSortBy::UpdatedAt => "updated_at",
        }
    }
}
