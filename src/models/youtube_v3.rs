//! Data API v3 response shapes.
//!
//! These mirror the JSON the API returns, not the database schema. Mapping
//! into SeaORM entities happens in `DbService`, so a field the API gains later
//! does not ripple through the persistence layer.
//!
//! Two things about the real API drive most of the shape here:
//!
//! - **Numeric fields arrive as JSON strings.** `viewCount: "1234"`, not
//!   `1234`. Every count is therefore `Option<String>` and goes through
//!   [`parse_count`], which also treats `""` as absent rather than an error.
//! - **Field names are inconsistent.** `snippet.customUrl`,
//!   `contentDetails.relatedPlaylists.uploads`, `statistics.subscriberCount`.
//!   Serde renames keep the Rust side idiomatic.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// The API's hard page ceiling. `playlistItems.list` and `videos.list` reject
/// `maxResults` above this.
pub const MAX_PAGE_SIZE: u32 = 50;

pub type ThumbnailMap = HashMap<String, ThumbnailEntry>;

#[derive(Debug, Deserialize, Serialize, Clone, Default, PartialEq)]
pub struct ThumbnailEntry {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

/// One page of a paged endpoint.
///
/// `next_page_token` is `None` on the final page. Nothing here truncates:
/// pagination is driven by following the token, so a caller that ignores it
/// silently loses everything past the first page.
#[derive(Debug, Clone, PartialEq)]
pub struct Page<T> {
    pub items: Vec<T>,
    pub next_page_token: Option<String>,
}

impl<T> Page<T> {
    pub fn new(items: Vec<T>, next_page_token: Option<String>) -> Self {
        Self {
            items,
            next_page_token,
        }
    }
}

/// Parses an API count, which arrives as a string and may be empty.
///
/// `""` means the field is not populated - it is not zero, and treating it as
/// zero would overwrite a real value with a fabricated one on the next upsert.
pub fn parse_count(raw: Option<&str>) -> Option<i64> {
    raw.map(str::trim)
        .filter(|v| !v.is_empty())
        .and_then(|v| v.parse::<i64>().ok())
}

/// Parses an RFC3339 timestamp, which the API emits with a `Z` suffix.
pub fn parse_timestamp(raw: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    chrono::DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.with_timezone(&chrono::FixedOffset::east_opt(0).unwrap()))
}

// ---------------------------------------------------------------------------
// channels.list
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone, Default)]
pub struct ChannelListResponse {
    /// A channel lookup returns a single resource, so this is not paged even
    /// though the envelope is shared with the list endpoints.
    #[serde(default)]
    pub items: Vec<ChannelResource>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ChannelResource {
    pub id: String,
    pub snippet: ChannelSnippet,
    #[serde(rename = "contentDetails", default)]
    pub content_details: Option<ChannelContentDetails>,
    #[serde(default)]
    pub statistics: Option<ChannelStatistics>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct ChannelSnippet {
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "customUrl", default)]
    pub custom_url: Option<String>,
    #[serde(default)]
    pub thumbnails: ThumbnailMap,
}

#[derive(Debug, Deserialize, Clone)]
pub struct ChannelContentDetails {
    #[serde(rename = "relatedPlaylists")]
    pub related_playlists: RelatedPlaylists,
}

#[derive(Debug, Deserialize, Clone)]
pub struct RelatedPlaylists {
    /// The channel's uploads playlist. This is the only reliable way to get
    /// it: it is not derivable from the channel id, and yt-dlp does not
    /// expose it.
    pub uploads: String,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct ChannelStatistics {
    #[serde(rename = "subscriberCount", default)]
    pub subscriber_count: Option<String>,
    #[serde(rename = "hiddenSubscriberCount", default)]
    pub hidden_subscriber_count: Option<bool>,
    #[serde(rename = "videoCount", default)]
    pub video_count: Option<String>,
    #[serde(rename = "viewCount", default)]
    pub view_count: Option<String>,
}

/// A resolved channel, ready to persist.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelDetails {
    pub id: String,
    pub handle: Option<String>,
    pub uploads_playlist_id: String,
    pub title: String,
    pub description: Option<String>,
    pub thumbnail_url: String,
    pub thumbnails: ThumbnailMap,
    pub subscriber_count: Option<i64>,
    pub video_count: Option<i64>,
    pub view_count: Option<i64>,
    pub hidden_subscriber_count: Option<bool>,
    /// Set only when statistics were requested. Doubles as provenance: a
    /// channel row with `stats_refreshed_at` null was never refreshed with
    /// counts.
    pub stats_refreshed_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}

