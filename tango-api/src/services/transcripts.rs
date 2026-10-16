use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::pagination::PaginatedResponse;
use crate::models::transcripts::{
    ListTranscriptParams, TranscriptCue, TranscriptDocument, TranscriptMoment, TranscriptSortBy,
};
use crate::services::{ServiceContext, paginated};

pub const DEFAULT_TRANSCRIPTS_PAGE_SIZE: u32 = 24;
pub const DEFAULT_TRANSCRIPTS_SORT_BY: TranscriptSortBy = TranscriptSortBy::Rank;
pub const DEFAULT_TRANSCRIPTS_SORT_DESC: bool = true;

/// The text search configuration the `tsv` columns were generated with.
///
/// Hardcoded rather than a parameter, and cannot be anything else: the columns
/// are `GENERATED ALWAYS AS to_tsvector('english', ...) STORED`, so a query
/// built with a different configuration would simply never match. Offering the
/// choice anyway would be a flag that appears to work and does nothing.
const TS_CONFIG: &str = "english";

pub struct TranscriptsService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> TranscriptsService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    /// Utterance-level search: every matching row, with the position to seek to.
    ///
    /// Two functions, `search_transcripts` and `count_transcripts`, and no SQL
    /// here. The query used to be assembled as a string per request - the match
    /// expression, the term count, the snippet options, the sort and the page -
    /// which put the whole of transcript search in one long `format!` away from
    /// anything that could test it. It is now a migration, beside the rest of
    /// the search, where it can be exercised against a database directly.
    ///
    /// Every value is bound. The one thing that crosses as text is the sort key,
    /// and the function resolves it through guarded CASE arms rather than
    /// splicing it into an ORDER BY, so an unknown key raises instead of
    /// reaching the query.
    pub async fn search(
        &self,
        params: ListTranscriptParams,
    ) -> Result<PaginatedResponse<TranscriptCue>, ApiError> {
        params.pagination.validate()?;

        // An empty query is rejected rather than run. It produces an empty
        // tsquery, which matches nothing, so the request would return
        // "0 results" and be indistinguishable from a genuine miss - and a
        // caller who sent the wrong parameter name has no way to tell.
        if params.query.trim().is_empty() {
            return Err(ApiError::BadRequest(
                "a search term is required, as ?query= or ?q=".to_string(),
            ));
        }

        // `int`, not `bigint`, because that is what the function declares and Postgres
        // will not resolve a function across an implicit widening cast. The
        // offset saturates rather than wrapping: `page` is a u32 and a large
        // enough one would otherwise become a negative offset and read as the
        // end of the result set instead of the beginning.
        let limit = i32::try_from(params.pagination.page_size()).unwrap_or(i32::MAX);
        let offset = i32::try_from(params.pagination.offset()).unwrap_or(i32::MAX);

        let mut values: Vec<sea_orm::Value> = vec![
            params.query.clone().into(),
            limit.into(),
            offset.into(),
            params.require_all.into(),
        ];
        values.push(match &params.video_id {
            Some(video_id) => video_id.clone().into(),
            None => sea_orm::Value::String(None),
        });
        values.push(match &params.lang {
            Some(lang) => lang.clone().into(),
            None => sea_orm::Value::String(None),
        });
        values.push(match params.source {
            Some(source) => source.as_str().to_string().into(),
            None => sea_orm::Value::String(None),
        });
        values.push(params.sort_by.as_column().into());
        values.push(params.sort_desc.into());
        values.push(params.exact.into());

        // Built by name rather than sliced. The two functions take the same
        // filters in a different order and a different number of them - the
        // count has no page and no sort - so `values[..n]` would have bound the
        // page size to `require_all` and handed five placeholders four values.
        let count_values: Vec<sea_orm::Value> = vec![
            params.query.clone().into(),
            params.require_all.into(),
            match &params.video_id {
                Some(video_id) => video_id.clone().into(),
                None => sea_orm::Value::String(None),
            },
            match &params.lang {
                Some(lang) => lang.clone().into(),
                None => sea_orm::Value::String(None),
            },
            match params.source {
                Some(source) => source.as_str().to_string().into(),
                None => sea_orm::Value::String(None),
            },
            params.exact.into(),
        ];

        paginated(
            || async {
                let rows = self
                    .ctx
                    .db
                    .query_all_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "SELECT * FROM public.search_transcripts($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
                        values.clone(),
                    ))
                    .await?;
                rows.iter()
                    .map(TranscriptCue::from_row)
                    .collect::<Result<Vec<_>, sea_orm::DbErr>>()
            },
            || async {
                let row = self
                    .ctx
                    .db
                    .query_one_raw(Statement::from_sql_and_values(
                        DbBackend::Postgres,
                        "SELECT public.count_transcripts($1, $2, $3, $4, $5, $6) AS count",
                        count_values.clone(),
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

    /// The whole deduplicated body of one transcript.
    ///
    /// `lang` and `source` narrow the choice but are optional: "give me the
    /// transcript of this video" is a reasonable request that should not
    /// require the caller to know it has two English tracks. When omitted, the
    /// manual track is preferred, because it is the better one.
    pub async fn document(
        &self,
        video_id: &str,
        lang: Option<&str>,
        source: Option<&str>,
    ) -> Result<Option<TranscriptDocument>, ApiError> {
        let sql = "SELECT d.video_id, v.title AS video_title, d.lang, d.source, d.body, \
                   (SELECT count(*) FROM public.video_transcripts t \
                     WHERE t.video_id = d.video_id AND t.lang = d.lang \
                       AND t.source = d.source) AS cue_count, \
                   (SELECT max(t.end_ms)::bigint FROM public.video_transcripts t \
                     WHERE t.video_id = d.video_id AND t.lang = d.lang \
                       AND t.source = d.source) AS duration_ms, \
                   d.updated_at \
                   FROM public.video_transcript_documents d \
                   JOIN public.videos v ON v.id = d.video_id \
                   WHERE d.video_id = $1 \
                     AND ($2::text IS NULL OR d.lang = $2) \
                     AND ($3::text IS NULL OR d.source = $3) \
                   ORDER BY (d.source = 'manual') DESC, d.lang, d.source \
                   LIMIT 1";

        let row = self
            .ctx
            .db
            .query_one_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                sql,
                [
                    video_id.to_string().into(),
                    lang.map(str::to_string).into(),
                    source.map(str::to_string).into(),
                ],
            ))
            .await?;

        let Some(row) = row else { return Ok(None) };

        Ok(Some(TranscriptDocument {
            video_id: row.try_get("", "video_id")?,
            video_title: row.try_get("", "video_title")?,
            lang: row.try_get("", "lang")?,
            source: row.try_get("", "source")?,
            body: row.try_get("", "body")?,
            cue_count: row.try_get("", "cue_count")?,
            duration_ms: row.try_get("", "duration_ms")?,
            updated_at: row.try_get("", "updated_at")?,
        }))
    }

    /// Every matching cue in one video, for the "N more matches in this video"
    /// row below a result. Each carries a `moment` number: cues more than ten
    /// seconds apart begin a new moment, so a client can group the rolling
    /// repeats around one mention without recomputing the gap itself.
    ///
    /// The `video_id` filter on `search` already lists a video's matching cues;
    /// this adds only the moment numbering, at a page size that is one video's
    /// worth rather than the caller's.
    pub async fn video(
        &self,
        video_id: &str,
        params: ListTranscriptParams,
    ) -> Result<Vec<TranscriptMoment>, ApiError> {
        if params.query.trim().is_empty() {
            return Err(ApiError::BadRequest(
                "a search term is required, as ?query= or ?q=".to_string(),
            ));
        }

        let values = vec![
            video_id.to_string().into(),
            params.query.clone().into(),
            match &params.lang {
                Some(lang) => lang.clone().into(),
                None => sea_orm::Value::String(None),
            },
            match params.source {
                Some(source) => source.as_str().to_string().into(),
                None => sea_orm::Value::String(None),
            },
        ];

        let rows = self
            .ctx
            .db
            .query_all_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT * FROM public.search_video_transcript($1, $2, $3, $4)",
                values,
            ))
            .await?;

        rows.iter()
            .map(TranscriptMoment::from_row)
            .collect::<Result<Vec<_>, sea_orm::DbErr>>()
            .map_err(ApiError::from)
    }
}
