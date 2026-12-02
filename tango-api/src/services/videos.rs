use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::pagination::PaginatedResponse;
use crate::models::videos::{ListVideosParams, Video, VideoSortBy};
use crate::services::{ServiceContext, order_direction, paginated};

pub const DEFAULT_VIDEOS_PAGE_SIZE: u32 = 24;
pub const DEFAULT_VIDEOS_SORT_BY: VideoSortBy = VideoSortBy::PublishedAt;
pub const DEFAULT_VIDEOS_DESC: bool = true;

pub struct VideosService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> VideosService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    pub async fn list(
        &self,
        params: ListVideosParams,
    ) -> Result<PaginatedResponse<Video>, ApiError> {
        params.pagination.validate()?;

        // The filter and its placeholders are built together so the two cannot
        // disagree. Every value is bound, never interpolated; the sort column
        // is the one string that is interpolated, and it comes from a closed
        // enum rather than from the request.
        let mut filters: Vec<String> = Vec::new();
        let mut values: Vec<sea_orm::Value> = Vec::new();

        if let Some(channel_id) = &params.channel_id {
            values.push(channel_id.clone().into());
            filters.push(format!("v.channel_id = ${}", values.len()));
        }

        if let Some(has_transcript) = params.has_transcript {
            // Matched on the document table rather than on `transcript_status`,
            // which is a tri-state: 'fetched' and 'no_transcript' and 'failed'
            // are all "no transcript stored", and only the join knows that.
            if has_transcript {
                filters.push(
                    "EXISTS (SELECT 1 FROM public.video_transcript_documents d \
                     WHERE d.video_id = v.id)"
                        .to_string(),
                );
            } else {
                filters.push(
                    "NOT EXISTS (SELECT 1 FROM public.video_transcript_documents d \
                     WHERE d.video_id = v.id)"
                        .to_string(),
                );
            }
        }

        if let Some(has_chapters) = params.has_chapters {
            // Like `has_transcript`, matched on the rows rather than on the
            // status: `no_chapters` and `failed` are both "no chapters stored".
            if has_chapters {
                filters.push(
                    "EXISTS (SELECT 1 FROM public.video_chapters ch \
                     WHERE ch.video_id = v.id)"
                        .to_string(),
                );
            } else {
                filters.push(
                    "NOT EXISTS (SELECT 1 FROM public.video_chapters ch \
                     WHERE ch.video_id = v.id)"
                        .to_string(),
                );
            }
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
            "SELECT {} FROM public.videos v {where_clause} \
             ORDER BY v.{} {} NULLS LAST, v.id \
             LIMIT ${limit_pos} OFFSET ${offset_pos}",
            Video::COLUMNS,
            params.sort_by.as_column(),
            order_direction(params.desc),
        );

        let count_sql = format!("SELECT count(*) FROM public.videos v {where_clause}");
        // The count shares the filter's placeholders, which are 1..n, so it
        // takes exactly the values the filter used and none of the pagination.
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
                    .map(Video::from_row)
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
                    // count(*) over a table always returns a row, so this is
                    // unreachable in practice rather than an error case worth
                    // propagating.
                    None => Ok(0),
                }
            },
            &params.pagination,
        )
        .await
    }

    pub async fn get_by_id(&self, id: &str) -> Result<Option<Video>, ApiError> {
        let sql = format!(
            "SELECT {} FROM public.videos v WHERE v.id = $1",
            Video::COLUMNS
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
            Some(row) => Ok(Some(Video::from_row(&row)?)),
            None => Ok(None),
        }
    }
}
