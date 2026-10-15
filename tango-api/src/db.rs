use sea_orm::{ConnectOptions, Database, DatabaseConnection};

use crate::config::Config;

/// Opens the pool against the database the CLI writes.
///
/// The connect and acquire timeouts are deliberate. Left unset, sqlx retries for
/// roughly half a minute, so a database that is down turns every request into a
/// 30-second hang instead of a prompt error. The CLI's `doctor` uses the same
/// bounds for the same reason.
///
/// Fifteen seconds rather than five, because the instance this talks to is a
/// long way away and its link stalls: measured over twenty TCP connects the
/// median was 83ms, and the slowest was 2.9s. A five-second budget turns an
/// occasional spike into a refused startup. The database being genuinely gone
/// still reports promptly, because a refused connection is immediate and does
/// not wait out a timeout.
pub async fn connect(config: &Config) -> Result<DatabaseConnection, sea_orm::DbErr> {
    let mut options = ConnectOptions::new(config.db_url().to_string());
    options
        .connect_timeout(std::time::Duration::from_secs(15))
        .acquire_timeout(std::time::Duration::from_secs(15))
        // The pool is shared by every handler, and the 100-connection default
        // would open far more than anything here needs. Against a managed
        // instance that is a cost rather than a kindness - and this one has a
        // `max_connections` of 20, so a hundred idle connections would not be
        // a cost at all, it would be an outage.
        .max_connections(10);

    Database::connect(options).await
}
