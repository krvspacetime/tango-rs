mod app;
mod cli;
mod config;
mod constants;
mod entities;
mod models;
mod services;

use crate::app::App;
use crate::cli::YoutubeBackendType;
use crate::config::AppConfig;
use crate::models::events::Event;
use crate::services::youtube::ytdlp::YtdlpBackend;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Load configuration
    let config = AppConfig::load()?;

    // 2. Parse CLI options using argh
    let args: cli::Args = argh::from_env();

    // 3. Map subcommand structure to a runtime event
    let event: Event = args.subcommand.into();

    // 4. Instantiates backend and executes dispatch based on runtime CLI flag
    match args.backend {
        YoutubeBackendType::V3 => {
            anyhow::bail!("YouTube v3 API backend is not implemented yet!");
        }
        YoutubeBackendType::Ytdlp => {
            let backend = YtdlpBackend::new(config.yt_dlp().to_path_buf());
            let app = App::new(&config, backend).await?;

            // Dispatch the Event
            app.dispatch(event).await?;

            // Gracefully flush background DB writes before main process exits
            app.shutdown().await;
        }
    }

    Ok(())
}
