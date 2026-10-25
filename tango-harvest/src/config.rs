use crate::constants::DEFAULT_YTDLP;
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};
use tango_core::config::DbConfig;

/// The harvester's configuration: the database it writes to, plus the two
/// settings only a harvest needs.
///
/// The database half is [`DbConfig`] from `tango-core`, because the API and a
/// downstream project resolve exactly the same `.env` and profile. Keeping the
/// yt-dlp path and the Data API key here is what lets `tango-api` depend on
/// `tango-core` without pulling in a harvester.
pub struct AppConfig {
    db: DbConfig,
    yt_dlp: PathBuf,
    youtube_api_key: Option<String>,
}

impl AppConfig {
    /// `profile` selects a database by name; see [`DbConfig::load`].
    pub fn load(profile: Option<&str>) -> Result<Self> {
        let db = DbConfig::load(profile)?;

        Ok(Self {
            db,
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
            anyhow!(
                "--backend v3 needs a YouTube Data API key. Set YOUTUBE_API_KEY in .env, \
                 or use --backend ytdlp."
            )
        })
    }

    pub fn postgres_connection_string(&self) -> &str {
        self.db.postgres_connection_string()
    }

    /// The profile in use, for the startup line. None is the default database.
    pub fn profile_name(&self) -> Option<&str> {
        self.db.profile_name()
    }

    pub fn yt_dlp(&self) -> &Path {
        &self.yt_dlp
    }

    /// Whether an API key is configured, without the error path that
    /// `require_youtube_api_key` would force a caller to handle.
    pub fn youtube_api_key_present(&self) -> bool {
        self.youtube_api_key.is_some()
    }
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
