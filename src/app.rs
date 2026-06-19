use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{Sender, channel};
use tokio::task::JoinHandle;

use crate::config::AppConfig;
use crate::models::events::Event;
use crate::models::youtube::VideoRecord;
use crate::services::db::DbService;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::subtitle::inspect_subtitles;

pub struct App<B: YoutubeBackend> {
    backend: B,
    tx: Sender<VideoRecord>,
    db_handle: Option<JoinHandle<()>>,
}

impl<B: YoutubeBackend> App<B> {
    pub async fn new(config: &AppConfig, backend: B) -> anyhow::Result<Self> {
        let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
        let db_service = Arc::new(DbService::new(db_conn));

        // Create an out-of-band queue buffer
        let (tx, mut rx) = channel::<VideoRecord>(100);

        // Spawn out-of-band database consumer thread
        let db_worker_service = Arc::clone(&db_service);
        let db_handle = tokio::spawn(async move {
            while let Some(record) = rx.recv().await {
                if let Err(e) = db_worker_service.save_records(vec![record]).await {
                    eprintln!("[db-queue][error] failed to save record: {}", e);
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
            Event::HarvestChannel {
                url,
                limit,
                tab,
                output,
            } => {
                self.handle_harvest_channel(&url, limit, &tab, &output)
                    .await?;
            }
            Event::SaveToDatabase { records } => {
                // If we get bulk writes, feed them directly to our queue sender
                for record in records {
                    let _ = self.tx.send(record).await;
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

                // Direct non-blocking queue dispatch (No Recursion!)
                if let Some(record) = records.into_iter().next() {
                    let _ = self.tx.send(record).await;
                }
            }
            Err(e) => eprintln!("[error] failed to extract {url}: {e}"),
        }

        Ok(())
    }

    async fn handle_harvest_channel(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
        output_path: &str,
    ) -> anyhow::Result<()> {
        eprintln!(
            "[event] handling HarvestChannel for: {} (tab: {})",
            url, tab
        );
        let mut records = Vec::new();

        let mut entries = self.backend.extract_channel(url, limit, tab).await?;
        entries.truncate(limit as usize);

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

                    // Fire off record into the background queue immediately
                    // This lets us start the next slow yt-dlp download concurrently!
                    let _ = self.tx.send(record).await;

                    eprintln!(
                        "  -> [timing] completed video {} in {:.2?}",
                        entry.id,
                        video_start.elapsed()
                    );
                }
                Err(e) => eprintln!("[phase2][warn] failed {}: {e}", entry.id),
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

    /// Explicitly closes the background channel and awaits the DB flush task to complete safely.
    pub async fn shutdown(mut self) {
        // Dropping our internal clone of the sender signals to the background worker loop
        // that no more writes are incoming, causing the loop to exit cleanly.
        drop(self.tx);

        if let Some(handle) = self.db_handle.take() {
            let _ = handle.await;
        }
    }
}
