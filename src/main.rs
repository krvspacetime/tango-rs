mod app;
mod cli;
mod config;
mod constants;
mod models;
mod services;

use crate::app::App;
use crate::config::AppConfig;
use crate::services::youtube::ytdlp::YtdlpBackend;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Load config
    let config = AppConfig::load()?;

    // 2. Parse CLI arguments using argh
    let args: cli::Args = argh::from_env();

    // 3. Construct the concrete yt-dlp backend
    let backend = YtdlpBackend::new(config.yt_dlp().to_path_buf());

    // 4. Initialize the application controller with our chosen backend
    let app = App::new(&config, backend).await?;

    // 5. Hand off execution logic to the coordinator
    app.run(args.subcommand).await?;

    Ok(())
}
