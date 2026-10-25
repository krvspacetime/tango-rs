use axum::{
    Json, Router,
    extract::{FromRef, Path, State},
    routing::get,
};
use std::sync::Arc;

use crate::{
    AppState,
    errors::ApiError,
    extract::Params,
    models::{
        pagination::PaginatedResponse,
        playlists::{GetPlaylistsParams, Playlist, PlaylistVideo},
    },
    services::ServiceContext,
};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<AppState>: FromRef<S>,
{
    Router::new()
        .route("/playlists", get(list_playlists))
        .route("/playlists/{id}", get(get_playlist))
        .route("/playlists/{id}/videos", get(list_playlist_videos))
}

async fn list_playlists(
    State(state): State<Arc<AppState>>,
    Params(params): Params<GetPlaylistsParams>,
) -> Result<Json<PaginatedResponse<Playlist>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .playlists()
        .list(params.into())
        .await?;
    Ok(Json(results))
}

async fn get_playlist(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Playlist>, ApiError> {
    ServiceContext::new(state.pool.clone())
        .playlists()
        .get_by_id(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("no playlist with id {id}")))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PageParams {
    page: Option<u32>,
    page_size: Option<u32>,
}

async fn list_playlist_videos(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Params(params): Params<PageParams>,
) -> Result<Json<PaginatedResponse<PlaylistVideo>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .playlists()
        .list_videos(
            &id,
            params.page.unwrap_or(1),
            params
                .page_size
                .unwrap_or(crate::services::playlists::DEFAULT_PLAYLIST_VIDEOS_PAGE_SIZE),
        )
        .await?;
    Ok(Json(results))
}
