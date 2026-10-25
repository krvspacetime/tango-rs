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
        channels::{Channel, GetChannelsParams},
        pagination::PaginatedResponse,
    },
    services::{ServiceContext, channels::ChannelStats},
};

pub fn router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    Arc<AppState>: FromRef<S>,
{
    Router::new()
        .route("/channels", get(list_channels))
        .route("/channels/{id}", get(get_channel))
        .route("/channels/{id}/stats", get(get_channel_stats))
}

async fn list_channels(
    State(state): State<Arc<AppState>>,
    Params(params): Params<GetChannelsParams>,
) -> Result<Json<PaginatedResponse<Channel>>, ApiError> {
    let results = ServiceContext::new(state.pool.clone())
        .channels()
        .list(params.into())
        .await?;
    Ok(Json(results))
}

/// Accepts a `UC...` id or an `@handle`, because a caller holding one should
/// not have to know the other is the join key.
async fn get_channel(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Channel>, ApiError> {
    ServiceContext::new(state.pool.clone())
        .channels()
        .get(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("no channel {id}")))
}

async fn get_channel_stats(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<ChannelStats>, ApiError> {
    ServiceContext::new(state.pool.clone())
        .channels()
        .stats(&id)
        .await?
        .map(Json)
        .ok_or_else(|| ApiError::NotFound(format!("no channel {id}")))
}
