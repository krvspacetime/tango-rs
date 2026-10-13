use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::pagination::PaginatedResponse;
use crate::models::playlists::{ListPlaylistsParams, Playlist, PlaylistVideo};
use crate::services::{ServiceContext, order_direction, paginated};

pub const DEFAULT_PLAYLISTS_PAGE_SIZE: u32 = 24;
pub const DEFAULT_PLAYLISTS_SORT_BY: crate::models::playlists::PlaylistsSortBy =
    crate::models::playlists::PlaylistsSortBy::PublishedAt;
pub const DEFAULT_PLAYLISTS_DESC: bool = true;

pub const DEFAULT_PLAYLIST_VIDEOS_PAGE_SIZE: u32 = 24;

pub struct PlaylistsService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> PlaylistsService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    pub async fn list(
        &self,
        params: ListPlaylistsParams,
    ) -> Result<PaginatedResponse<Playlist>, ApiError> {
        params.pagination.validate()?;

        let mut filters: Vec<String> = Vec::new();
        let mut values: Vec<sea_orm::Value> = Vec::new();

        if let Some(channel_id) = &params.channel_id {
            values.push(channel_id.clone().into());
            filters.push(format!("p.channel_id = ${}", values.len()));
        }
        let where_clause = if filters.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", filters.join(" AND "))
        };

        values.push((params.pagination.page_size() as i64).into());
        let limit_pos = values.len();
        values.push((params.pagination.offset() as i64).into());
        let offset_pos = values.len();

        let list_sql = format!(
            "SELECT {} FROM public.playlists p {where_clause} \
             ORDER BY p.{} {} NULLS LAST, p.id \
             LIMIT ${limit_pos} OFFSET ${offset_pos}",
            Playlist::COLUMNS,
            params.sort_by.as_column(),
            order_direction(params.desc),
        );
        let count_sql = format!("SELECT count(*) FROM public.playlists p {where_clause}");
        let filter_values = &values[..values.len() - 2];

        paginated(
            || async {
                let rows = self
                    .ctx
                    .db
                    .query_all_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        &list_sql,
                        values.clone(),
                    ))
                    .await?;
                rows.iter()
                    .map(Playlist::from_row)
                    .collect::<Result<Vec<_>, sea_orm::DbErr>>()
            },
            || async {
                let row = self
                    .ctx
                    .db
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        &count_sql,
                        filter_values.to_vec(),
                    ))
                    .await?;
                match row {
                    Some(row) => Ok(row.try_get("", "count")?),
                    None => Ok(0),
                }
            },
            &params.pagination,
        )
        .await
    }

    pub async fn get_by_id(&self, id: &str) -> Result<Option<Playlist>, ApiError> {
        let sql = format!(
            "SELECT {} FROM public.playlists p WHERE p.id = $1",
            Playlist::COLUMNS
        );
        let row = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                &sql,
                [id.to_string().into()],
            ))
            .await?;

        match row {
            Some(row) => Ok(Some(Playlist::from_row(&row)?)),
            None => Ok(None),
        }
    }

    /// The members of a playlist, in playlist order.
    ///
    /// Not sortable. A playlist has exactly one meaningful order - the one the
    /// uploader chose - and offering a sort here would let a caller destroy the
    /// only thing that makes this a playlist rather than a set.
    pub async fn list_videos(
        &self,
        playlist_id: &str,
        page: u32,
        page_size: u32,
    ) -> Result<PaginatedResponse<PlaylistVideo>, ApiError> {
        use crate::models::pagination::PaginationParams;

        let pagination = PaginationParams { page, page_size };
        pagination.validate()?;

        // `position` first because that is the playlist's own order, and
        // v.published_at as a tiebreak because uploads membership can have a
        // null position - synthesised by the yt-dlp path from a flat listing
        // that reported an index. Sorting on position alone would then leave
        // those rows in an arbitrary order.
        let list_sql = format!(
            "SELECT {} FROM public.playlist_videos pv \
             JOIN public.videos v ON v.id = pv.video_id \
             WHERE pv.playlist_id = $1 \
             ORDER BY pv.position ASC NULLS LAST, v.published_at DESC NULLS LAST, v.id \
             LIMIT $2 OFFSET $3",
            PlaylistVideo::COLUMNS,
        );

        paginated(
            || async {
                let rows = self
                    .ctx
                    .db
                    .query_all_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        &list_sql,
                        [
                            playlist_id.to_string().into(),
                            (pagination.page_size() as i64).into(),
                            (pagination.offset() as i64).into(),
                        ],
                    ))
                    .await?;
                rows.iter()
                    .map(PlaylistVideo::from_row)
                    .collect::<Result<Vec<_>, sea_orm::DbErr>>()
            },
            || async {
                let row = self
                    .ctx
                    .db
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "SELECT count(*) FROM public.playlist_videos WHERE playlist_id = $1",
                        [playlist_id.to_string().into()],
                    ))
                    .await?;
                match row {
                    Some(row) => Ok(row.try_get("", "count")?),
                    None => Ok(0),
                }
            },
            &pagination,
        )
        .await
    }
}
