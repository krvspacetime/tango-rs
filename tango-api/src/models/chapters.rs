use serde::{Deserialize, Serialize};

/// One stored chapter, as the API returns it.
///
/// The row is milliseconds; `start_seconds` is derived for a caller that wants
/// to seek without dividing, and `url` is the ready-to-open link. Neither is
/// stored, so they cannot drift from `start_ms`.
#[derive(Debug, Serialize, Deserialize)]
pub struct Chapter {
    pub index: i32,
    pub start_ms: i32,
    pub end_ms: i32,
    pub start_seconds: i32,
    pub title: String,
    pub url: String,
}

/// Every chapter of one video, in playback order.
#[derive(Debug, Serialize, Deserialize)]
pub struct ChapterList {
    pub video_id: String,
    pub video_title: String,
    /// `pending`, `fetched`, `no_chapters`, or `failed`. Free text with no
    /// CHECK, exactly as `transcript_status` is, so treat an unrecognised value
    /// as unknown rather than assuming it is one of these.
    pub status: String,
    pub count: i64,
    pub chapters: Vec<Chapter>,
}
