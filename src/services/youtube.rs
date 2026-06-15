use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::models::youtube::{ChannelEntry, SubtitleAvailability, VideoDetail};

pub fn resolve_ytdlp() -> anyhow::Result<PathBuf> {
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

pub fn inspect_subtitles(detail: &VideoDetail) -> SubtitleAvailability {
    let empty = HashMap::new();

    let manual = detail.subtitles.as_ref().unwrap_or(&empty);
    let auto = detail.automatic_captions.as_ref().unwrap_or(&empty);

    let mut manual_langs: Vec<String> = manual.keys().cloned().collect();
    manual_langs.sort();

    let mut auto_langs: Vec<String> = auto
        .iter()
        .filter(|(_, tracks)| {
            tracks
                .iter()
                .any(|t| t.ext.as_deref() == Some("vtt") && t.is_native())
        })
        .map(|(lang, _)| lang.clone())
        .collect();
    auto_langs.sort();

    SubtitleAvailability {
        manual_langs,
        auto_langs,
    }
}

pub fn extract_channel(url: &str, limit: u64) -> anyhow::Result<Vec<ChannelEntry>> {
    let ytdlp = resolve_ytdlp()?;
    eprintln!("[phase1] listing channel: {url} (limit={limit})");
    let start_time = Instant::now();

    let mut child = Command::new(&ytdlp)
        .args([
            "--ies",
            "youtube:tab,youtube",
            "--flat-playlist",
            "--dump-json",
            "--no-warnings",
            "--no-progress",
            "--ignore-config",
            "--socket-timeout",
            "30",
            "--extractor-args",
            "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js",
            &format!("--playlist-end={limit}"),
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = child.stdout.take().expect("stdout was piped");
    let reader = BufReader::new(stdout);
    let mut entries = Vec::new();

    let parse_start = Instant::now();
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<ChannelEntry>(&line) {
            Ok(entry) => entries.push(entry),
            Err(e) => eprintln!("[phase1][warn] parse error: {e}"),
        }
    }

    child.wait()?;
    let elapsed = start_time.elapsed();
    let parse_elapsed = parse_start.elapsed();

    eprintln!(
        "[phase1] finished in {:.2?} (parsing took {:.2?}). found {} entries",
        elapsed,
        parse_elapsed,
        entries.len()
    );
    Ok(entries)
}

// ---------------------------------------------------------------------------
// Phase 2 — full per-video extraction
// ---------------------------------------------------------------------------

pub fn extract_video(url: &str) -> anyhow::Result<VideoDetail> {
    let ytdlp = resolve_ytdlp()?;
    let start_time = Instant::now();

    let mut child = Command::new(&ytdlp)
        .args([
            "--ies",
            "youtube",
            "--no-playlist", // Avoid processing playlist entries if url includes playlist query
            "--dump-json",
            "--no-warnings",
            "--no-progress",
            "--ignore-config",
            "--skip-download",
            "--socket-timeout",
            "30",
            // no player_skip=initial_data — needed for captions
            "--extractor-args",
            "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js",
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;

    let stdout = child.stdout.take().expect("stdout was piped");
    let reader = BufReader::new(stdout);

    let read_start = Instant::now();
    let line = reader
        .lines()
        .find_map(|l| l.ok().filter(|l| !l.trim().is_empty()))
        .ok_or_else(|| anyhow::anyhow!("no output from yt-dlp for {url}"))?;
    let read_elapsed = read_start.elapsed();

    child.wait()?;
    let run_elapsed = start_time.elapsed();

    let parse_start = Instant::now();
    let detail: VideoDetail = serde_json::from_str(&line)?;
    let parse_elapsed = parse_start.elapsed();

    eprintln!(
        "  -> [timing] yt-dlp process: {:.2?} (stdout read: {:.2?}), JSON deserialization: {:.2?}",
        run_elapsed, read_elapsed, parse_elapsed
    );

    Ok(detail)
}
