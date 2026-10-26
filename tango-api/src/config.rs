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
    /// Reads the environment, and panics if it is not usable.
    ///
    /// For a binary this is the right failure: there is nothing to do without a
    /// database, and the message is the one to print. A *library* caller - a
    /// project that already has a server of its own - should use
    /// [`Config::try_load`] and report the failure its own way, because a panic
    /// is not an error a caller can handle.
    pub fn load() -> Self {
        Self::try_load().unwrap_or_else(|e| panic!("{e}"))
    }

    /// The fallible form of [`Config::load`].
    pub fn try_load() -> anyhow::Result<Self> {
        let db = DbConfig::from_env_var("TANGO_PROFILE")?;
        let host = optional("HOST", "127.0.0.1");
        let port = port_from_env()?;

        Ok(Self { db, host, port })
    }

    /// A database resolved by the caller, with the listen address from
    /// `HOST`/`PORT`.
    ///
    /// This is the seam for a project whose configuration does not live in the
    /// environment: take the connection string from wherever it does come from,
    /// wrap it with [`tango_core::config::DbConfig::from_url`], and let this
    /// fill in the rest the way the stock binary would. The alternative -
    /// building `ConnectOptions` by hand to keep the URL out of the environment
    /// - means re-deriving the pool size and the two timeouts that
    /// [`crate::db::connect`] exists to own, and inheriting none of the fixes
    /// they get.
    pub fn with_db(db: DbConfig) -> anyhow::Result<Self> {
        Ok(Self {
            db,
            host: optional("HOST", "127.0.0.1"),
            port: port_from_env()?,
        })
    }

    /// Both halves supplied: nothing is read from the environment.
    ///
    /// For a server that takes its port from its own flags or its own file. Much
    /// like [`tango_core::config::DbConfig::from_url`], this cannot fail - there
    /// is nothing left to look up.
    pub fn new(db: DbConfig, host: impl Into<String>, port: u16) -> Self {
        Self {
            db,
            host: host.into(),
            port,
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

/// `PORT`, defaulted, with a message that names the value rather than a line
/// number in a panic.
fn port_from_env() -> anyhow::Result<u16> {
    parse_port(&optional("PORT", "3000"))
}

fn parse_port(raw: &str) -> anyhow::Result<u16> {
    raw.parse::<u16>()
        .map_err(|_| anyhow::anyhow!("PORT must be a number between 0 and 65535, not {raw:?}"))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The whole point of `new` and `with_db`: a caller that already knows the
    /// URL does not have to put it in the environment to use the stock pool.
    #[test]
    fn a_caller_supplied_database_needs_no_environment() {
        let config = Config::new(
            DbConfig::from_url("postgres://example.invalid/db"),
            "0.0.0.0",
            8080,
        );

        assert_eq!(config.db_url(), "postgres://example.invalid/db");
        assert_eq!(config.server_addr(), "0.0.0.0:8080");
        // No profile: nothing selected this database by name.
        assert_eq!(config.profile_name(), None);
    }

    #[test]
    fn a_bad_port_names_the_value() {
        assert_eq!(parse_port("3000").unwrap(), 3000);

        let err = parse_port("port").unwrap_err().to_string();
        assert!(
            err.contains("\"port\""),
            "the message should quote the value: {err}"
        );
    }
}
