use sea_orm::{DatabaseConnection, EntityTrait};
use std::time::Instant;

use crate::cli::Subcommand;
use crate::config::AppConfig;
use crate::models::entities::video::{ActiveModel, Column, Entity};
use crate::models::youtube::VideoRecord;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::video::inspect_subtitles;

// App is now generic over the backend type 'B'
pub struct App<B: YoutubeBackend> {
    db_conn: DatabaseConnection,
    backend: B,
}

impl<B: YoutubeBackend> App<B> {
    // We pass the instantiated concrete backend directly to the constructor
    pub async fn new(config: &AppConfig, backend: B) -> anyhow::Result<Self> {
        let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
        Ok(Self { db_conn, backend })
    }

    /// Run the requested CLI command
    pub async fn run(self, subcommand: Subcommand) -> anyhow::Result<()> {
        let global_start = Instant::now();
        let mut records = Vec::new();
        let output_path: String;

        match subcommand {
            Subcommand::Video(cmd) => {
                output_path = cmd.output;
                println!(
                    "[mode] executing single-video extraction bypass: {}",
                    cmd.url
                );

                let video_start = Instant::now();
                match self.backend.extract_video(&cmd.url).await {
                    Ok(detail) => {
                        let subtitle_availability = inspect_subtitles(&detail);
                        records.push(VideoRecord {
                            playlist_id: None,
                            playlist_title: None,
                            playlist_index: None,
                            detail,
                            subtitle_availability,
                        });
                        println!(
                            "[timing] single video pass completed in {:.2?}",
                            video_start.elapsed()
                        );
                    }
                    Err(e) => println!("[error] failed to extract {}: {e}", cmd.url),
                }
            }
            Subcommand::Channel(cmd) => {
                output_path = cmd.output;

                let entries = self.backend.extract_channel(&cmd.url, cmd.limit).await?;

                for (i, entry) in entries.iter().enumerate() {
                    let watch_url = match entry.webpage_url.as_deref().or(entry.url.as_deref()) {
                        Some(u) => u.to_string(),
                        None => {
                            println!("[phase2] skipping entry {} — no url", entry.id);
                            continue;
                        }
                    };

                    println!(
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
                            println!(
                                "  -> [timing] completed video {} in {:.2?}",
                                entry.id,
                                video_start.elapsed()
                            );
                        }
                        Err(e) => println!("[phase2][warn] failed {}: {e}", entry.id),
                    }
                }
            }
        }

        // 1. Save results to JSON file
        if !records.is_empty() {
            let save_start = Instant::now();
            let json = serde_json::to_string_pretty(&records)?;
            std::fs::write(&output_path, &json)?;
            println!("[timing] wrote JSON file in {:.2?}", save_start.elapsed());

            // 2. Save results to Database
            self.save_to_database(records).await?;
        }

        println!(
            "\n[done] program completed in {:.2?}",
            global_start.elapsed()
        );
        Ok(())
    }

    /// Handles mapping and committing collected records to PostgreSQL
    async fn save_to_database(&self, records: Vec<VideoRecord>) -> anyhow::Result<()> {
        let db_start = Instant::now();
        println!("[db] saving {} records...", records.len());

        for record in records {
            let active_model: ActiveModel = record.into();

            Entity::insert(active_model)
                .on_conflict(
                    sea_orm::sea_query::OnConflict::column(Column::Id)
                        .do_nothing()
                        .to_owned(),
                )
                .exec(&self.db_conn)
                .await?;
        }

        println!("[db] records saved in {:.2?}", db_start.elapsed());
        Ok(())
    }
}