// ---------------------------------------------------------------------------
// playlists.list
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistListResponse {
    #[serde(default)]
    pub items: Vec<PlaylistResource>,
    #[serde(rename = "nextPageToken", default)]
    pub next_page_token: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct PlaylistResource {
    pub id: String,
    pub snippet: PlaylistSnippet,
    #[serde(rename = "contentDetails", default)]
    pub content_details: Option<PlaylistContentDetails>,
    #[serde(default)]
    pub status: Option<PlaylistStatus>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistSnippet {
    #[serde(rename = "channelId", default)]
    pub channel_id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "publishedAt", default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub thumbnails: ThumbnailMap,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistContentDetails {
    /// The real playlist length. yt-dlp can only report however many entries
    /// it happened to page through.
    #[serde(rename = "itemCount", default)]
    pub item_count: Option<u32>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistStatus {
    #[serde(rename = "privacyStatus", default)]
    pub privacy_status: Option<String>,
}

// ---------------------------------------------------------------------------
// playlistItems.list
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistItemListResponse {
    #[serde(default)]
    pub items: Vec<PlaylistItemResource>,
    #[serde(rename = "nextPageToken", default)]
    pub next_page_token: Option<String>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct PlaylistItemResource {
    /// The playlist item id, not the video id.
    pub id: String,
    pub snippet: PlaylistItemSnippet,
    #[serde(rename = "contentDetails", default)]
    pub content_details: Option<PlaylistItemContentDetails>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistItemSnippet {
    #[serde(rename = "publishedAt", default)]
    pub published_at: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "channelId", default)]
    pub channel_id: Option<String>,
    /// The real position in the playlist. yt-dlp's flat listing omits this
    /// entirely, which is why tango-rs had to infer it from listing order.
    #[serde(default)]
    pub position: Option<u32>,
    #[serde(rename = "resourceId", default)]
    pub resource_id: Option<ResourceId>,
    #[serde(default)]
    pub thumbnails: ThumbnailMap,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct PlaylistItemContentDetails {
    #[serde(rename = "videoId", default)]
    pub video_id: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct ResourceId {
    #[serde(rename = "videoId", default)]
    pub video_id: Option<String>,
}

impl PlaylistItemResource {
    /// The video id, preferring the explicit `contentDetails.videoId` and
    /// falling back to `snippet.resourceId.videoId`.
    ///
    /// The fallback matters for deleted and private videos: the API blanks
    /// `contentDetails.videoId` but leaves the original id in `resourceId`.
    /// Returning it keeps the playlist membership row intact, and the video
    /// simply never turns up in the enrichment pass.
    pub fn video_id(&self) -> Option<&str> {
        self.content_details
            .as_ref()
            .and_then(|c| c.video_id.as_deref())
            .filter(|id| !id.is_empty())
            .or_else(|| self.resource_id_video())
            .filter(|id| !id.is_empty())
    }

    fn resource_id_video(&self) -> Option<&str> {
        self.snippet
            .resource_id
            .as_ref()
            .and_then(|r| r.video_id.as_deref())
    }
}

// ---------------------------------------------------------------------------
// videos.list
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize, Clone, Default)]
pub struct VideoListResponse {
    #[serde(default)]
    pub items: Vec<VideoResource>,
}

#[derive(Debug, Deserialize, Clone)]
pub struct VideoResource {
    pub id: String,
    pub snippet: VideoSnippet,
    #[serde(rename = "contentDetails", default)]
    pub content_details: Option<VideoContentDetails>,
    #[serde(default)]
    pub statistics: Option<VideoStatistics>,
}

/// Snippet for a `videos.list` resource.
///
/// `channel_id`, `published_at`, `title`, `description`, and `thumbnails` are
/// carried for completeness of the response shape but unused: a channel
/// harvest already has all five from `playlistItems`, and re-reading them here
/// would mean resolving the same values twice from two endpoints.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Clone, Default)]
pub struct VideoSnippet {
    #[serde(rename = "channelId", default)]
    pub channel_id: Option<String>,
    #[serde(rename = "publishedAt", default)]
    pub published_at: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "categoryId", default)]
    pub category_id: Option<String>,
    #[serde(rename = "defaultLanguage", default)]
    pub default_language: Option<String>,
    #[serde(rename = "defaultAudioLanguage", default)]
    pub default_audio_language: Option<String>,
    #[serde(rename = "liveBroadcastContent", default)]
    pub live_broadcast_content: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub thumbnails: ThumbnailMap,
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct VideoContentDetails {
    /// ISO 8601 duration, e.g. "PT4M13S". Parsed to seconds before storage;
    /// see `crate::duration`.
    #[serde(default)]
    pub duration: Option<String>,
    /// Whether the video has captions at all. Costs no extra quota, because
    /// `contentDetails` is already requested on every video fetch.
    ///
    /// Only the yes/no. The track list - which languages, manual or auto -
    /// needs a separate `captions.list` call per video at 50 quota units, which
    /// is why this cannot populate `subtitle_availability` and `NULL` there has
    /// to mean unknown rather than empty.
    #[serde(default, deserialize_with = "caption_flag")]
    pub caption: Option<bool>,
}

/// `contentDetails.caption` arrives as a JSON boolean in some responses and as
/// the *string* `"true"` / `"false"` in others - the same quirk as `viewCount`,
/// which `parse_count` exists to absorb.
///
/// Deserializing it straight into `bool` does not degrade the field, it fails
/// the entire video list: the harvest aborts and writes nothing. Observed live
/// on 2026-09-27, where the API sent `"false"` as a string for every video.
///
/// An unrecognised value yields None rather than a guess. None is "unknown",
/// and unknown is safe to attempt; a wrong `false` makes a video look
/// caption-less and get skipped.
fn caption_flag<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::Bool(b)) => Some(b),
        Some(serde_json::Value::String(s)) => match s.as_str() {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        _ => None,
    })
}

