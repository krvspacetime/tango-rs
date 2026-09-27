use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::process::Command;

use super::backend::YoutubeBackend;
use crate::models::youtube::{ChannelEntry, PlaylistDetail, VideoDetail};

/// Extractor arguments shared by every invocation.
///
/// `player_client=android_vr` with `player_skip=configs,js` avoids the
/// PO-token/JS challenge that blocks headless clients, at the cost of
/// depending on extractor internals. If YouTube changes, this is the first
/// thing to suspect.
const EXTRACTOR_ARGS: &str =
    "youtube:skip=dash,hls,translated_subs;player_client=android_vr;player_skip=configs,js";

/// Ceiling on a single yt-dlp invocation.
///
/// `--socket-timeout` bounds individual socket operations only. Without a
/// bound on the process itself, a child stuck retrying - or wedged outright -
/// blocks this task forever, and because that used to be a blocking read it
/// also took a runtime worker with it. A harvest that fails one video and
/// carries on is recoverable; one that hangs with no way to interrupt it is not.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);

pub struct YtdlpBackend {
    yt_dlp_path: PathBuf,
    timeout: Duration,
}

impl YtdlpBackend {
    pub fn new(yt_dlp_path: PathBuf) -> Self {
        Self {
            yt_dlp_path,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Runs yt-dlp and returns its non-empty stdout lines.
    ///
    /// stderr is captured rather than inherited so a failure reports yt-dlp's
    /// own diagnostics, and the exit status is checked so a failure is never
    /// mistaken for "no results". Both stdout and stderr are drained
    /// concurrently, which a caller reading them in sequence could deadlock on
    /// a full pipe buffer.
    async fn run(&self, args: &[String], target: &str) -> anyhow::Result<Vec<String>> {
        let mut child = Command::new(&self.yt_dlp_path)
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // If the timeout fires, the awaiting future is dropped and the
            // child handle goes with it. Without this the process would keep
            // running, still holding its network sockets.
            .kill_on_drop(true)
            .spawn()
            .with_context(|| {
                format!(
                    "could not start yt-dlp at {} for {target}",
                    self.yt_dlp_path.display()
                )
            })?;

        let output = match tokio::time::timeout(self.timeout, child.wait_with_output()).await {
            Ok(Ok(output)) => output,
            Ok(Err(e)) => {
                return Err(anyhow::anyhow!(
                    "yt-dlp failed while running for {target}: {e}"
                ));
            }
            Err(_) => {
                return Err(anyhow::anyhow!(
                    "yt-dlp timed out after {:?} extracting {target}",
                    self.timeout
                ));
            }
        };

        if !output.status.success() {
            anyhow::bail!(
                "yt-dlp exited with {} for {target}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }

        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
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

        let args = vec![
            // A watch URL is served by the `youtube` extractor. A playlist or
            // channel URL needs `youtube:tab` as well - see extract_channel.
            "--ies".into(),
            "youtube".into(),
            "--no-playlist".into(),
            "--dump-json".into(),
            "--no-warnings".into(),
            "--no-progress".into(),
            "--ignore-config".into(),
            "--skip-download".into(),
            "--socket-timeout".into(),
            "30".into(),
            "--extractor-args".into(),
            EXTRACTOR_ARGS.into(),
            url.to_string(),
        ];

        let line = self
            .run(&args, url)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp returned no output for {url}"))?;

        let detail: VideoDetail = serde_json::from_str(&line)
            .with_context(|| format!("could not parse yt-dlp output for {url}"))?;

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

        let args = vec![
            "--ies".into(),
            "youtube:tab,youtube".into(),
            "--flat-playlist".into(),
            "--dump-json".into(),
            "--no-warnings".into(),
            "--no-progress".into(),
            "--ignore-config".into(),
            "--socket-timeout".into(),
            "30".into(),
            "--extractor-args".into(),
            EXTRACTOR_ARGS.into(),
            format!("--playlist-end={limit}"),
            target_url.clone(),
        ];

        let mut entries = Vec::new();
        for line in self.run(&args, &target_url).await? {
            match serde_json::from_str::<ChannelEntry>(&line) {
                Ok(entry) => entries.push(entry),
                // Previously dropped silently, which made a listing that
                // returned nothing parseable indistinguishable from a channel
                // with no videos.
                Err(e) => eprintln!("[channel][warn] skipping unparseable entry: {e}"),
            }
        }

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

        let args = vec![
            // Playlist URLs are served by `youtube:tab`. Restricting to
            // `youtube` alone made every playlist fetch fail with
            // "No suitable extractor found".
            "--ies".into(),
            "youtube:tab,youtube".into(),
            "--flat-playlist".into(),
            // Parent playlist details alongside child index references in one go
            "--dump-single-json".into(),
            "--no-warnings".into(),
            "--no-progress".into(),
            "--ignore-config".into(),
            "--skip-download".into(),
            "--socket-timeout".into(),
            "30".into(),
            url.to_string(),
        ];

        let line = self
            .run(&args, url)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp returned no output for playlist {url}"))?;

        let playlist: PlaylistDetail = serde_json::from_str(&line)
            .with_context(|| format!("could not parse yt-dlp playlist output for {url}"))?;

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

        let args = vec![
            "--ies".into(),
            "youtube:tab,youtube".into(),
            "--flat-playlist".into(),
            "--dump-json".into(),
            "--no-warnings".into(),
            "--no-progress".into(),
            "--ignore-config".into(),
            "--socket-timeout".into(),
            "30".into(),
            "--extractor-args".into(),
            EXTRACTOR_ARGS.into(),
            format!("--playlist-end={limit}"),
            target_url.clone(),
        ];

        let mut playlists = Vec::new();
        for line in self.run(&args, &target_url).await? {
            // Each entry here represents playlist metadata returned during
            // channel listing.
            match serde_json::from_str::<PlaylistDetail>(&line) {
                Ok(playlist) => playlists.push(playlist),
                Err(e) => eprintln!("[channel-playlists][warn] skipping unparseable entry: {e}"),
            }
        }

        eprintln!(
            "[ytdlp] listing finished in {:.2?}. Found {} playlists",
            start_time.elapsed(),
            playlists.len()
        );
        Ok(playlists)
    }
}
