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
        chapters::ChapterList,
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
        .route("/videos/{id}/chapters", get(get_chapters))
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

/// Every stored chapter of one video, in playback order.
///
/// Three answers are kept distinct: 404 for a video that is not in the corpus,
/// 404 for a video whose chapters have never been checked (`pending`), and 200
/// with an empty list for one that was checked and has none. A `failed` status
/// is a 200 with the status and an empty list: the caller needs to see that the
/// attempt happened rather than a 404 that looks like a missing video.
async fn get_chapters(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<ChapterList>, ApiError> {
    let service = ServiceContext::new(state.pool.clone());

    match service.chapters().for_video(&id).await? {
        None => Err(ApiError::NotFound(format!("no video with id {id}"))),
        Some(list) if list.status == "pending" => Err(ApiError::NotFound(format!(
            "no chapters stored for {id}; run `tango-rs chapters --id {id}` first"
        ))),
        Some(list) => Ok(Json(list)),
    }
}
