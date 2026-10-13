use std::env;

/// Configuration, read from the same environment the CLI reads.
///
/// The point of not depending on a hosted Postgres is that there is one set of
/// credentials: whatever the CLI wrote with, this reads back. `DB_URL` wins,
/// and the individual `DB_*` settings are assembled exactly as `tango-rs`
/// assembles them, including `DB_SSLMODE` for managed providers that refuse
/// plaintext.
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

    // `DB_URL` wins over the individual settings, exactly as the CLI does: a
    // full URL carries its own parameters, and re-deriving one from parts can
    // only lose something. This branch was dropped when profiles were added,
    // which is why a `.env` that sets `DB_URL` and nothing else was rejected
    // for a missing `DB_USERNAME` while its value sat right there.
    match env::var("DB_URL") {
        Ok(url) if !url.trim().is_empty() => (url, None),
        _ => (build_db_url(), None),
    }
}

fn build_db_url() -> String {
    let username = required("DB_USERNAME");
    let name = required("DB_NAME");
    let host = optional("DB_HOST", "localhost");

    let auth = match env::var("DB_PASSWORD") {
        Ok(password) => format!("{username}:{password}"),
        Err(_) => username,
    };
    let host = match env::var("DB_PORT") {
        Ok(port) => format!("{host}:{port}"),
        Err(_) => host,
    };

    let mut url = format!("postgresql://{auth}@{host}/{name}");

    // Aiven, Neon, Supabase, RDS, Fly: all refuse plaintext, and the individual
    // settings have no other way to say so.
    if let Ok(mode) = env::var("DB_SSLMODE") {
        let mode = mode.trim().to_lowercase();
        const VALID: [&str; 5] = ["disable", "allow", "prefer", "require", "verify-ca"];
        // Validated here rather than failing deep in sqlx, where the cause is
        // not obvious.
        assert!(
            VALID.contains(&mode.as_str()),
            "DB_SSLMODE={mode} is not a valid libpq sslmode. Use one of: {}",
            VALID.join(", ")
        );
        url.push_str(&format!("?sslmode={mode}"));
    }

    url
}

fn required(key: &str) -> String {
    env::var(key).unwrap_or_else(|_| panic!("{key} must be set, or set DB_URL instead"))
}

fn optional(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}
