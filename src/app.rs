use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{Sender, channel};
use tokio::task::JoinHandle;

use crate::config::AppConfig;
use crate::constants::DEFAULT_OUTPUT_DIR;
use crate::models::events::{DbAction, Event};
use crate::models::youtube::VideoRecord;
use crate::services::db::DbService;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::subtitle::inspect_subtitles;

/// Every tab a channel run can harvest. `playlists` is the odd one out: it
/// yields playlists rather than videos.
const ALL_TABS: [&str; 4] = ["videos", "shorts", "live", "playlists"];

#[derive(Clone, Copy)]
struct HarvestChannelArgs<'a> {
    url: &'a str,
    limit: u64,
    tab: &'a [String],
    all_tabs: bool,
    collect_playlists: bool,
    playlist_limit: u64,
    collect_videos: bool,
    video_limit: u64,
    output: Option<&'a str>,
}

/// Works out which tabs a channel run should cover.
///
/// An explicit `--tab` wins over `--all-tabs`, and `--collect-playlists` is the
/// legacy way of adding the playlists tab. `--limit` applies per tab, so
/// `--all-tabs --limit 10` collects ten from each rather than ten in total.
fn resolve_tabs(requested: &[String], all_tabs: bool, collect_playlists: bool) -> Vec<String> {
    let mut tabs: Vec<String> = if !requested.is_empty() {
        if all_tabs {
            eprintln!("[channel][warn] --tab given, ignoring --all-tabs");
        }
        requested.to_vec()
    } else if all_tabs {
        ALL_TABS.iter().map(|t| t.to_string()).collect()
    } else {
        vec!["videos".to_string()]
    };

    if collect_playlists && !tabs.iter().any(|t| t == "playlists") {
        tabs.push("playlists".to_string());
    }

    // Drop unrecognised tabs rather than concatenating them onto the channel
    // URL, which is how a stray comma turns into a malformed request.
    let unknown: Vec<&str> = tabs
        .iter()
        .map(String::as_str)
        .filter(|t| !ALL_TABS.contains(t))
        .collect();
    if !unknown.is_empty() {
        eprintln!(
            "[channel][warn] ignoring unrecognised tab(s): {} - expected one of {}",
            unknown.join(", "),
            ALL_TABS.join(", ")
        );
    }
    tabs.retain(|t| ALL_TABS.contains(&t.as_str()));

    tabs
}

/// Gives each tab its own snapshot file when a run covers more than one.
///
/// A single-tab run uses the path exactly as given, so existing scripts are
/// unaffected. `out/foo.json` across three tabs becomes `out/foo-videos.json`,
/// `out/foo-shorts.json`, and so on, so a tab never silently overwrites another.
fn tab_scoped_output(output: &str, tab: &str, multi: bool) -> anyhow::Result<String> {
    if !multi {
        return Ok(output.to_string());
    }

    let path = Path::new(output);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "harvest".to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    Ok(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent
            .join(format!("{stem}-{tab}{ext}"))
            .to_string_lossy()
            .to_string(),
        _ => format!("{stem}-{tab}{ext}"),
    })
}

pub struct App<B: YoutubeBackend> {
    backend: B,
    tx: Sender<DbAction>,
    db_handle: Option<JoinHandle<()>>,
}

impl<B: YoutubeBackend> App<B> {
    pub async fn new(config: &AppConfig, backend: B) -> anyhow::Result<Self> {
        let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
        let db_service = Arc::new(DbService::new(db_conn));

        // Create universal Database Action Queue
        let (tx, mut rx) = channel::<DbAction>(200);

        // Spawn a single background Database Writer Task
        let db_worker_service = Arc::clone(&db_service);
        let db_handle = tokio::spawn(async move {
            while let Some(action) = rx.recv().await {
                let res = match action {
                    DbAction::SaveVideo(record) => {
                        db_worker_service.save_records(vec![record]).await
                    }
                    DbAction::SavePlaylist(playlist) => {
                        db_worker_service.save_playlist(playlist).await
                    }
                    DbAction::SavePlaylistVideoRelation {
                        playlist_id,
                        video_id,
                        position,
                    } => {
                        db_worker_service
                            .save_playlist_video_relation(playlist_id, video_id, position)
                            .await
                    }
                };
                if let Err(e) = res {
                    eprintln!("[db-queue][error] failed to process write: {}", e);
                }
            }
            eprintln!("[db-queue] queue processed completely. shutting down...");
        });

        Ok(Self {
            backend,
            tx,
            db_handle: Some(db_handle),
        })
    }

