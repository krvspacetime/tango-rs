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

/// One page of a video's chapters, in playback order.
///
/// `total` and `pages` describe the whole list; `count` is the number of
/// chapters on this page (`chapters.len()`), which is what a caller needs to
/// tell a partial page from a complete one.
#[derive(Debug, Serialize, Deserialize)]
pub struct ChapterList {
    pub video_id: String,
    pub video_title: String,
    /// `pending`, `fetched`, `no_chapters`, or `failed`. Free text with no
    /// CHECK, exactly as `transcript_status` is, so treat an unrecognised value
    /// as unknown rather than assuming it is one of these.
    pub status: String,
    /// Chapters stored for the video, before paging.
    pub total: i64,
    /// One-based page number.
    pub page: u32,
    pub page_size: u32,
    /// Number of pages at this `page_size`; `0` when there are no chapters.
    pub pages: u32,
    /// Chapters on this page.
    pub count: i64,
    pub chapters: Vec<Chapter>,
}
