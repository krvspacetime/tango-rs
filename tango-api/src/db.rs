use sea_orm::{ConnectOptions, Database, DatabaseConnection};

use crate::config::Config;

/// Opens the pool against the database the CLI writes.
///
/// The connect and acquire timeouts are deliberate. Left unset, sqlx retries for
/// roughly half a minute, so a database that is down turns every request into a
/// 30-second hang instead of a prompt error. The CLI's `doctor` uses the same
/// bounds for the same reason.
pub async fn connect(config: &Config) -> Result<DatabaseConnection, sea_orm::DbErr> {
    let mut options = ConnectOptions::new(config.db_url().to_string());
    options
        .connect_timeout(std::time::Duration::from_secs(5))
        .acquire_timeout(std::time::Duration::from_secs(5))
        // The pool is shared by every handler, and the 100-connection default
        // would open far more than anything here needs. Against a managed
        // instance that is a cost rather than a kindness.
        .max_connections(10);

    Database::connect(options).await
}
