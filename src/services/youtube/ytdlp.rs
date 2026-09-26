use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use super::backend::YoutubeBackend;
use crate::models::youtube::{ChannelEntry, PlaylistDetail, VideoDetail};

pub struct YtdlpBackend {
    yt_dlp_path: PathBuf,
}

impl YtdlpBackend {
    pub fn new(yt_dlp_path: PathBuf) -> Self {
        Self { yt_dlp_path }
    }
}

fn normalize_channel_url(url: &str, tab: &str) -> String {
    let trimmed = url.trim_end_matches('/');

    let is_channel = trimmed.contains("/@")
        || trimmed.contains("/channel/")
        || trimmed.contains("/c/")
        || trimmed.contains("/user/");

    let already_has_tab = trimmed.ends_with("/videos")
        || trimmed.ends_with("/shorts")
        || trimmed.ends_with("/live")
        || trimmed.ends_with("/playlists");

    if is_channel && !already_has_tab {
        format!("{}/{}", trimmed, tab)
    } else {
        trimmed.to_string()
    }
}

impl YoutubeBackend for YtdlpBackend {
    async fn extract_video(&self, url: &str) -> anyhow::Result<VideoDetail> {
        let start_time = Instant::now();

        let mut child = Command::new(&self.yt_dlp_path)
            .args([
                "--ies", "youtube",
                "--no-playlist",
                "--dump-json",
                "--no-warnings",
                "--no-progress",
                "--ignore-config",
                "--skip-download",
                "--socket-timeout", "30",
                "--extractor-args", "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js",
                url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdout = child.stdout.take().expect("stdout was piped");
        let reader = BufReader::new(stdout);

        let line = reader
            .lines()
            .find_map(|l| l.ok().filter(|l| !l.trim().is_empty()))
            .ok_or_else(|| anyhow::anyhow!("no output from yt-dlp for {url}"))?;

        child.wait()?;
        let detail: VideoDetail = serde_json::from_str(&line)?;

        eprintln!(
            "  -> [timing] yt-dlp fetched video in {:.2?}",
            start_time.elapsed()
        );
        Ok(detail)
    }

    async fn extract_channel(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
    ) -> anyhow::Result<Vec<ChannelEntry>> {
        let start_time = Instant::now();
        let target_url = normalize_channel_url(url, tab);
        eprintln!("[phase1] listing channel: {target_url} (limit={limit})");

        let mut child = Command::new(&self.yt_dlp_path)
            .args([
                "--ies", "youtube:tab,youtube",
                "--flat-playlist",
                "--dump-json",
                "--no-warnings",
                "--no-progress",
                "--ignore-config",
                "--socket-timeout", "30",
                "--extractor-args", "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js",
                &format!("--playlist-end={limit}"),
                &target_url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdout = child.stdout.take().expect("stdout was piped");
        let reader = BufReader::new(stdout);
        let mut entries = Vec::new();

        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<ChannelEntry>(&line) {
                entries.push(entry);
            }
        }

        child.wait()?;
        eprintln!(
            "[phase1] finished listing in {:.2?}. Found {} entries",
            start_time.elapsed(),
            entries.len()
        );
        Ok(entries)
    }

    async fn extract_playlist_metadata(&self, url: &str) -> anyhow::Result<PlaylistDetail> {
        let start_time = Instant::now();
        eprintln!("[ytdlp] querying playlist details: {}", url);

        let mut child = Command::new(&self.yt_dlp_path)
            .args([
                "--ies",
                "youtube:tab,youtube",
                "--flat-playlist",
                "--dump-single-json", // Returns the parent playlist details alongside child index references in one go [3.1.2]
                "--no-warnings",
                "--no-progress",
                "--ignore-config",
                "--skip-download",
                "--socket-timeout",
                "30",
                url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdout = child.stdout.take().expect("stdout was piped");
        let reader = BufReader::new(stdout);

        let line = reader
            .lines()
            .find_map(|l| l.ok().filter(|l| !l.trim().is_empty()))
            .ok_or_else(|| anyhow::anyhow!("no output from yt-dlp for playlist {url}"))?;

        child.wait()?;
        let playlist: PlaylistDetail = serde_json::from_str(&line)?;

        eprintln!(
            "[ytdlp] playlist details fetched in {:.2?}",
            start_time.elapsed()
        );
        Ok(playlist)
    }

    async fn extract_channel_playlists(
        &self,
        url: &str,
        limit: u64,
    ) -> anyhow::Result<Vec<PlaylistDetail>> {
        let start_time = Instant::now();
        let target_url = normalize_channel_url(url, "playlists");
        eprintln!("[ytdlp] listing channel playlists: {target_url} (limit={limit})");

        let mut child = Command::new(&self.yt_dlp_path)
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
                &format!("--playlist-end={limit}"),
                &target_url,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;

        let stdout = child.stdout.take().expect("stdout was piped");
        let reader = BufReader::new(stdout);
        let mut playlists = Vec::new();

        for line in reader.lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            // Each entry here represents playlist metadata returned during channel list
            if let Ok(playlist) = serde_json::from_str::<PlaylistDetail>(&line) {
                playlists.push(playlist);
            }
        }

        child.wait()?;
        eprintln!(
            "[ytdlp] listing finished in {:.2?}. Found {} playlists",
            start_time.elapsed(),
            playlists.len()
        );
        Ok(playlists)
    }
}
