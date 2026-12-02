pub mod channels;
pub mod chapters;
pub mod playlists;
pub mod search;
pub mod transcripts;
pub mod videos;

use sea_orm::DatabaseConnection;

use crate::errors::ApiError;
use crate::models::pagination::{PaginatedResponse, PaginationParams};

/// A service holds the pool and nothing else.
///
/// A single shared pool rather than a connection per request: opening one per
/// request is the thing that exhausts a managed instance's connection limit.
pub struct ServiceContext {
    pub db: DatabaseConnection,
}

impl ServiceContext {
    pub fn new(db: DatabaseConnection) -> Self {
        Self { db }
    }

    pub fn videos(&self) -> videos::VideosService<'_> {
        videos::VideosService::new(self)
    }

    pub fn channels(&self) -> channels::ChannelsService<'_> {
        channels::ChannelsService::new(self)
    }

    pub fn chapters(&self) -> chapters::ChaptersService<'_> {
        chapters::ChaptersService::new(self)
    }

    pub fn playlists(&self) -> playlists::PlaylistsService<'_> {
        playlists::PlaylistsService::new(self)
    }

    pub fn search(&self) -> search::SearchService<'_> {
        search::SearchService::new(self)
    }

    pub fn transcripts(&self) -> transcripts::TranscriptsService<'_> {
        transcripts::TranscriptsService::new(self)
    }
}

/// Runs the page and the count together, because a client that has to wait for
/// two round trips to render one page is a client that will ask for less.
///
/// The count is not derived from the page: a caller needs the true total to
/// render a pager, and the page may be empty while the total is not.
///
/// The closures speak the error their calls produce rather than `ApiError`, so
/// a `row.try_get` or a shared `tango-core` call propagates without a
/// conversion at every call site: `DbErr` for a service reading rows directly,
/// `anyhow::Error` for one going through the shared layer, which is why `E` is
/// generic. The conversion happens once, here.
///
/// The count comes back as `i64`, not `u64`, and that is not a style choice:
/// `count(*)` returns `bigint`, and sqlx-postgres has no `u64` codec, so
/// asking for one fails at runtime with "Type Error: u64 unsupported by
/// sqlx-postgres" and every list endpoint returns 500.
pub async fn paginated<T, F, G, Fut, GFut, E>(
    rows: F,
    count: G,
    pagination: &PaginationParams,
) -> Result<PaginatedResponse<T>, ApiError>
where
    E: Into<ApiError>,
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<Vec<T>, E>>,
    G: FnOnce() -> GFut,
    GFut: Future<Output = Result<i64, E>>,
{
    let (rows, count) = tokio::join!(rows(), count());
    // count(*) is a bigint, so it cannot be negative; the cast is total.
    let total: u64 = count.map_err(Into::into)?.max(0) as u64;
    Ok(PaginatedResponse::new(
        rows.map_err(Into::into)?,
        total,
        pagination,
    ))
}

/// Builds an `ORDER BY` from a whitelisted column name.
///
/// The column is never taken from the request: `as_order_by` on a closed enum
/// is what makes that safe, and this function only adds a direction.
pub fn order_direction(desc: bool) -> &'static str {
    if desc { "DESC" } else { "ASC" }
}
