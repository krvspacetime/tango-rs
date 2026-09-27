mod app;
mod app_v3;
mod cli;
mod config;
mod constants;
mod duration;
mod entities;
mod models;
mod services;

use crate::app::App;
use crate::app_v3::V3App;
use crate::cli::YoutubeBackendType;
use crate::config::AppConfig;
use crate::models::events::Event;
use crate::services::youtube::v3::YoutubeV3Client;
use crate::services::youtube::ytdlp::YtdlpBackend;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Load configuration
    let config = AppConfig::load()?;

    // 2. Parse CLI options using argh
    let args: cli::Args = argh::from_env();

    // 3. Map subcommand structure to a runtime event
    let event: Event = args.subcommand.into();

    // 4. Instantiate the selected backend and dispatch the event
    match args.backend {
        YoutubeBackendType::V3 => {
            // Validated before any work starts: without a key every call would
            // fail identically, and a clear message beats a 403.
            let api_key = config.require_youtube_api_key()?.to_string();
            let client = YoutubeV3Client::new(api_key)?;
            eprintln!("[v3] using YouTube Data API (key {})", client.masked_key());

            let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
            let app = V3App::new(db_conn, client);
            app.dispatch(event).await?;
            app.shutdown().await;
        }
        YoutubeBackendType::Ytdlp => {
            let backend = YtdlpBackend::new(config.yt_dlp().to_path_buf());
            let app = App::new(&config, backend).await?;
            app.dispatch(event).await?;
            // Gracefully flush background DB writes before main process exits
            app.shutdown().await;
        }
    }

    Ok(())
}
