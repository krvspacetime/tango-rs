use axum::{
    Json, Router,
    extract::{Path, State},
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
        transcripts::{TranscriptCue, TranscriptParams, TranscriptSource},
    },
    services::{ServiceContext, search::SearchResponse},
};

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/search", get(search))
        .route("/transcripts/search", get(search_transcripts))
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
async fn get_transcript(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Params(params): Params<TranscriptSelector>,
) -> Result<Json<crate::models::transcripts::TranscriptDocument>, ApiError> {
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
