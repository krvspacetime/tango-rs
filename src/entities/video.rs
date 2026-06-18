use crate::models::youtube::VideoRecord;
use sea_orm::ActiveValue::Set;
use sea_orm::entity::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, DeriveEntityModel, Serialize, Deserialize)]
#[sea_orm(table_name = "videos")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: String,
    pub title: String,
    pub webpage_url: Option<String>,
    pub duration: Option<f64>,
    pub duration_string: Option<String>,
    pub channel_id: Option<String>,
    pub channel_name: Option<String>,
    pub uploader_id: Option<String>,
    pub view_count: Option<i64>,
    pub like_count: Option<i64>,
    pub comment_count: Option<i64>,
    pub upload_date: Option<String>,
    pub timestamp: Option<i64>,
    #[sea_orm(column_type = "Text", nullable)]
    pub description: Option<String>,
    pub age_limit: Option<i32>,
    pub is_live: Option<bool>,
    pub was_live: Option<bool>,

    // Playlist/Listing Metadata
    pub playlist_id: Option<String>,
    pub playlist_title: Option<String>,
    pub playlist_index: Option<i64>,

    // JSONB Columns
    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub subtitle_availability: Option<serde_json::Value>,

    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub thumbnails: Option<serde_json::Value>,

    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub tags: Option<serde_json::Value>,

    #[sea_orm(column_type = "JsonBinary", nullable)]
    pub categories: Option<serde_json::Value>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}

impl From<VideoRecord> for ActiveModel {
    fn from(record: VideoRecord) -> Self {
        let detail = record.detail;

        // Serialize complex fields into raw serde_json Values
        let subtitle_availability = serde_json::to_value(&record.subtitle_availability).ok();
        let thumbnails = serde_json::to_value(&detail.thumbnails).ok();
        let tags = serde_json::to_value(&detail.tags).ok();
        let categories = serde_json::to_value(&detail.categories).ok();

        ActiveModel {
            id: Set(detail.id),
            title: Set(detail.title),
            webpage_url: Set(detail.webpage_url),
            duration: Set(detail.duration),
            duration_string: Set(detail.duration_string),
            channel_id: Set(detail.channel_id),
            channel_name: Set(detail.channel),
            uploader_id: Set(detail.uploader_id),
            view_count: Set(detail.view_count.map(|v| v as i64)),
            like_count: Set(detail.like_count.map(|v| v as i64)),
            comment_count: Set(detail.comment_count.map(|v| v as i64)),
            upload_date: Set(detail.upload_date),
            timestamp: Set(detail.timestamp),
            description: Set(detail.description),
            age_limit: Set(detail.age_limit.map(|v| v as i32)),
            is_live: Set(detail.is_live),
            was_live: Set(detail.was_live),
            playlist_id: Set(record.playlist_id),
            playlist_title: Set(record.playlist_title),
            playlist_index: Set(record.playlist_index.map(|v| v as i64)),
            subtitle_availability: Set(subtitle_availability),
            thumbnails: Set(thumbnails),
            tags: Set(tags),
            categories: Set(categories),
        }
    }
}
