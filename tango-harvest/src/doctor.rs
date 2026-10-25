//! `tango-rs doctor` - is this install actually working?
//!
//! Every other failure in this project has been diagnosed by reading a stack of
//! error messages and guessing which layer broke. This checks each layer in
//! turn and reports what it found, so the question has one answer instead of
//! four.
//!
//! Read-only. It never writes, and it never contacts YouTube beyond asking
//! yt-dlp for its version - a `doctor` that hangs on a rate limit is useless
//! precisely when you need it.

use std::fmt;
use std::time::Duration;

use sea_orm::{ConnectOptions, ConnectionTrait, DatabaseConnection, DbBackend, Statement};

use crate::config::AppConfig;
use crate::services::youtube::ytdlp::YtdlpBackend;
use tango_core::migration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Not broken, but worth knowing. Never fails the command.
    Warn,
    Fail,
}

impl Status {
    fn label(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Warn => "warn",
            Status::Fail => "FAIL",
        }
    }
}

pub struct Check {
    pub name: &'static str,
    pub status: Status,
    pub detail: String,
}

impl Check {
    fn new(name: &'static str, status: Status, detail: impl Into<String>) -> Self {
        Self {
            name,
            status,
            detail: detail.into(),
        }
    }
}

#[derive(Default)]
pub struct Report {
    pub checks: Vec<Check>,
}

impl Report {
    fn push(&mut self, check: Check) {
        self.checks.push(check);
    }

    /// True when something is actually broken, as opposed to merely notable.
    pub fn has_failure(&self) -> bool {
        self.checks.iter().any(|c| c.status == Status::Fail)
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = self.checks.iter().map(|c| c.name.len()).max().unwrap_or(4);
        for check in &self.checks {
            writeln!(
                f,
                "  {:<6} {:<width$}  {}",
                check.status.label(),
                check.name,
                check.detail,
                width = width
            )?;
        }
        Ok(())
    }
}

/// Runs every check that can run without a valid connection, then the rest.
///
/// The connection is attempted once and reused: three separate connection
/// attempts would produce three different error messages for one problem.
pub async fn run(config: &AppConfig) -> Report {
    let mut report = Report::default();

    // --- yt-dlp ---
    // Sixty seconds, which is generous for a process that prints a version
    // string and nothing else, and is still the right shape for this check:
    // what it costs is *launching yt-dlp*, not talking to YouTube.
    //
    // The previous budget was ten, on the reasoning that a local launch is
    // instant. It is not. `yt-dlp.exe` is a self-contained ~30MB Python
    // zipapp, and measured here `--version` took 15.2s and then 21.5s on
    // consecutive runs - so the check could not pass on this machine, and
    // `doctor` reported a working install as broken. A diagnostic that fails
    // for a reason its own subject would call slow is worse than a slow one.
    //
    // The database timeouts below are the ones that have to answer quickly,
    // because an unreachable host is the common failure there; this is not it.
    let backend = YtdlpBackend::with_timeout(
        config.yt_dlp().to_path_buf(),
        Some(std::time::Duration::from_secs(60)),
    );
    match backend.version().await {
        Ok(version) => report.push(Check::new("yt-dlp", Status::Ok, version)),
        Err(e) => {
            // A missing executable resolves to the default path rather than
            // erroring at config load, so this is where it surfaces.
            report.push(Check::new(
                "yt-dlp",
                Status::Fail,
                format!("{e:#} (looked at {})", config.yt_dlp().display()),
            ));
        }
    }

    // --- API key ---
    // Only a warning: the yt-dlp backend does not need one, and demanding it
    // would make `doctor` fail on a perfectly working install.
    report.push(if config.youtube_api_key_present() {
        Check::new("api key", Status::Ok, "set")
    } else {
        Check::new(
            "api key",
            Status::Warn,
            "not set - only needed for --backend v3",
        )
    });

    // --- database ---
    // Two layers of timeout, because they answer different questions. The
    // connect timeouts decide how fast an *unreachable* database is reported;
    // PROBE_TIMEOUT is only the backstop for a database that connects and then
    // stops answering.
    let database_probe = async {
        // sea-orm leaves its pool timeouts unset, so sqlx retries for its own
        // default - around half a minute - and a refused connection surfaces as
        // a generic timeout instead of the reason.
        let mut options = ConnectOptions::new(config.postgres_connection_string().to_string());
        options.connect_timeout(CONNECT_TIMEOUT);
        options.acquire_timeout(CONNECT_TIMEOUT);

        match sea_orm::Database::connect(options).await {
            Ok(db) => {
                report.push(Check::new("database", Status::Ok, "connected"));
                check_schema(&db, &mut report).await;
                check_data(&db, &mut report).await;
                check_search(&db, &mut report).await;
            }
            Err(e) => {
                report.push(Check::new(
                    "database",
                    Status::Fail,
                    // The full URL would print the password.
                    format!("{e}"),
                ));
            }
        }
    };

    // Any checks that completed before the deadline are kept: "connected, then
    // nothing came back from the schema query" narrows the fault further than a
    // bare timeout would.
    if tokio::time::timeout(PROBE_TIMEOUT, database_probe)
        .await
        .is_err()
    {
        report.push(Check::new(
            "db probe",
            Status::Fail,
            format!("no answer within {}s", PROBE_TIMEOUT.as_secs()),
        ));
    }

    report
}

