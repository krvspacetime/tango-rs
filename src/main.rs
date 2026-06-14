use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
struct VideoInfo {
    id: String,
    title: String,
    url: Option<String>,
    duration: Option<f64>,
    duration_string: Option<String>,

    // channel info comes from playlist_ fields in flat mode
    #[serde(rename = "playlist_channel_id")]
    channel_id: Option<String>,
    #[serde(rename = "playlist_channel")]
    channel: Option<String>,
    #[serde(rename = "playlist_uploader_id")]
    uploader_id: Option<String>,

    // these are null in flat mode, present without --flat-playlist
    view_count: Option<u64>,
    upload_date: Option<String>,

    // prefer these over the typed fields above for URLs/thumbnails
    webpage_url: Option<String>,
    thumbnails: Option<Vec<Thumbnail>>,

    // playlist context
    playlist_id: Option<String>,
    playlist_title: Option<String>,
    playlist_count: Option<u64>,
    n_entries: Option<u64>,
    playlist_index: Option<u64>,
    timestamp: Option<i64>,

    #[serde(flatten)]
    extra: std::collections::HashMap<String, Value>,
}

#[derive(Debug, Deserialize)]
struct Thumbnail {
    url: String,
    width: Option<u32>,
    height: Option<u32>,
}
fn extract_channel(url: &str, end: u64) -> anyhow::Result<Vec<VideoInfo>> {
    let ytdlp = resolve_ytdlp()?;
    println!("Using yt-dlp: {}", ytdlp.display());

    let mut child = Command::new(&ytdlp)
        .args([
            "--ies",
            "youtube:tab,youtube",
            "--flat-playlist",
            "--dump-json",
            "--no-warnings",
            "--no-progress",
            "--ignore-config",
            &format!("--playlist-end={end}"),
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = child.stdout.take().expect("stdout was piped");
    let reader = BufReader::new(stdout);

    let mut videos = Vec::new();

    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }

        match serde_json::from_str::<VideoInfo>(&line) {
            Ok(info) => videos.push(info),
            Err(e) => eprintln!("[warn] failed to parse line: {e}"),
        }
    }

    child.wait()?;
    Ok(videos)
}

fn resolve_ytdlp() -> anyhow::Result<std::path::PathBuf> {
    let path = std::env::var("YTDLP_PATH").unwrap_or_else(|_| "yt-dlp.exe".to_string());
    let path = std::path::Path::new(&path);

    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    anyhow::ensure!(
        resolved.exists(),
        "yt-dlp not found at: {}",
        resolved.display()
    );
    Ok(resolved)
}

fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    let args: Vec<String> = std::env::args().collect();
    let url = args[1].clone();
    let limit = args[2].clone().parse::<u64>().unwrap_or(5);

    println!("Fetching: {url}\n");
    let videos = extract_channel(&url, limit)?;

    println!("Found {} videos\n", videos.len());

    for v in &videos {
        println!("Results {v:#?}");
    }

    Ok(())
}