    pub async fn dispatch(&self, event: Event) -> anyhow::Result<()> {
        match event {
            Event::HarvestVideo { url, output } => {
                self.handle_harvest_video(&url, output.as_deref()).await?;
            }
            Event::HarvestPlaylist {
                url,
                collect_videos,
                video_limit,
                output,
            } => {
                self.handle_harvest_playlist(&url, collect_videos, video_limit, output.as_deref())
                    .await?;
            }
            Event::HarvestChannel {
                url,
                limit,
                tab,
                all_tabs,
                collect_playlists,
                playlist_limit,
                collect_videos,
                video_limit,
                output,
            } => {
                self.handle_harvest_channel(HarvestChannelArgs {
                    url: &url,
                    limit,
                    tab: &tab,
                    all_tabs,
                    collect_playlists,
                    playlist_limit,
                    collect_videos,
                    video_limit,
                    output: output.as_deref(),
                })
                .await?;
            }
        }
        Ok(())
    }

    async fn handle_harvest_video(&self, url: &str, output: Option<&str>) -> anyhow::Result<()> {
        eprintln!("[event] handling HarvestVideo for: {}", url);
        let video_start = Instant::now();
        let mut records = Vec::new();

        match self.backend.extract_video(url).await {
            Ok(detail) => {
                let subtitle_availability = inspect_subtitles(&detail);
                let record = VideoRecord {
                    playlist_id: None,
                    playlist_title: None,
                    playlist_index: None,
                    detail,
                    subtitle_availability,
                };
                eprintln!(
                    "[1/1] {} ({:.1?})",
                    record.detail.title,
                    video_start.elapsed()
                );

                if output.is_some() {
                    records.push(record.clone());
                }
                let _ = self.tx.send(DbAction::SaveVideo(record)).await;
            }
            Err(e) => eprintln!("[error] failed to extract {url}: {e:#}"),
        }

        if let Some(path) = output {
            self.save_json_file(path, &records)?;
        }
        Ok(())
    }

    /// Handles single-playlist harvesting.
    async fn handle_harvest_playlist(
        &self,
        url: &str,
        collect_videos: bool,
        video_limit: u64,
        output: Option<&str>,
    ) -> anyhow::Result<()> {
        eprintln!(
            "[event] handling HarvestPlaylist for: {} (collect_videos: {})",
            url, collect_videos
        );

        let playlist = self.backend.extract_playlist_metadata(url).await?;

        // 1. Dispatch parent playlist details into background DB task
        let _ = self.tx.send(DbAction::SavePlaylist(playlist.clone())).await;

        let mut records = Vec::new();
        let mut harvested = 0usize;
        let mut failed = 0usize;

        // 2. Opt-in: Fetch individual video details sequentially up to limit
        if collect_videos {
            if let Some(mut entries) = playlist.entries {
                entries.truncate(video_limit as usize);
                let total = entries.len();
                eprintln!("[playlist] processing {total} videos inside playlist...");

                // --flat-playlist does not emit per-entry `playlist_index`, so
                // ordering comes from the listing order itself.
                for (position, entry) in entries.into_iter().enumerate() {
                    let video_url = format!("https://www.youtube.com/watch?v={}", entry.id);
                    let video_start = Instant::now();

                    match self.backend.extract_video(&video_url).await {
                        Ok(detail) => {
                            let subtitle_availability = inspect_subtitles(&detail);
                            let record = VideoRecord {
                                playlist_id: Some(playlist.id.clone()),
                                playlist_title: Some(playlist.title.clone()),
                                playlist_index: Some(position as u64),
                                detail,
                                subtitle_availability,
                            };
                            eprintln!(
                                "[{}/{}] {} ({:.1?})",
                                position + 1,
                                total,
                                record.detail.title,
                                video_start.elapsed()
                            );

                            harvested += 1;
                            if output.is_some() {
                                records.push(record.clone());
                            }
                            let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                            let _ = self
                                .tx
                                .send(DbAction::SavePlaylistVideoRelation {
                                    playlist_id: playlist.id.clone(),
                                    video_id: entry.id,
                                    position: position as i32,
                                })
                                .await;
                        }
                        Err(e) => {
                            failed += 1;
                            eprintln!("[playlist][warn] failed {}: {e:#}", entry.id);
                        }
                    }
                }
            }
        }

        if let Some(path) = output {
            if !records.is_empty() {
                self.save_json_file(path, &records)?;
            }
        }

        if failed > 0 || harvested > 0 {
            eprintln!("[summary] playlist: {harvested} harvested, {failed} failed");
        }
        Ok(())
    }

    async fn handle_harvest_channel(&self, args: HarvestChannelArgs<'_>) -> anyhow::Result<()> {
        let tabs = resolve_tabs(args.tab, args.all_tabs, args.collect_playlists);

        eprintln!(
            "[event] handling HarvestChannel for: {} (tabs: {}, limit {} per tab)",
            args.url,
            tabs.join(", "),
            args.limit
        );

        let multi = tabs.len() > 1;

        for tab in &tabs {
            if tab == "playlists" {
                self.harvest_channel_playlists(args).await?;
            } else {
                let tab_output = args
                    .output
                    .map(|o| tab_scoped_output(o, tab, multi))
                    .transpose()?;
                self.harvest_channel_tab(args.url, args.limit, tab, tab_output.as_deref())
                    .await?;
            }
        }

        Ok(())
    }

