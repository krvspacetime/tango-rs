use std::env;

use tango_core::config::DbConfig;

/// Configuration, read from the same environment the CLI reads.
///
/// The database half is `tango_core::config::DbConfig`, shared with the
/// harvester and with any downstream project. This type adds only what a server
/// needs on top: where to listen.
///
/// `TANGO_PROFILE` selects a database by name, the same convention the CLI's
/// `--profile` uses: it reads `DB_URL_<PROFILE>`. A server has no command line
/// worth parsing for this, so it is an environment variable here. Point the
/// API at a different database than the CLI by setting one and not the other -
/// worth knowing when the two are pointed at staging and dev respectively.
pub struct Config {
    db: DbConfig,
    host: String,
    port: u16,
}

impl Config {
    pub fn load() -> Self {
        let db = DbConfig::from_env_var("TANGO_PROFILE").unwrap_or_else(|e| panic!("{e}"));

        Self {
            db,
            host: optional("HOST", "127.0.0.1"),
            port: optional("PORT", "3000")
                .parse::<u16>()
                .expect("PORT must be a valid number"),
        }
    }

    pub fn server_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    pub fn db_url(&self) -> &str {
        self.db.postgres_connection_string()
    }

    pub fn profile_name(&self) -> Option<&str> {
        self.db.profile_name()
    }
}

fn optional(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

/// Loads the first `.env` found walking up from the working directory.
///
/// The walk itself lives in `tango-core`, so the CLI, the API and a downstream
/// server cannot drift to three definitions of where configuration lives. This
/// wrapper only adds the log line a server wants at startup.
pub fn load_env() {
    if let Some(path) = tango_core::config::load_env() {
        eprintln!("[config] loaded {}", path.display());
    }
}
