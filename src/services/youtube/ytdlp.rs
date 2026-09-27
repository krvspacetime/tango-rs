use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::Context;
use tokio::process::Command;

use super::backend::YoutubeBackend;
use crate::models::youtube::{ChannelAbout, ChannelEntry, PlaylistDetail, VideoDetail};
use crate::services::youtube::subtitle::inspect_subtitles;
use crate::services::youtube::subtitle_policy::SubtitleSource;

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

/// Retries for a failed extraction before the video is skipped.
///
/// At 10-17s per video, a single transient blip on a long harvest silently
/// costs a row that nothing will ever come back for. Deliberately small: most
/// failures here are not transient, and `is_permanent` stops the retry loop
/// burning that budget on videos that are simply gone.
const MAX_ATTEMPTS: u32 = 3;
const RETRY_BASE_DELAY: Duration = Duration::from_secs(2);

/// Failure text from yt-dlp that will not get better on a retry.
///
/// A deleted or private video looks the same as a network problem to the
/// parent process, so the child's own wording is the only signal available.
const PERMANENT_MARKERS: [&str; 7] = [
    "this video is unavailable",
    "video unavailable",
    "video not found",
    "private video",
    "has been removed",
    "does not exist",
    "sign in to confirm",
];

fn is_permanent(message: &str) -> bool {
    let lowered = message.to_lowercase();
    PERMANENT_MARKERS.iter().any(|m| lowered.contains(m))
}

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
        let child = Command::new(&self.yt_dlp_path)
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

    /// The installed yt-dlp version, for `doctor`.
    ///
    /// Reuses `run` so this inherits the same timeout, exit-status check, and
    /// stderr capture as a real extraction. Proving the binary runs is not the
    /// same as proving it can still reach YouTube, but a missing or stale
    /// executable is the failure people actually hit.
    pub async fn version(&self) -> anyhow::Result<String> {
        let args = vec!["--version".to_string()];
        self.run(&args, "--version")
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp --version produced no output"))
    }

    /// Which caption tracks a video has, in one invocation.
    ///
    /// Reuses `video_args`, so this is a metadata fetch that happens to carry
    /// the caption maps. That is what makes discovery worth persisting: the
    /// caller stores the result and never has to ask again.
    pub async fn subtitle_availability(
        &self,
        url: &str,
    ) -> anyhow::Result<crate::models::youtube::SubtitleAvailability> {
        let args = video_args(url);
        let line = self
            .run(&args, url)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp returned no output for {url}"))?;
        let detail: VideoDetail = serde_json::from_str(&line)
            .with_context(|| format!("could not parse yt-dlp output for {url}"))?;
        Ok(inspect_subtitles(&detail))
    }

    /// Downloads one caption track as WebVTT and returns the file's contents.
    ///
    /// The caller owns `output_dir`; this removes the file it wrote so a long
    /// run does not accumulate transcripts on disk.
    pub async fn fetch_subtitle(
        &self,
        url: &str,
        video_id: &str,
        lang: &str,
        source: SubtitleSource,
        output_dir: &Path,
    ) -> anyhow::Result<String> {
        tokio::fs::create_dir_all(output_dir).await?;
        let args = subtitle_args(url, lang, source, output_dir);
        self.run(&args, url).await?;

        let path = output_dir.join(format!("{video_id}.{lang}.vtt"));
        let contents = tokio::fs::read_to_string(&path).await.with_context(|| {
            format!(
                "yt-dlp reported success but {lang} is not at {} - it may have \
                 matched a different track, or none",
                path.display()
            )
        })?;
        let _ = tokio::fs::remove_file(&path).await;
        Ok(contents)
    }

    /// Single-shot extraction, used by the retrying `extract_video`.
    async fn extract_video_once(&self, args: &[String], url: &str) -> anyhow::Result<VideoDetail> {
        let line = self
            .run(args, url)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp returned no output for {url}"))?;

        serde_json::from_str(&line)
            .with_context(|| format!("could not parse yt-dlp output for {url}"))
    }
}

/// Argument vectors for each call site.
///
/// Extracted as free functions purely so tests can assert them. An earlier
/// version built these inline, and a single wrong `--ies` value broke every
/// playlist fetch in the project without any test noticing. `--ies` is
/// yt-dlp's alias for `--use-extractors`, not `--ignore-errors`: it is an
/// extractor allowlist, and a value that omits `youtube:tab` silently excludes
/// the extractor that serves playlist and channel URLs.
fn video_args(url: &str) -> Vec<String> {
    vec![
        // A watch URL is served by `youtube`. Narrowing is correct here, and
        // is exactly what broke the playlist path when it was copied across.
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
    ]
}

fn channel_args(target_url: &str, limit: u64) -> Vec<String> {
    vec![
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
        target_url.to_string(),
    ]
}