    /// Harvests one video-bearing channel tab: videos, shorts, or live.
    async fn harvest_channel_tab(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
        output: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut records = Vec::new();
        // Tracked separately from `records`, which only grows when a snapshot
        // was requested.
        let mut harvested = 0usize;
        let mut failed = 0usize;

        let mut entries = self.backend.extract_channel(url, limit, tab).await?;
        entries.truncate(limit as usize);
        let total = entries.len();

        for entry in entries.iter() {
            let watch_url = match entry.webpage_url.as_deref().or(entry.url.as_deref()) {
                Some(u) => u.to_string(),
                None => continue,
            };

            let video_start = Instant::now();
            match self.backend.extract_video(&watch_url).await {
                Ok(detail) => {
                    let subtitle_availability = inspect_subtitles(&detail);
                    let record = VideoRecord {
                        playlist_id: entry.playlist_id.clone(),
                        playlist_title: entry.playlist_title.clone(),
                        playlist_index: entry.playlist_index,
                        detail,
                        subtitle_availability,
                    };
                    eprintln!(
                        "[{}/{}] {} ({:.1?})",
                        harvested + 1,
                        total,
                        record.detail.title,
                        video_start.elapsed()
                    );

                    harvested += 1;
                    if output.is_some() {
                        records.push(record.clone());
                    }
                    let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                }
                Err(e) => {
                    failed += 1;
                    eprintln!("[channel][warn] failed {}: {e:#}", entry.id);
                }
            }
        }

        eprintln!("[summary] tab {tab}: {harvested} harvested, {failed} failed");

        if let Some(path) = output {
            self.save_json_file(path, &records)?;
        }
        Ok(())
    }

    /// Discovers the channel's playlists and optionally their member videos.
    async fn harvest_channel_playlists(&self, args: HarvestChannelArgs<'_>) -> anyhow::Result<()> {
        let playlists = match self
            .backend
            .extract_channel_playlists(args.url, args.playlist_limit)
            .await
        {
            Ok(mut playlists) => {
                playlists.truncate(args.playlist_limit as usize);
                playlists
            }
            Err(e) => {
                eprintln!("[channel-playlists][error] failed to list playlists: {e:#}");
                return Ok(());
            }
        };

        let mut skipped = 0usize;
        for playlist in playlists {
            // A single unresolvable playlist must not abort the whole
            // harvest. Losing everything after one bad id is far worse than
            // skipping it.
            if let Err(e) = self
                .handle_harvest_playlist(
                    &format!("https://www.youtube.com/playlist?list={}", playlist.id),
                    args.collect_videos,
                    args.video_limit,
                    // Nested playlist videos are persisted but not
                    // snapshotted; they previously shared a single hardcoded
                    // temp file that each playlist overwrote.
                    None,
                )
                .await
            {
                skipped += 1;
                eprintln!(
                    "[channel-playlists][warn] skipping playlist {}: {e:#}",
                    playlist.id
                );
            }
        }

        if skipped > 0 {
            eprintln!("[summary] playlists: {skipped} skipped");
        }
        Ok(())
    }

    /// Resolves an output path.
    ///
    /// A bare filename is placed in the dedicated output directory so a
    /// harvest cannot scatter files across the repository root. A path that
    /// already contains a separator, or an absolute path, is used as given.
    fn resolve_output_path(output: &str) -> PathBuf {
        let given = Path::new(output);
        if given.is_absolute() || given.components().count() > 1 {
            return given.to_path_buf();
        }

        let dir = Path::new(DEFAULT_OUTPUT_DIR);
        if !dir.exists() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                eprintln!("[output][warn] could not create {DEFAULT_OUTPUT_DIR}/: {e}");
            }
        }
        dir.join(given)
    }

    fn save_json_file(&self, output: &str, records: &[VideoRecord]) -> anyhow::Result<()> {
        if records.is_empty() {
            return Ok(());
        }

        let save_start = Instant::now();
        let path = Self::resolve_output_path(output);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(records)?;
        std::fs::write(&path, json)?;
        eprintln!(
            "[timing] wrote {} records to {} in {:.2?}",
            records.len(),
            path.display(),
            save_start.elapsed()
        );
        Ok(())
    }

    pub async fn shutdown(mut self) {
        drop(self.tx); // Signal queue loop to exit

        if let Some(handle) = self.db_handle.take() {
            let _ = handle.await;
        }
    }
}
