use std::time::Instant;
mod cli;
mod config;
mod constants;
mod models;
mod services;

use cli::parse_args;
use models::{cli::Mode, youtube::VideoRecord};
use services::youtube::{extract_channel, extract_video};

use crate::{
    config::AppConfig,
    models::entities::video::{ActiveModel, Column, Entity},
    services::youtube::inspect_subtitles,
};

use sea_orm::EntityTrait;

fn print_usage() {
    eprintln!("Usage options:");
    eprintln!("  tango-rs video <video_url> [output.json]");
    eprintln!("  tango-rs channel <channel_url> <limit> [output.json]");
    eprintln!("  tango-rs auto <url> [limit] [output.json] (auto-detects channel vs video)");
    eprintln!("  tango-rs <url> <limit> [output.json] (legacy auto-detect fallback)");
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = AppConfig::load()?;

    let args: Vec<String> = std::env::args().collect();
    let mode = match parse_args(&args) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[error] {}", e);
            print_usage();
            std::process::exit(1);
        }
    };

    let global_start = Instant::now();
    let mut records: Vec<VideoRecord> = Vec::new();
    let output_path: String;

    match mode {
        Mode::Video {
            url,
            output_path: out,
        } => {
            output_path = out;
            eprintln!("[mode] executing single-video extraction bypass: {}", url);

            let video_start = Instant::now();
            match extract_video(config.yt_dlp(), &url) {
                Ok(detail) => {
                    let subtitle_availability = inspect_subtitles(&detail);
                    records.push(VideoRecord {
                        playlist_id: None,
                        playlist_title: None,
                        playlist_index: None,
                        detail,
                        subtitle_availability,
                    });
                    eprintln!(
                        "[timing] single video pass completed in {:.2?}",
                        video_start.elapsed()
                    );
                }
                Err(e) => eprintln!("[error] failed to extract {url}: {e}"),
            }
        }
        Mode::Channel {
            url,
            limit,
            output_path: out,
        } => {
            output_path = out;

            let entries = extract_channel(&config.yt_dlp(), &url, limit)?;

            for (i, entry) in entries.iter().enumerate() {
                let watch_url = match entry.webpage_url.as_deref().or(entry.url.as_deref()) {
                    Some(u) => u.to_string(),
                    None => {
                        eprintln!("[phase2] skipping entry {} — no url", entry.id);
                        continue;
                    }
                };

                eprintln!(
                    "[phase2] ({}/{}) extracting: {} — {}",
                    i + 1,
                    entries.len(),
                    entry.id,
                    entry.title
                );

                let video_start = Instant::now();
                match extract_video(config.yt_dlp(), &watch_url) {
                    Ok(detail) => {
                        let subtitle_availability = inspect_subtitles(&detail);
                        records.push(VideoRecord {
                            playlist_id: entry.playlist_id.clone(),
                            playlist_title: entry.playlist_title.clone(),
                            playlist_index: entry.playlist_index,
                            detail,
                            subtitle_availability,
                        });
                        eprintln!(
                            "  -> [timing] completed video {} in {:.2?}",
                            entry.id,
                            video_start.elapsed()
                        );
                    }
                    Err(e) => eprintln!("[phase2][warn] failed {}: {e}", entry.id),
                }
            }
        }
    }

    let save_start = Instant::now();
    let json = serde_json::to_string_pretty(&records)?;
    std::fs::write(&output_path, &json)?;
    eprintln!(
        "[timing] serialized and wrote JSON file in {:.2?}",
        save_start.elapsed()
    );

    let db_start = Instant::now();
    eprintln!("[db] connecting to database...");
    let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    eprintln!(
        "[db] connected successfully. saving {} records...",
        records.len()
    );

    for record in records {
        // Converted using the From<VideoRecord> trait implementation
        let active_model: ActiveModel = record.into();

        Entity::insert(active_model)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(Column::Id)
                    .update_columns([
                        Column::Title,
                        Column::WebpageUrl,
                        Column::Duration,
                        Column::DurationString,
                        Column::ChannelId,
                        Column::ChannelName,
                        Column::UploaderId,
                        Column::ViewCount,
                        Column::LikeCount,
                        Column::CommentCount,
                        Column::UploadDate,
                        Column::Timestamp,
                        Column::Description,
                        Column::AgeLimit,
                        Column::IsLive,
                        Column::WasLive,
                        Column::PlaylistId,
                        Column::PlaylistTitle,
                        Column::PlaylistIndex,
                        Column::SubtitleAvailability,
                        Column::Thumbnails,
                        Column::Tags,
                        Column::Categories,
                    ])
                    .to_owned(),
            )
            .exec(&db_conn)
            .await?;
    }
    eprintln!("[db] records saved in {:.2?}", db_start.elapsed());

    eprintln!(
        "\n[done] wrote records to JSON and database in a total of {:.2?}",
        global_start.elapsed()
    );

    Ok(())
}
