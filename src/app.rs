use sea_orm::DatabaseConnection;
use std::time::Instant;

use crate::config::AppConfig;
use crate::models::events::Event;
use crate::models::youtube::VideoRecord;
use crate::services::db::save_records;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::subtitle::inspect_subtitles;

pub struct App<B: YoutubeBackend> {
    db_conn: DatabaseConnection,
    backend: B,
}

impl<B: YoutubeBackend> App<B> {
    pub async fn new(config: &AppConfig, backend: B) -> anyhow::Result<Self> {
        let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
        Ok(Self { db_conn, backend })
    }

    /// Pure Dispatcher: Routes incoming external CLI events to specialized handlers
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
                save_records(&self.db_conn, records).await?;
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
                save_records(&self.db_conn, records).await?;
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

        // 1. Fetch entries utilizing the backend-normalized tab URL
        let mut entries = self.backend.extract_channel(url, limit, tab).await?;

        // Truncate as a fallback safety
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

        if !records.is_empty() {
            self.save_json_file(output_path, &records)?;
            save_records(&self.db_conn, records).await?;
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
}
