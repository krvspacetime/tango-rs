use std::time::Instant;
mod cli;
mod constants;
mod models;
mod services;

use cli::parse_args;
use models::{cli::Mode, youtube::VideoRecord};
use services::youtube::{extract_channel, extract_video};

use crate::services::youtube::inspect_subtitles;

fn print_usage() {
    eprintln!("Usage options:");
    eprintln!("  tango-rs video <video_url> [output.json]");
    eprintln!("  tango-rs channel <channel_url> <limit> [output.json]");
    eprintln!("  tango-rs auto <url> [limit] [output.json] (auto-detects channel vs video)");
    eprintln!("  tango-rs <url> <limit> [output.json] (legacy auto-detect fallback)");
}

fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();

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
            match extract_video(&url) {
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

            let entries = extract_channel(&url, limit)?;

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
                match extract_video(&watch_url) {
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

    eprintln!(
        "\n[done] wrote {} records to {} in a total of {:.2?}",
        records.len(),
        output_path,
        global_start.elapsed()
    );

    Ok(())
}
