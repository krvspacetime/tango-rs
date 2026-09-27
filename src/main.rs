mod app;
mod app_v3;
mod cli;
mod config;
mod constants;
mod duration;
mod entities;
mod migration;
mod models;
mod services;

use crate::app::App;
use crate::app_v3::V3App;
use crate::cli::YoutubeBackendType;
use crate::config::AppConfig;
use crate::models::events::Event;
use crate::services::youtube::v3::YoutubeV3Client;
use crate::services::youtube::ytdlp::YtdlpBackend;

/// Applies or inspects schema migrations.
///
/// The migrator needs the database but nothing else, so it deliberately does
/// not construct a backend. Running `migrate` on a machine without yt-dlp
/// installed has to work.
async fn run_migrate(config: &AppConfig, cmd: cli::MigrateCommand) -> anyhow::Result<()> {
    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;

    if cmd.status {
        let pending = migration::pending(&db).await?;
        let all = migration::all();
        for name in &all {
            let state = if pending.iter().any(|p| p == name) {
                "pending"
            } else {
                "applied"
            };
            println!("{state:>8}  {name}");
        }
        if pending.is_empty() {
            println!("\nschema is up to date");
        } else {
            println!("\n{} pending: run `tango-rs migrate`", pending.len());
        }
        return Ok(());
    }

    if cmd.down > 0 {
        // Reverting the wrong number of steps against a partly-migrated
        // database is how you end up with a schema that matches no version of
        // the code. Refuse unless everything is applied.
        let pending = migration::pending(&db).await?;
        if !pending.is_empty() {
            anyhow::bail!(
                "refusing to revert: {} migration(s) are still pending ({}). Run \
                 `tango-rs migrate` first so the database is at a known version.",
                pending.len(),
                pending.join(", ")
            );
        }
        let all = migration::all();
        if cmd.down as usize > all.len() {
            anyhow::bail!(
                "refusing to revert {} step(s): this build only knows about {} migration(s)",
                cmd.down,
                all.len()
            );
        }

        migration::down(&db, cmd.down).await?;
        let steps = cmd.down;
        eprintln!("[migrate] reverted {steps} migration(s)");
        return Ok(());
    }

    let pending = migration::pending(&db).await?;
    if pending.is_empty() {
        eprintln!("[migrate] already up to date");
        return Ok(());
    }

    eprintln!("[migrate] applying {} migration(s):", pending.len());
    for name in &pending {
        eprintln!("  - {name}");
    }
    migration::up(&db).await?;
    eprintln!("[migrate] done");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Load configuration
    let config = AppConfig::load()?;

    // 2. Parse CLI options using argh
    let args: cli::Args = argh::from_env();

    // 3. Migrations do not go through the harvest dispatcher: they need a
    //    database and nothing else.
    if let cli::Subcommand::Migrate(cmd) = args.subcommand {
        return run_migrate(&config, cmd).await;
    }

    // 4. Map subcommand structure to a runtime event
    let event: Event = args.subcommand.into();

    // 5. Instantiate the selected backend and dispatch the event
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