#[derive(Debug, Deserialize, Clone, Default)]
pub struct VideoStatistics {
    #[serde(rename = "viewCount", default)]
    pub view_count: Option<String>,
    #[serde(rename = "likeCount", default)]
    pub like_count: Option<String>,
    #[serde(rename = "commentCount", default)]
    pub comment_count: Option<String>,
}

// ---------------------------------------------------------------------------
// Rows to persist
// ---------------------------------------------------------------------------
// Flat, source-neutral records rather than the v3 response shapes. Keeping the
// mapping in one place means a response field the API shuffles around does not
// reach the persistence layer, and it makes explicit which columns the v3
// backend is actually responsible for filling.

/// A `videos` row assembled from the Data API.
///
/// `source_tab` is deliberately absent. The Data API has no Shorts tab: Shorts
/// sit in the uploads playlist indistinguishable from ordinary uploads, so
/// this backend cannot populate the column and leaves it NULL rather than
/// guessing from duration. Only the yt-dlp backend can fill it.
#[derive(Debug, Clone)]
pub struct VideoRow {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub published_at: chrono::DateTime<chrono::FixedOffset>,
    pub thumbnail_url: String,
    pub thumbnails: Option<serde_json::Value>,
    /// Whole seconds, parsed from the Data API's ISO 8601 duration.
    pub duration_seconds: Option<i32>,
    pub tags: Option<serde_json::Value>,
    pub category_id: Option<String>,
    pub view_count: Option<i64>,
    pub like_count: Option<i64>,
    pub comment_count: Option<i64>,
    pub default_language: Option<String>,
    pub live_broadcast_content: Option<String>,
    /// `contentDetails.caption`. `None` is unknown, not "no captions".
    pub captions_available: Option<bool>,
}

/// A `playlists` row assembled from the Data API.
#[derive(Debug, Clone)]
pub struct PlaylistRow {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub published_at: chrono::DateTime<chrono::FixedOffset>,
    pub thumbnail_url: String,
    pub thumbnails: Option<serde_json::Value>,
    pub item_count: Option<i64>,
    pub privacy_status: Option<String>,
}

/// A `playlist_videos` row. Both `position` and `playlist_item_id` come
/// straight from the API, so unlike the yt-dlp path this is authoritative
/// rather than inferred from listing order.
#[derive(Debug, Clone)]
pub struct PlaylistMemberRow {
    pub playlist_id: String,
    pub video_id: String,
    pub position: i32,
    pub playlist_item_id: Option<String>,
    pub added_at: Option<chrono::DateTime<chrono::FixedOffset>>,
}
