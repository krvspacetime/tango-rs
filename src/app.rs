use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{Sender, channel};
use tokio::task::JoinHandle;

use crate::config::AppConfig;
use crate::models::events::{DbAction, Event};
use crate::models::youtube::{PlaylistDetail, VideoRecord};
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
                self.handle_harvest_video(&url, &output).await?;
            }
            Event::HarvestPlaylist {
                url,
                collect_videos,
                video_limit,
                output,
            } => {
                self.handle_harvest_playlist(&url, collect_videos, video_limit, &output)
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
                    &output,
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

    async fn handle_harvest_video(&self, url: &str, output_path: &str) -> anyhow::Result<()> {
        eprintln!("[event] handling HarvestVideo for: {}", url);
        let video_start = Instant::now();
        let mut records = Vec::new();

        match self.backend.extract_video(url).await {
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

                self.save_json_file(output_path, &records)?;

                if let Some(record) = records.into_iter().next() {
                    let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                }
            }
            Err(e) => eprintln!("[error] failed to extract {url}: {e}"),
        }

        Ok(())
    }

    /// Handles single-playlist harvesting [3.1.2]
    async fn handle_harvest_playlist(
        &self,
        url: &str,
        collect_videos: bool,
        video_limit: u64,
        output_path: &str,
    ) -> anyhow::Result<()> {
        eprintln!(
            "[event] handling HarvestPlaylist for: {} (collect_videos: {})",
            url, collect_videos
        );

        let playlist = self.backend.extract_playlist_metadata(url).await?;

        // 1. Dispatch parent playlist details into background DB task [3.1.2]
        let _ = self.tx.send(DbAction::SavePlaylist(playlist.clone())).await;

        let mut harvested_records = Vec::new();

        // 2. Opt-in: Fetch individual video details sequentially up to limit [3.1.2]
        if collect_videos {
            if let Some(mut entries) = playlist.entries {
                entries.truncate(video_limit as usize);
                eprintln!(
                    "[playlist] processing {} videos inside playlist...",
                    entries.len()
                );

                // --flat-playlist does not emit per-entry `playlist_index`, so
                // ordering comes from the listing order itself.
                for (position, entry) in entries.into_iter().enumerate() {
                    let video_url = format!("https://www.youtube.com/watch?v={}", entry.id);
                    eprintln!("[playlist] pulling video: {}", entry.title);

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

                            harvested_records.push(record.clone());

                            // Schedule asynchronous, concurrent writes to the database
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
                        Err(e) => eprintln!("[playlist][warn] failed to pull {}: {e}", entry.id),
                    }
                }
            }
        }

        if !harvested_records.is_empty() {
            self.save_json_file(output_path, &harvested_records)?;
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
        output_path: &str,
    ) -> anyhow::Result<()> {
        eprintln!("[event] handling HarvestChannel for: {}", url);
        let mut records = Vec::new();

        // Step 1: Harvest standard channel uploads tab
        let mut entries = self.backend.extract_channel(url, limit, tab).await?;
        entries.truncate(limit as usize);

        for (i, entry) in entries.iter().enumerate() {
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

                    records.push(record.clone());
                    let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                }
                Err(e) => eprintln!("[phase2][warn] failed {}: {e}", entry.id),
            }
        }

        // Step 2: Opt-In Playlist Harvesting
        if collect_playlists {
            match self
                .backend
                .extract_channel_playlists(url, playlist_limit)
                .await
            {
                Ok(mut playlists) => {
                    playlists.truncate(playlist_limit as usize);
                    for playlist in playlists {
                        // Forward playlist details to our non-blocking queue
                        self.handle_harvest_playlist(
                            &format!("https://www.youtube.com/playlist?list={}", playlist.id),
                            collect_videos,
                            video_limit,
                            "playlists_tmp.json",
                        )
                        .await?;
                    }
                }
                Err(e) => eprintln!("[channel-playlists][error] failed to list playlists: {e}"),
            }
        }

        if !records.is_empty() {
            self.save_json_file(output_path, &records)?;
        }

        Ok(())
    }

    fn save_json_file(&self, path: &str, records: &[VideoRecord]) -> anyhow::Result<()> {
        let save_start = Instant::now();
        let json = serde_json::to_string_pretty(records)?;
        std::fs::write(path, json)?;
        eprintln!(
            "[timing] serialized and wrote JSON file in {:.2?}",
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
