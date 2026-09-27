use crate::constants::{DEFAULT_DB_HOST, DEFAULT_YTDLP};
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

/// Assembled from `DB_URL` or from the individual `DB_*` settings. Only the
/// finished URL is needed downstream, so the individual parts are not exposed.
pub struct AppConfig {
    db_url: String,
    yt_dlp: PathBuf,
    youtube_api_key: Option<String>,
}

impl AppConfig {
    pub fn load() -> Result<Self> {
        let _ = dotenvy::dotenv();

        let db_username = std::env::var("DB_USERNAME").unwrap_or_default();
        let db_password = std::env::var("DB_PASSWORD").ok();
        let db_name = std::env::var("DB_NAME").unwrap_or_default();
        let db_host = std::env::var("DB_HOST").unwrap_or_else(|_| DEFAULT_DB_HOST.to_string());
        let db_port = std::env::var("DB_PORT")
            .ok()
            .map(|p| p.parse())
            .transpose()?;

        let db_url = match std::env::var("DB_URL") {
            Ok(url) => url,
            Err(_) => {
                if db_username.is_empty() {
                    return Err(anyhow!("Missing DB_USERNAME"));
                }

                if db_name.is_empty() {
                    return Err(anyhow!("Missing DB_NAME"));
                }

                build_db_url(
                    &db_username,
                    db_password.as_deref(),
                    &db_host,
                    db_port,
                    &db_name,
                )
            }
        };

        Ok(Self {
            db_url,
            yt_dlp: resolve_ytdlp().unwrap_or_else(|_| PathBuf::from(DEFAULT_YTDLP)),
            youtube_api_key: std::env::var("YOUTUBE_API_KEY")
                .ok()
                .map(|k| k.trim().to_string())
                .filter(|k| !k.is_empty()),
        })
    }

    /// The Data API v3 key, or a message saying how to set one.
    ///
    /// Called only when the v3 backend is selected, so a yt-dlp-only setup
    /// never needs a key.
    pub fn require_youtube_api_key(&self) -> anyhow::Result<&str> {
        self.youtube_api_key.as_deref().ok_or_else(|| {
            anyhow::anyhow!(
                "--backend v3 needs a YouTube Data API key. Set YOUTUBE_API_KEY in .env, \
                 or use --backend ytdlp."
            )
        })
    }

    pub fn postgres_connection_string(&self) -> &str {
        &self.db_url
    }

    pub fn yt_dlp(&self) -> &Path {
        &self.yt_dlp
    }
}

fn build_db_url(
    username: &str,
    password: Option<&str>,
    host: &str,
    port: Option<u16>,
    database: &str,
) -> String {
    let auth = match password {
        Some(password) => format!("{username}:{password}"),
        None => username.to_string(),
    };

    let host = match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };

    format!("postgresql://{auth}@{host}/{database}")
}

fn resolve_ytdlp() -> Result<PathBuf> {
    let path =
        PathBuf::from(std::env::var("YTDLP_PATH").unwrap_or_else(|_| DEFAULT_YTDLP.to_string()));

    let resolved = if path.is_absolute() {
        path
    } else {
        std::env::current_dir()?.join(path)
    };

    anyhow::ensure!(
        resolved.exists(),
        "yt-dlp not found at: {}",
        resolved.display()
    );

    Ok(resolved)
}
