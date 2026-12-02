use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::channels::{Channel, ListChannelsParams};
use crate::models::pagination::PaginatedResponse;
use crate::services::{ServiceContext, order_direction, paginated};

pub const DEFAULT_CHANNELS_PAGE_SIZE: u32 = 24;
pub const DEFAULT_CHANNELS_SORT_BY: crate::models::channels::ChannelSortBy =
    crate::models::channels::ChannelSortBy::SubscriberCount;
pub const DEFAULT_CHANNELS_DESC: bool = true;

pub struct ChannelsService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> ChannelsService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    pub async fn list(
        &self,
        params: ListChannelsParams,
    ) -> Result<PaginatedResponse<Channel>, ApiError> {
        params.pagination.validate()?;

        let sort_column = params.sort_by.as_column();
        // Sorting a nullable column DESC puts the nulls first, which would put
        // the least-known channels at the top of a subscriber sort. NULLS LAST
        // in both directions is the useful reading of "top channels".
        let list_sql = format!(
            "SELECT {} FROM public.channels c \
             ORDER BY c.{} {} NULLS LAST, c.id \
             LIMIT $1 OFFSET $2",
            Channel::COLUMNS,
            sort_column,
            order_direction(params.desc),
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
                            (params.pagination.page_size() as i64).into(),
                            (params.pagination.offset() as i64).into(),
                        ],
                    ))
                    .await?;
                rows.iter()
                    .map(Channel::from_row)
                    .collect::<Result<Vec<_>, sea_orm::DbErr>>()
            },
            || async {
                let row = self
                    .ctx
                    .db
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "SELECT count(*) FROM public.channels",
                        [],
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

    /// Looks a channel up by `UC...` id or by `@handle`.
    ///
    /// Both forms, because a caller holding a handle should not have to know
    /// that the id is the join key.
    pub async fn get(&self, id_or_handle: &str) -> Result<Option<Channel>, ApiError> {
        let sql = format!(
            "SELECT {} FROM public.channels c WHERE c.id = $1 OR c.handle = $1",
            Channel::COLUMNS
        );
        let row = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                &sql,
                [id_or_handle.to_string().into()],
            ))
            .await?;

        match row {
            Some(row) => Ok(Some(Channel::from_row(&row)?)),
            None => Ok(None),
        }
    }

    /// Per-channel harvest state, which is the thing a caller building a
    /// progress indicator actually needs.
    pub async fn stats(&self, id_or_handle: &str) -> Result<Option<ChannelStats>, ApiError> {
        let sql = "SELECT c.id, c.handle, c.last_full_sync_at, \
                  (SELECT count(*) FROM public.videos v WHERE v.channel_id = c.id) AS video_count, \
                  (SELECT count(*) FROM public.video_transcript_documents d \
                     JOIN public.videos v ON v.id = d.video_id \
                    WHERE v.channel_id = c.id) AS transcript_count, \
                  (SELECT count(*) FROM public.videos v \
                    WHERE v.channel_id = c.id AND v.transcript_status = 'pending') \
                    AS pending_transcript_count, \
                  (SELECT count(DISTINCT ch.video_id)::bigint \
                     FROM public.video_chapters ch \
                     JOIN public.videos v ON v.id = ch.video_id \
                    WHERE v.channel_id = c.id) AS chapter_count, \
                  (SELECT count(*) FROM public.videos v \
                    WHERE v.channel_id = c.id AND v.chapters_status = 'pending') \
                    AS pending_chapter_count \
                  FROM public.channels c WHERE c.id = $1 OR c.handle = $1";

        let row = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [id_or_handle.to_string().into()],
            ))
            .await?;

        match row {
            Some(row) => Ok(Some(ChannelStats {
                id: row.try_get("", "id")?,
                handle: row.try_get("", "handle")?,
                last_full_sync_at: row.try_get("", "last_full_sync_at")?,
                video_count: row.try_get("", "video_count")?,
                transcript_count: row.try_get("", "transcript_count")?,
                pending_transcript_count: row.try_get("", "pending_transcript_count")?,
                chapter_count: row.try_get("", "chapter_count")?,
                pending_chapter_count: row.try_get("", "pending_chapter_count")?,
            })),
            None => Ok(None),
        }
    }
}

#[derive(Debug, serde::Serialize)]
pub struct ChannelStats {
    pub id: String,
    pub handle: Option<String>,
    /// Null when the last harvest stopped before the end of the channel, so
    /// the video count below is a floor rather than a total.
    pub last_full_sync_at: Option<chrono::DateTime<chrono::Utc>>,
    pub video_count: i64,
    pub transcript_count: i64,
    /// Harvested videos with no transcript stored. Driven by the v3 backend's
    /// free `contentDetails.caption` flag, so this is what a `tango-rs
    /// transcript` run would have left to do.
    pub pending_transcript_count: i64,
    /// Videos in this channel that have at least one stored chapter. Mirrors
    /// `transcript_count`: it counts videos, not chapter rows.
    pub chapter_count: i64,
    /// Harvested videos whose chapters have never been checked. The v3 backend
    /// cannot fill chapters at all, so a v3-only channel reports every video
    /// here until `tango-rs chapters` runs.
    pub pending_chapter_count: i64,
}
