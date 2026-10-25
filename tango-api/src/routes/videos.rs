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
        videos::{GetVideosParams, Video},
    },
    services::ServiceContext,
};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<AppState>: FromRef<S>,
{
    Router::new()
        .route("/videos", get(list_videos))
        .route("/videos/{id}", get(get_video))
}

async fn list_videos(
    State(state): State<Arc<AppState>>,
    Params(params): Params<GetVideosParams>,
) -> Result<Json<PaginatedResponse<Video>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .videos()
        .list(params.into())
        .await?;
    tracing::info!("listed {} videos", results.results.len());
    Ok(Json(results))
}

async fn get_video(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Video>, ApiError> {
    ServiceContext::new(state.pool.clone())
        .videos()
        .get_by_id(&id)
        .await?
        .map(Json)
        // 404 rather than 500: a caller asking for a video that does not exist
        // is not a server fault, and the two are not interchangeable to a
        // client retrying.
        .ok_or_else(|| ApiError::NotFound(format!("no video with id {id}")))
}
