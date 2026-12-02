use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct Thumbnail {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct SubtitleVariant {
    pub ext: Option<String>,
    pub url: Option<String>,
    pub name: Option<String>,
    pub tlang: Option<String>,
}

impl SubtitleVariant {
    pub fn is_native(&self) -> bool {
        match &self.url {
            Some(url) => !url.contains("tlang="),
            None => true,
        }
    }
}

/// One entry from a `--flat-playlist` channel listing.
///
/// Mirrors the yt-dlp payload rather than the fields the app happens to use
/// today: a flat entry already carries title, duration, and thumbnails, so
/// parsing them now avoids a second round trip if that changes. Only the URL
/// and playlist coordinates are read during a harvest.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Clone)]
pub struct ChannelEntry {
    pub id: String,
    pub title: String,
    pub url: Option<String>,
    pub duration: Option<f64>,
    pub duration_string: Option<String>,
    pub webpage_url: Option<String>,
    pub thumbnails: Option<Vec<Thumbnail>>,

    #[serde(rename = "playlist_channel_id")]
    pub channel_id: Option<String>,
    #[serde(rename = "playlist_channel")]
    pub channel: Option<String>,
    #[serde(rename = "playlist_uploader_id")]
    pub uploader_id: Option<String>,

    pub playlist_id: Option<String>,
    pub playlist_title: Option<String>,
    pub playlist_index: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct VideoDetail {
    pub id: String,
    pub title: String,
    pub webpage_url: Option<String>,
    pub duration: Option<f64>,
    pub duration_string: Option<String>,
    pub channel_id: Option<String>,
    pub channel: Option<String>,
    pub uploader_id: Option<String>,
    pub view_count: Option<u64>,
    pub like_count: Option<u64>,
    pub comment_count: Option<u64>,
    pub upload_date: Option<String>,
    pub timestamp: Option<i64>,
    pub description: Option<String>,
    pub tags: Option<Vec<String>>,
    pub categories: Option<Vec<String>>,
    pub thumbnails: Option<Vec<Thumbnail>>,
    pub age_limit: Option<u8>,
    pub is_live: Option<bool>,
    pub was_live: Option<bool>,

    #[serde(skip_serializing)]
    pub subtitles: Option<HashMap<String, Vec<SubtitleVariant>>>,
    #[serde(skip_serializing)]
    pub automatic_captions: Option<HashMap<String, Vec<SubtitleVariant>>>,

    /// Chapters, when the extractor reports them.
    ///
    /// Absent means "this video has none" for the yt-dlp backend, which is why
    /// the harvest can write `no_chapters` from a `None` without asking twice.
    /// The v3 backend never populates this.
    #[serde(default, skip_serializing)]
    pub chapters: Option<Vec<ChapterEntry>>,
}

/// One chapter from a yt-dlp payload.
///
/// yt-dlp reports `start_time` and `end_time` as floating-point seconds, with
/// no id and sometimes no title. Both bounds are optional here because a
/// missing value has to be handled explicitly rather than deserialising the
/// whole payload to an error.
#[derive(Debug, Deserialize, Serialize, Clone, PartialEq)]
pub struct ChapterEntry {
    pub start_time: Option<f64>,
    pub end_time: Option<f64>,
    pub title: Option<String>,
}

/// A chapter normalized for storage: integer milliseconds, sorted, reindexed.
///
/// The conversion from yt-dlp's floats happens once, in
/// [`crate::chapters::normalize_chapters`], so the database rows and the JSON
/// output cannot disagree about rounding or ordering.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct Chapter {
    pub index: i32,
    pub start_ms: i32,
    pub end_ms: i32,
    pub title: String,
}

/// One downloadable caption track.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
pub struct SubtitleTrack {
    pub lang: String,
    /// `manual` or `auto`. Matches the value stored in the transcript primary
    /// key, so a resolved hit can be fetched without re-deriving it.
    pub source: String,
    /// A signed `timedtext` URL from the yt-dlp payload.
    ///
    /// Time-limited: YouTube issues these with an `expire` parameter, roughly
    /// six hours out. A stale URL fails rather than returning the wrong
    /// content, so the fetch treats that as "rediscover" instead of as an
    /// error. Machine translations are never included.
    pub url: String,
}

/// Caption tracks available for a video, split by how they were made.
///
/// `Serialize` and `Deserialize` because this is written to
/// `videos.subtitle_availability` and has to be read back: a transcript source
/// policy resolves against exactly these two sets, so deriving only one
/// direction would make the column write-only. The field names are the JSON
/// keys in the `--output` snapshot and in the database, so they are part of an
/// existing contract - not something to rename for tidiness.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct SubtitleAvailability {
    pub manual_langs: Vec<String>,
    pub auto_langs: Vec<String>,
    /// The download URLs, when the availability came from a yt-dlp payload.
    ///
    /// `Vec`, not `Option<Vec<_>>`, so a row written before this field existed
    /// deserialises to an empty list rather than failing. Empty means "no
    /// usable URL", which the caller answers by rediscovering.
    #[serde(default)]
    pub tracks: Vec<SubtitleTrack>,
}

#[derive(Debug, Serialize, Clone)]
pub struct VideoRecord {
    pub playlist_id: Option<String>,
    pub playlist_title: Option<String>,
    pub playlist_index: Option<u64>,
    /// Channel tab this video was harvested from: `videos`, `shorts`, or `live`.
    /// `None` when harvested from a playlist or a direct URL, where no single
    /// tab applies. Without this a Short and a normal upload are
    /// indistinguishable once stored, because the flat listing reports the
    /// same fields for both.
    pub source_tab: Option<String>,
    pub detail: VideoDetail,
    pub subtitle_availability: SubtitleAvailability,
}

/// Channel-level metadata from a `/about` tab harvest.
///
/// yt-dlp exposes most of what the `channels` table has room for, but not
/// everything: `video_count`, lifetime `view_count`, and
/// `hidden_subscriber_count` come back null and are left for the Data API v3
/// backend to fill in.
#[derive(Debug, Deserialize, Clone)]
#[allow(dead_code)]
pub struct ChannelAbout {
    /// The handle, e.g. `@veritasium`. The about payload carries it as the
    /// entry `id`, not under a `handle` key.
    #[serde(rename = "id", default)]
    pub handle: Option<String>,
    pub channel_id: String,
    pub channel: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub channel_follower_count: Option<u64>,
    pub thumbnails: Option<Vec<Thumbnail>>,
    pub channel_url: Option<String>,
}

// --- Playlist parsing models mapped to yt-dlp metadata --

#[derive(Debug, Deserialize, Clone)]
pub struct PlaylistDetail {
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub channel_id: Option<String>,
    pub channel: Option<String>,
    pub thumbnails: Option<Vec<Thumbnail>>,
    pub entries: Option<Vec<PlaylistVideoEntry>>,
}

/// One entry from a `--flat-playlist` playlist listing.
///
/// `position` is `playlist_index`, which the extractor does not emit in flat
/// mode, so ordering is taken from the listing order itself.
#[allow(dead_code)]
#[derive(Debug, Deserialize, Clone)]
pub struct PlaylistVideoEntry {
    pub id: String,
    pub title: String,
    pub url: Option<String>,
    #[serde(rename = "playlist_index")]
    pub position: Option<i32>,
}
