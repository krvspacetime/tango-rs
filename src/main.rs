mod app;
mod cli;
mod config;
mod constants;
mod models;
mod services;

use crate::app::App;
use crate::config::AppConfig;
use crate::models::events::Event;
use crate::services::youtube::ytdlp::YtdlpBackend;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Load configuration
    let config = AppConfig::load()?;

    // 2. Parse CLI options
    let args: cli::Args = argh::from_env();

    // 3. Map subcommand structure to a runtime event
    let event: Event = args.subcommand.into();

    // 4. Instantiates backend and executes dispatch based on runtime CLI flag
    match args.backend.as_str() {
        "v3" => {
            // Once you implement it later, it plugs in cleanly:
            // let backend = YoutubeV3Backend::new(config.youtube_api_key().to_string());
            // let app = App::new(&config, backend).await?;
            // app.dispatch(event).await?;
            anyhow::bail!("YouTube v3 API backend is not implemented yet!");
        }
        "ytdlp" | _ => {
            let backend = YtdlpBackend::new(config.yt_dlp().to_path_buf());
            let app = App::new(&config, backend).await?;
            app.dispatch(event).await?;
        }
    }

    Ok(())
}
