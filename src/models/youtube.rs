use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize, Serialize)]
pub struct Thumbnail {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct SubtitleVariant {
    pub ext: Option<String>,
    pub url: Option<String>,
    pub name: Option<String>,
    pub tlang: Option<String>,
}

impl SubtitleVariant {
    pub fn is_native(&self) -> bool {
        // tlang in the URL means it's a translation, not a native track
        match &self.url {
            Some(url) => !url.contains("tlang="),
            None => true,
        }
    }
}

#[derive(Debug, Deserialize)]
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

    #[serde(flatten)]
    pub extra: HashMap<String, Value>,
}

#[derive(Debug, Deserialize, Serialize)]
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

    // swallow bulk fields we never need
    #[serde(default, deserialize_with = "ignore_any")]
    pub formats: (),
    #[serde(default, deserialize_with = "ignore_any")]
    pub requested_formats: (),
    #[serde(default, deserialize_with = "ignore_any")]
    pub requested_downloads: (),
    #[serde(default, deserialize_with = "ignore_any")]
    pub fragments: (),
    #[serde(default, deserialize_with = "ignore_any")]
    pub heatmap: (),
}

#[derive(Debug, Serialize)]
pub struct SubtitleAvailability {
    pub manual_langs: Vec<String>,
    pub auto_langs: Vec<String>, // native only, no translations
}

#[derive(Debug, Serialize)]
pub struct VideoRecord {
    pub playlist_id: Option<String>,
    pub playlist_title: Option<String>,
    pub playlist_index: Option<u64>,

    pub detail: VideoDetail,
    pub subtitle_availability: SubtitleAvailability,
}

fn ignore_any<'de, D: serde::Deserializer<'de>>(d: D) -> Result<(), D::Error> {
    serde::de::IgnoredAny::deserialize(d).map(|_| ())
}
