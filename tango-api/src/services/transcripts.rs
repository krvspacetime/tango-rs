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

        // How many of the caller's terms this cue actually satisfies.
        //
        // `ts_rank` alone cannot answer that, and did not have to: scoring a
        // cue against the all-term query gave every result the same number. A
        // cue that satisfies one term of a three-term request can only ever
        // score as one term out of three, so on a corpus where no cue holds all
        // three - `dark root basin`, where "basin" appears nowhere - every row
        // came back with an identical rank and the order was arbitrary. An
        // integer count of satisfied terms is both the honest relevance signal
        // and a stable sort key.
        //
        // Counted per lexeme rather than derived from the query tree, so it
        // means the same thing whether the match is any-term or all-term, and
        // so stopwords are already gone: `to_tsvector` drops them, leaving only
        // the terms the caller can actually expect to see matched.
        let matched_terms_expr = format!(
            "(SELECT count(*) FROM unnest(tsvector_to_array(to_tsvector('{TS_CONFIG}', ${query_pos}))) \
             AS q(lexeme) WHERE t.tsv @@ to_tsquery('{TS_CONFIG}', q.lexeme))"
        );

        // The rank and the headline both use the expression that decided the
        // match, not the all-term query.
        //
        // Ranked against a query the row did not and could not satisfy, it
        // reports a number no caller can act on; ranked against the one that
        // matched, it is a prominence score, and `matched_terms` above is what
        // says how relevant the row is. Headlined against the all-term query,
        // `ts_headline` looks for a fragment holding every term, finds none,
        // and falls back to the opening words - which is how a cue containing
        // "root" was returned with a snippet that did not.
        //
        // Cover density rather than plain `ts_rank`: of the two, only it can
        // tell two rows that matched the same number of terms apart, because
        // `ts_rank` scores a match by the weight of the query items that hit
        // and is therefore the same number on every row of a group - measured
        // here, where all 497 results for `dark root basin` returned 1e-20.
        // It is a tie-break and no more: neither float can rank two cues that
        // contain the same words equally well, which is what `start_ms`
        // settles last of all.
        let rank_expr = match_expr.clone();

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

        // Relevance here means "how many of the caller's terms matched", so that leads
        // the default order rather than the float. When something else is chosen it
        // leads instead, with relevance as the tie-break, and `start_ms` after that -
        // so that two calls asking for the same page get the same page in the same
        // order rather than whatever the planner happened to return.
        let relevance_leads = matches!(params.sort_by, TranscriptSortBy::Rank);
        let order_by = format!(
            "ORDER BY {}{} {} NULLS LAST, h.matched_terms DESC, h.\"rank\" DESC, h.start_ms ASC",
            if relevance_leads {
                "h.matched_terms DESC, "
            } else {
                ""
            },
            params.sort_by.as_order_by(),
            order_direction(params.sort_desc),
        );

        let list_sql = format!(
            "SELECT h.video_id, h.video_title, h.lang, h.source, h.cue_index, \
             h.start_ms, h.end_ms, h.content, h.snippet, h.rank, h.matched_terms, \
             h.published_at, h.view_count \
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
                      ts_rank_cd(t.tsv, {rank_expr}) AS rank, \
                      {matched_terms_expr} AS matched_terms, \
                      v.published_at, \
                      v.view_count \
               FROM public.video_transcripts t \
               JOIN public.videos v ON v.id = t.video_id \
               {where_clause} \
             ) h \
             {order_by} \
             LIMIT ${limit_pos} OFFSET ${offset_pos}",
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