fn playlist_args(url: &str) -> Vec<String> {
    vec![
        // Playlist URLs are served by `youtube:tab`. Restricting to `youtube`
        // alone made every playlist fetch fail with "No suitable extractor
        // found".
        "--ies".into(),
        "youtube:tab,youtube".into(),
        "--flat-playlist".into(),
        // Parent playlist details alongside child index references in one go.
        "--dump-single-json".into(),
        "--no-warnings".into(),
        "--no-progress".into(),
        "--ignore-config".into(),
        "--skip-download".into(),
        "--socket-timeout".into(),
        "30".into(),
        url.to_string(),
    ]
}

fn channel_about_args(target_url: &str) -> Vec<String> {
    vec![
        "--ies".into(),
        "youtube:tab,youtube".into(),
        // Deliberately no --flat-playlist: in flat mode the about tab yields
        // nothing, and this is the call that carries the metadata.
        "--dump-single-json".into(),
        "--no-warnings".into(),
        "--no-progress".into(),
        "--ignore-config".into(),
        "--skip-download".into(),
        "--socket-timeout".into(),
        "30".into(),
        target_url.to_string(),
    ]
}

/// Argument vector for downloading one caption track to disk.
///
/// Deliberately contains neither `--dump-json` nor `--list-subs`. Both put
/// yt-dlp into an information-only mode, and in that mode it does not write the
/// subtitle file even with `--write-subs` present. Verified on 2026-09-27
/// across all three combinations: only a bare fetch writes the `.vtt`.
///
/// The consequence shapes the whole transcript workflow. Discovery and fetch
/// are two separate invocations, and since the fetch is the expensive one, a
/// workflow that discovers first must persist what it learned or pay twice.
fn subtitle_args(url: &str, lang: &str, source: SubtitleSource, output_dir: &Path) -> Vec<String> {
    vec![
        "--ies".into(),
        "youtube".into(),
        "--no-playlist".into(),
        "--skip-download".into(),
        // Manual and automatic tracks are written to the same filename, so
        // asking for the wrong one would either fetch nothing or fetch a
        // different track than the resolver chose.
        if source == SubtitleSource::Manual {
            "--write-subs".into()
        } else {
            "--write-auto-subs".into()
        },
        "--sub-format".into(),
        "vtt".into(),
        "--sub-langs".into(),
        lang.to_string(),
        "--no-warnings".into(),
        "--no-progress".into(),
        "--ignore-config".into(),
        "--socket-timeout".into(),
        "30".into(),
        "--extractor-args".into(),
        EXTRACTOR_ARGS.into(),
        "-o".into(),
        format!("{}/{}.%(ext)s", output_dir.display(), "%(id)s"),
        url.to_string(),
    ]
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
        let args = video_args(url);

        let mut last_err = None;
        for attempt in 1..=MAX_ATTEMPTS {
            match self.extract_video_once(&args, url).await {
                Ok(detail) => {
                    if attempt > 1 {
                        eprintln!("  -> [retry] {url} succeeded on attempt {attempt}");
                    }
                    eprintln!(
                        "  -> [timing] yt-dlp fetched video in {:.2?}",
                        start_time.elapsed()
                    );
                    return Ok(detail);
                }
                Err(e) => {
                    let message = format!("{e:#}");
                    if is_permanent(&message) {
                        return Err(e);
                    }
                    eprintln!(
                        "  -> [retry] {url} attempt {attempt}/{MAX_ATTEMPTS} failed: {message}"
                    );
                    last_err = Some(e);
                    if attempt < MAX_ATTEMPTS {
                        tokio::time::sleep(RETRY_BASE_DELAY * attempt).await;
                    }
                }
            }
        }

        Err(last_err.expect("at least one attempt ran"))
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

        let args = channel_args(&target_url, limit);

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

        let args = playlist_args(url);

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

    async fn extract_channel_about(&self, url: &str) -> anyhow::Result<ChannelAbout> {
        let start_time = Instant::now();
        // A bare channel URL resolves to its uploads tab, so the `/about` suffix
        // is what distinguishes the two. normalize_channel_url would append a
        // tab instead, so build the URL directly.
        let target_url = format!("{}/about", url.trim_end_matches('/'));
        eprintln!("[ytdlp] fetching channel metadata: {target_url}");

        let args = channel_about_args(&target_url);

        let line = self
            .run(&args, &target_url)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("yt-dlp returned no output for {target_url}"))?;

        let about: ChannelAbout = serde_json::from_str(&line)
            .with_context(|| format!("could not parse yt-dlp about output for {target_url}"))?;

        eprintln!(
            "[ytdlp] channel metadata fetched in {:.2?}",
            start_time.elapsed()
        );
        Ok(about)
    }

    async fn extract_channel_playlists(
        &self,
        url: &str,
        limit: u64,
    ) -> anyhow::Result<Vec<PlaylistDetail>> {
        let start_time = Instant::now();
        let target_url = normalize_channel_url(url, "playlists");
        eprintln!("[ytdlp] listing channel playlists: {target_url} (limit={limit})");

        let args = channel_args(&target_url, limit);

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

#[cfg(test)]
mod tests;
