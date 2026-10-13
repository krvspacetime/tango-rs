use sea_orm::{ConnectionTrait, DbBackend, Statement};

use crate::errors::ApiError;
use crate::models::pagination::PaginatedResponse;
use crate::models::transcripts::{
    ListTranscriptParams, TranscriptCue, TranscriptDocument, TranscriptSortBy,
};
use crate::services::{ServiceContext, order_direction, paginated};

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

    /// Cue-level search: every matching cue, with the position to seek to.
    ///
    /// Written as an inline query rather than a database function, on purpose.
    /// The reference project shipped `search_transcripts` as a stored
    /// procedure; adding one here would mean a migration to tango-rs for
    /// something that is a single indexed lookup. The `tsv` columns and their
    /// GIN indexes already exist from the transcript migrations, and this uses
    /// them.
    ///
    /// The rank is computed once in a derived table rather than repeated in the
    /// `WHERE` and the `ORDER BY`, and every value is bound. Overlapping cues
    /// each get a row: the caller asked for cues, and collapsing them is a
    /// decision for whoever asked for videos.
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

        let mut filters: Vec<String> = Vec::new();
        let mut values: Vec<sea_orm::Value> = Vec::new();

        values.push(params.query.clone().into());
        let query_pos = values.len();

        // The match test. Any-term by default, all-term on request.
        //
        // The OR form is built from the lexemes of the query rather than by
        // splicing " OR " into the user's text, because that would break a
        // quoted phrase into two unrelated ones. Each lexeme is quoted, since
        // tsquery treats `:` and `(` as syntax and a lexeme like `c++` would
        // otherwise be a parse error.
        let match_expr = if params.require_all {
            format!("websearch_to_tsquery('{TS_CONFIG}', ${query_pos})")
        } else {
            format!(
                "(SELECT to_tsquery('{TS_CONFIG}', string_agg(quote_literal(lexeme), ' | ')) \
                 FROM unnest(tsvector_to_array(to_tsvector('{TS_CONFIG}', ${query_pos}))) AS lexeme)"
            )
        };
        filters.push(format!("t.tsv @@ {match_expr}"));

        // The rank and the headline always use the all-term query: a partial
        // match should rank below one that satisfies the whole request, and the
        // snippet should highlight the phrase the caller actually typed.
        let rank_expr = format!("websearch_to_tsquery('{TS_CONFIG}', ${query_pos})");

        if let Some(video_id) = &params.video_id {
            values.push(video_id.clone().into());
            filters.push(format!("t.video_id = ${}", values.len()));
        }
        if let Some(lang) = &params.lang {
            values.push(lang.clone().into());
            filters.push(format!("t.lang = ${}", values.len()));
        }
        if let Some(source) = params.source {
            values.push(source.as_str().to_string().into());
            filters.push(format!("t.source = ${}", values.len()));
        }

        let where_clause = format!("WHERE {}", filters.join(" AND "));

        values.push((params.pagination.page_size() as i64).into());
        let limit_pos = values.len();
        values.push((params.pagination.offset() as i64).into());
        let offset_pos = values.len();

        let list_sql = format!(
            "SELECT h.video_id, h.video_title, h.lang, h.source, h.cue_index, \
             h.start_ms, h.end_ms, h.content, h.snippet, h.rank, h.published_at \
             FROM ( \
               SELECT t.video_id, \
                      v.title AS video_title, \
                      t.lang, \
                      t.source, \
                      t.cue_index, \
                      t.start_ms, \
                      t.end_ms, \
                      t.content, \
                      ts_headline('{TS_CONFIG}', t.content, \
                        {rank_expr}, \
                        'StartSel=», StopSel=«, MaxWords=24, MinWords=8, \
                         MaxFragments=2, FragmentDelimiter= … ') AS snippet, \
                      ts_rank(t.tsv, {rank_expr}) AS rank, \
                      v.published_at \
               FROM public.video_transcripts t \
               JOIN public.videos v ON v.id = t.video_id \
               {where_clause} \
             ) h \
             ORDER BY h.{} {} NULLS LAST, h.start_ms ASC \
             LIMIT ${limit_pos} OFFSET ${offset_pos}",
            params.sort_by.as_order_by(),
            order_direction(params.sort_desc),
        );

        let count_sql = format!(
            "SELECT count(*) FROM public.video_transcripts t \
             JOIN public.videos v ON v.id = t.video_id {where_clause}"
        );
        // The count shares the filter's placeholders, so it takes the values
        // bound before the two pagination ones were appended.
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
                    .map(TranscriptCue::from_row)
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
}
