use std::env;

/// Configuration, read from the same environment the CLI reads.
///
/// The point of not depending on a hosted Postgres is that there is one set of
/// credentials: whatever the CLI wrote with, this reads back. Both now take a
/// single setting, `DB_URL` — the CLI assembles no URL from parts any more, and
/// neither does this.
///
/// `TANGO_PROFILE` selects a database by name, the same convention the CLI's
/// `--profile` uses: it reads `DB_URL_<PROFILE>`. A server has no command line
/// worth parsing for this, so it is an environment variable here. Point the
/// API at a different database than the CLI by setting one and not the other -
/// worth knowing when the two are pointed at staging and dev respectively.
pub struct Config {
    db_url: String,
    profile: Option<String>,
    host: String,
    port: u16,
}

impl Config {
    pub fn load() -> Self {
        let (db_url, profile) = resolve_db_url();

        Self {
            db_url,
            profile,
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
        &self.db_url
    }

    pub fn profile_name(&self) -> Option<&str> {
        self.profile.as_deref()
    }
}

/// The profile name from `TANGO_PROFILE`, or the default database.
///
/// Panics rather than returning an error because `load` has no error path and
/// this is startup: a server that binds a port with no database is worse than
/// one that says which variable is missing and exits.
fn resolve_db_url() -> (String, Option<String>) {
    if let Ok(name) = env::var("TANGO_PROFILE") {
        let name = name.trim().to_string();
        if !name.is_empty() {
            let key = format!("DB_URL_{}", name.to_uppercase().replace('-', "_"));
            return match env::var(&key) {
                Ok(url) if !url.trim().is_empty() => (url, Some(name)),
                _ => panic!(
                    "TANGO_PROFILE={name} needs {key} in the environment. \
                     A profile is a name for a database: set {key} to its connection \
                     string, or drop TANGO_PROFILE to use DB_URL."
                ),
            };
        }
    }

    match env::var("DB_URL") {
        Ok(url) if !url.trim().is_empty() => (url, None),
        _ => panic!(
            "DB_URL is not set. It is the whole connection string, e.g. \
             postgresql://user:password@host:5432/database?sslmode=require — \
             which is what your provider gives you."
        ),
    }
}

fn optional(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}
