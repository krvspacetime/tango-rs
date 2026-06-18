mod app;
mod cli;
mod config;
mod constants;
mod entities;
mod models;
mod services;

use crate::app::App;
use crate::config::AppConfig;
use crate::models::events::Event;
use crate::services::youtube::ytdlp::YtdlpBackend;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let config = AppConfig::load()?;
    let args: cli::Args = argh::from_env();
    let event: Event = args.subcommand.into();
    match args.backend.as_str() {
        "v3" => {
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
