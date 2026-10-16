use sea_orm::{ConnectionTrait, DbBackend, Statement};
use tango_core::transcript_search::{self, TranscriptQuery, TranscriptSort};

use crate::errors::ApiError;
use crate::models::pagination::PaginatedResponse;
use crate::models::transcripts::{
    ListTranscriptParams, TranscriptCue, TranscriptDocument, TranscriptMoment,
};
use crate::services::{ServiceContext, paginated};

pub const DEFAULT_TRANSCRIPTS_PAGE_SIZE: u32 = transcript_search::DEFAULT_PAGE_SIZE;
pub const DEFAULT_TRANSCRIPTS_SORT_BY: TranscriptSort = TranscriptSort::Rank;
pub const DEFAULT_TRANSCRIPTS_SORT_DESC: bool = true;

pub struct TranscriptsService<'a> {
    ctx: &'a ServiceContext,
}

impl<'a> TranscriptsService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    /// Utterance-level search: every matching row, with the position to seek to.
    ///
    /// Two functions, `search_transcripts` and `count_transcripts`, called
    /// through `tango-core` because the CLI calls them too. The query used to be
    /// assembled as a string per request - the match expression, the term count,
    /// the snippet options, the sort and the page - which put the whole of
    /// transcript search in one long `format!` away from anything that could
    /// test it. It is now a migration, beside the rest of the search, where it
    /// can be exercised against a database directly.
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

        let query = core_query(&params);

        paginated(
            || async {
                transcript_search::search(&self.ctx.db, &query)
                    .await
                    .map(|rows| rows.into_iter().map(TranscriptCue::from).collect())
            },
            || async {
                // The total crosses as `i64` for the shared helper: the count
                // returns bigint, sqlx-postgres has no u64 codec, and the helper
                // clamps to non-negative - so this widening back is total.
                transcript_search::count(&self.ctx.db, &query)
                    .await
                    .map(|total| total as i64)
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

        let rows = transcript_search::moments(
            &self.ctx.db,
            video_id,
            &params.query,
            params.lang.as_deref(),
            params.source,
        )
        .await?;

        Ok(rows.into_iter().map(TranscriptMoment::from).collect())
    }
}

/// The one mapping from what the HTTP layer parsed to what the RPC takes.
///
/// `page` and `page_size` cross as a page rather than as a limit and an
/// offset: the conversion belongs beside the saturation rule in the shared
/// layer, so this service and the CLI cannot round a large page differently.
fn core_query(params: &ListTranscriptParams) -> TranscriptQuery {
    TranscriptQuery {
        text: params.query.clone(),
        page: params.pagination.page,
        page_size: params.pagination.page_size,
        require_all: params.require_all,
        video_id: params.video_id.clone(),
        lang: params.lang.clone(),
        source: params.source,
        sort_by: params.sort_by,
        desc: params.sort_desc,
        exact: params.exact,
    }
}
