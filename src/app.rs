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
                collect_playlists,
                playlist_limit,
                collect_videos,
                video_limit,
                output,
            } => {
                self.handle_harvest_channel(
                    &url,
                    limit,
                    &tab,
                    collect_playlists,
                    playlist_limit,
                    collect_videos,
                    video_limit,
                    output.as_deref(),
                )
                .await?;
            }
            Event::SaveToDatabase { records } => {
                for record in records {
                    let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                }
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

    async fn handle_harvest_channel(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
        collect_playlists: bool,
        playlist_limit: u64,
        collect_videos: bool,
        video_limit: u64,
        output: Option<&str>,
    ) -> anyhow::Result<()> {
        eprintln!("[event] handling HarvestChannel for: {}", url);
        let mut records = Vec::new();
        // Tracked separately from `records`, which only grows when a snapshot
        // was requested.
        let mut harvested = 0usize;
        let mut failed = 0usize;

        // Step 1: Harvest the selected channel tab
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

        eprintln!("[summary] channel tab: {harvested} harvested, {failed} failed");

        // Step 2: Opt-in playlist harvesting
        if collect_playlists {
            match self
                .backend
                .extract_channel_playlists(url, playlist_limit)
                .await
            {
                Ok(mut playlists) => {
                    playlists.truncate(playlist_limit as usize);
                    let mut skipped = 0usize;
                    for playlist in playlists {
                        // A single unparseable playlist id must not abort the
                        // whole channel harvest. Some channels return ids the
                        // extractor cannot resolve, and losing everything after
                        // one of those is far worse than skipping it.
                        if let Err(e) = self
                            .handle_harvest_playlist(
                                &format!("https://www.youtube.com/playlist?list={}", playlist.id),
                                collect_videos,
                                video_limit,
                                // Nested playlist videos are persisted but not
                                // snapshotted; they previously shared a single
                                // hardcoded temp file that each playlist
                                // overwrote.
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
                }
                Err(e) => eprintln!("[channel-playlists][error] failed to list playlists: {e:#}"),
            }
        }

        if let Some(path) = output {
            if !records.is_empty() {
                self.save_json_file(path, &records)?;
            }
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
