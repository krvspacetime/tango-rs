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
        search::SearchParams,
        transcripts::{
            ListTranscriptParams, TranscriptCue, TranscriptDocument, TranscriptMoment,
            TranscriptParams, TranscriptSource,
        },
    },
    services::{ServiceContext, search::SearchResponse},
};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<AppState>: FromRef<S>,
{
    Router::new()
        .route("/search", get(search))
        .route("/transcripts/search", get(search_transcripts))
        .route(
            "/transcripts/search/video/{id}",
            get(search_video_transcript),
        )
        .route("/videos/{id}/transcript", get(get_transcript))
}

async fn search(
    State(state): State<Arc<AppState>>,
    Params(params): Params<SearchParams>,
) -> Result<Json<SearchResponse>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .search()
        .list(params.into_list()?)
        .await?;
    tracing::info!("search returned {} results", results.results.len());
    Ok(Json(results))
}

/// Cue-level search: one row per matching cue, with a position to seek to.
async fn search_transcripts(
    State(state): State<Arc<AppState>>,
    Params(params): Params<TranscriptParams>,
) -> Result<Json<PaginatedResponse<TranscriptCue>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .transcripts()
        .search(params.into())
        .await?;
    Ok(Json(results))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TranscriptSelector {
    lang: Option<String>,
    source: Option<TranscriptSource>,
}

/// The whole transcript of one video, as prose rather than cues.
/// Every match in one video, for the "N more matches in this video" row below a
/// search result. Not paginated - one video's matching cues, each carrying the
/// moment it belongs to.
async fn search_video_transcript(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Params(params): Params<TranscriptParams>,
) -> Result<Json<Vec<TranscriptMoment>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .transcripts()
        .video(&id, ListTranscriptParams::from(params))
        .await?;
    Ok(Json(results))
}

async fn get_transcript(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Params(params): Params<TranscriptSelector>,
) -> Result<Json<TranscriptDocument>, ApiError> {
    ServiceContext::new(state.pool.clone())
        .transcripts()
        .document(
            &id,
            params.lang.as_deref(),
            params.source.map(|s| s.as_str()),
        )
        .await?
        .map(Json)
        .ok_or_else(|| {
            ApiError::NotFound(format!(
                "no stored transcript for {id}; run `tango-rs transcript` first"
            ))
        })
}
