use crate::constants::{DEFAULT_DB_HOST, DEFAULT_YTDLP};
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
/// A profile is a name for a database, resolved by convention rather than a
/// config file: `--profile staging` reads `DB_URL_STAGING`, uppercased. With no
/// profile it is the existing `DB_URL` / `DB_*` behaviour, unchanged.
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

    let db_username = std::env::var("DB_USERNAME").unwrap_or_default();
    let db_password = std::env::var("DB_PASSWORD").ok();
    let db_name = std::env::var("DB_NAME").unwrap_or_default();
    let db_host = std::env::var("DB_HOST").unwrap_or_else(|_| DEFAULT_DB_HOST.to_string());
    let db_port = std::env::var("DB_PORT")
        .ok()
        .map(|p| p.parse())
        .transpose()?;

    // Ignored when DB_URL is set: a full URL carries its own parameters.
    let db_sslmode = match std::env::var("DB_SSLMODE") {
        Ok(mode) => {
            let mode = mode.trim().to_lowercase();
            // Validated because a typo here fails as a connection error deep in
            // sqlx, where the cause is not obvious.
            const VALID: [&str; 5] = ["disable", "allow", "prefer", "require", "verify-ca"];
            anyhow::ensure!(
                VALID.contains(&mode.as_str()),
                "DB_SSLMODE={mode} is not a valid libpq sslmode. Use one of: {}",
                VALID.join(", ")
            );
            Some(mode)
        }
        Err(_) => None,
    };

    match std::env::var("DB_URL") {
        Ok(url) => Ok((url, None)),
        Err(_) => {
            anyhow::ensure!(!db_username.is_empty(), "Missing DB_USERNAME");
            anyhow::ensure!(!db_name.is_empty(), "Missing DB_NAME");
            Ok((
                build_db_url(
                    &db_username,
                    db_password.as_deref(),
                    &db_host,
                    db_port,
                    &db_name,
                    db_sslmode.as_deref(),
                ),
                None,
            ))
        }
    }
}

fn build_db_url(
    username: &str,
    password: Option<&str>,
    host: &str,
    port: Option<u16>,
    database: &str,
    sslmode: Option<&str>,
) -> String {
    let auth = match password {
        Some(password) => format!("{username}:{password}"),
        None => username.to_string(),
    };

    let host = match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };

    let mut url = format!("postgresql://{auth}@{host}/{database}");

    // Managed Postgres - Aiven, Neon, Supabase, RDS, Fly, Railway - refuses
    // plaintext connections, and the individual DB_* settings have no other way
    // to say so. Without this the only option was pasting a full DB_URL.
    if let Some(mode) = sslmode {
        url.push_str(&format!("?sslmode={mode}"));
    }

    url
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

#[cfg(test)]
mod tests {
    use super::build_db_url;

    #[test]
    fn builds_a_plain_url_from_individual_settings() {
        let url = build_db_url(
            "tango",
            Some("secret"),
            "localhost",
            Some(5432),
            "tango",
            None,
        );
        assert_eq!(url, "postgresql://tango:secret@localhost:5432/tango");
    }

    #[test]
    fn appends_sslmode_for_managed_postgres() {
        // Aiven, Neon, Supabase and RDS all refuse plaintext. Without this the
        // only way to say so was pasting a whole DB_URL.
        let url = build_db_url(
            "tango",
            Some("secret"),
            "pg.example.com",
            Some(12345),
            "tango",
            Some("require"),
        );
        assert_eq!(
            url,
            "postgresql://tango:secret@pg.example.com:12345/tango?sslmode=require"
        );
    }

    #[test]
    fn omits_the_port_when_unset() {
        let url = build_db_url("tango", Some("secret"), "localhost", None, "tango", None);
        assert_eq!(url, "postgresql://tango:secret@localhost/tango");
    }

    #[test]
    fn omits_the_password_when_unset() {
        // A URL with no password is what a trust-auth local socket wants.
        let url = build_db_url("postgres", None, "localhost", None, "tango", None);
        assert_eq!(url, "postgresql://postgres@localhost/tango");
    }
}