/// Whether pending migrations mean the schema is behind the code.
async fn check_schema(db: &DatabaseConnection, report: &mut Report) {
    let defined = migration::all().len();
    match migration::pending(db).await {
        Ok(pending) if pending.is_empty() => report.push(Check::new(
            "schema",
            Status::Ok,
            format!("{defined} migrations applied"),
        )),
        Ok(pending) => report.push(Check::new(
            "schema",
            Status::Fail,
            format!(
                "{} migration(s) pending: {}. Run `tango-rs migrate`.",
                pending.len(),
                pending.join(", ")
            ),
        )),
        Err(e) => report.push(Check::new(
            "schema",
            Status::Fail,
            format!("could not read migration state: {e}"),
        )),
    }
}

async fn check_data(db: &DatabaseConnection, report: &mut Report) {
    // A read-only, fixed query. Selecting a constant rather than counting rows
    // keeps this cheap and works even on an empty database.
    let sql = r#"
        SELECT
          (SELECT count(*) FROM videos)    AS videos,
          (SELECT count(*) FROM playlists) AS playlists,
          (SELECT count(*) FROM channels)  AS channels,
          (SELECT count(*) FROM videos WHERE duration_seconds IS NULL) AS missing_duration
    "#;

    let statement = Statement::from_string(DbBackend::Postgres, sql.to_string());
    match db.query_one_raw(statement).await {
        Ok(Some(row)) => {
            let videos: i64 = row.try_get("", "videos").unwrap_or(0);
            let playlists: i64 = row.try_get("", "playlists").unwrap_or(0);
            let channels: i64 = row.try_get("", "channels").unwrap_or(0);
            let missing: i64 = row.try_get("", "missing_duration").unwrap_or(0);

            if videos == 0 {
                report.push(Check::new(
                    "data",
                    Status::Warn,
                    "database is empty - run a harvest",
                ));
            } else {
                let mut detail =
                    format!("{videos} videos, {playlists} playlists, {channels} channels");
                if missing > 0 {
                    detail.push_str(&format!("; {missing} without a duration"));
                }
                report.push(Check::new("data", Status::Ok, detail));
            }
        }
        Ok(None) => report.push(Check::new("data", Status::Warn, "no rows returned")),
        Err(e) => report.push(Check::new("data", Status::Fail, format!("{e}"))),
    }
}

/// Whether search is usable.
///
/// Distinct from the schema check because the search function arrived in a later
/// migration than the tables, and a database migrated before it has every table
/// and still cannot search.
async fn check_search(db: &DatabaseConnection, report: &mut Report) {
    let sql = "SELECT count(*) FROM public.search_content('tango', page_size := 1)";
    let statement = Statement::from_string(DbBackend::Postgres, sql.to_string());
    match db.query_all_raw(statement).await {
        Ok(_) => report.push(Check::new(
            "search",
            Status::Ok,
            "search_content is callable",
        )),
        Err(e) => {
            let detail = format!("{e}");
            if detail.contains("does not exist") {
                report.push(Check::new(
                    "search",
                    Status::Fail,
                    format!("{detail}. Run `tango-rs migrate`."),
                ));
            } else {
                report.push(Check::new("search", Status::Fail, detail));
            }
        }
    }
}

/// Backstop for the whole database section, behind the connect timeouts.
///
/// Not what makes a broken database report quickly - that is
/// [`CONNECT_TIMEOUT`], which answers an unreachable host in seconds. This only
/// catches a database that accepts the connection and then stops answering, so
/// it is set well above what three simple queries need. Finite is the point: a
/// query with no bound is how a diagnostic ends up being the thing that hangs.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long to wait for the connection itself before declaring the database
/// unreachable. This is the one that has to be short, because it is what the
/// common "nothing is listening on that port" case actually waits on.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
mod tests {
    use super::*;

    fn report_of(statuses: &[Status]) -> Report {
        Report {
            checks: statuses
                .iter()
                .enumerate()
                .map(|(i, status)| Check::new("check", *status, i.to_string()))
                .collect(),
        }
    }

    #[test]
    fn warnings_alone_are_not_a_failure() {
        // A yt-dlp-only install has no API key. Failing there would make doctor
        // useless for exactly the setup it should reassure.
        assert!(!report_of(&[Status::Ok, Status::Warn, Status::Ok]).has_failure());
    }

    #[test]
    fn any_failure_fails_the_command() {
        assert!(report_of(&[Status::Ok, Status::Fail, Status::Warn]).has_failure());
    }

    #[test]
    fn a_clean_report_passes() {
        assert!(!report_of(&[Status::Ok; 3]).has_failure());
    }

    #[test]
    fn output_lines_up_the_names() {
        let rendered = report_of(&[Status::Ok, Status::Fail]).to_string();
        assert!(rendered.contains("ok"));
        assert!(rendered.contains("FAIL"));
        // Every check on its own line, so output stays greppable.
        assert_eq!(rendered.lines().count(), 2);
    }
}
