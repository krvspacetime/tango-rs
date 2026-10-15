use crate::constants::DEFAULT_YTDLP;
use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

/// Assembled from `DB_URL` or from the individual `DB_*` settings. Only the
/// finished URL is needed downstream, so the individual parts are not exposed.
pub struct AppConfig {
    db_url: String,
    /// The profile the URL came from, for logging. None means the default.
    profile: Option<String>,
    yt_dlp: PathBuf,
    youtube_api_key: Option<String>,
}

impl AppConfig {
    /// `profile` selects a database by name; see [`resolve_db_url`].
    pub fn load(profile: Option<&str>) -> Result<Self> {
        load_env();

        let (db_url, profile) = resolve_db_url(profile)?;

        Ok(Self {
            db_url,
            profile,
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

    /// The profile in use, for the startup line. None is the default database.
    pub fn profile_name(&self) -> Option<&str> {
        self.profile.as_deref()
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

/// Loads the first `.env` found walking up from the working directory.
///
/// `dotenvy::dotenv()` reads only the current directory. That is enough when
/// the binary runs from the project root, which is the documented way to run
/// it, but not from a subdirectory - and `tango-api/` lives in one and shares
/// this file. So both walk up, and one `.env` configures both.
/// The first `.env` at or above the working directory, if there is one.
///
/// Public because `bootstrap` needs to know whether the file exists before it
/// decides to write one, and walking up twice would be two definitions of
/// where configuration lives.
pub fn env_file() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let path = dir.join(".env");
        if path.is_file() {
            return Some(path);
        }
        dir = dir.parent()?.to_path_buf();
    }
}

/// Loads the first `.env` found walking up from the working directory.
///
/// `dotenvy::dotenv()` reads only the current directory. That is enough when the
/// binary runs from the project root, which is the documented way to run
/// it, but not from a subdirectory - and `tango-api/` lives in one and shares
/// this file. So both walk up, and one `.env` configures both.
fn load_env() {
    match env_file() {
        Some(path) => {
            let _ = dotenvy::from_path(&path);
        }
        // Nothing found. Not an error on its own: every setting can also come
        // from the real environment, and the error that follows is about a
        // missing DB_URL, which is more useful than "no .env here".
        None => {
            let _ = dotenvy::dotenv();
        }
    }
}

/// Resolves the connection string, and which profile it came from.
///
/// `DB_URL`, and nothing else. A profile is a name for a database resolved by
/// convention rather than a config file: `--profile staging` reads
/// `DB_URL_STAGING`, uppercased.
///
/// A convention rather than a `tango-rs.yaml` on purpose. The only thing that
/// differs between environments is the connection string, so a config file
/// would hold a list of environment-variable names - which is what this is,
/// without a file to keep in sync. If profiles ever need more than a URL (a
/// table prefix, say), that is when a file starts earning its place.
///
/// Deliberately *not* a push mechanism. A profile here chooses which database a
/// command talks to; it does not copy anything between them. To put data in a
/// second environment, harvest once and point the same code at it - or use
/// `pg_dump`, which is the right tool and needs nothing from this project.
///
/// The individual `DB_USERNAME` / `DB_PASSWORD` / `DB_HOST` / `DB_NAME` /
/// `DB_PORT` / `DB_SSLMODE` settings are gone. They assembled a URL out of parts
/// that a managed provider - which is what most people here are using - cannot
/// be configured with, because it needs `?sslmode=require` on the end and there
/// was nowhere to put it except the URL itself. Two ways to say the same thing
/// meant two things to document, and a URL is what every provider hands you.
fn resolve_db_url(profile: Option<&str>) -> Result<(String, Option<String>)> {
    if let Some(name) = profile {
        let key = format!("DB_URL_{}", name.to_uppercase().replace('-', "_"));
        return match std::env::var(&key) {
            Ok(url) if !url.trim().is_empty() => Ok((url, Some(name.to_string()))),
            _ => Err(anyhow!(
                "profile {name:?} needs {key} in the environment. \
                 A profile is a name for a database: set {key} to its connection string, \
                 or drop --profile to use DB_URL."
            )),
        };
    }

    match std::env::var("DB_URL") {
        Ok(url) if !url.trim().is_empty() => Ok((url, None)),
        // Named as one setting, because that is what is missing. Listing the
        // five that used to work would be telling someone to set things that no
        // longer do anything.
        _ => Err(anyhow!(
            "DB_URL is not set. It is the whole connection string, e.g. \
             postgresql://user:password@host:5432/database?sslmode=require — \
             which is what your provider gives you."
        )),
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
