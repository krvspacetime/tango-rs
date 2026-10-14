use sea_orm::{ConnectionTrait, DbBackend, Statement, Value};

use crate::errors::ApiError;
use crate::models::search::{ListSearchParams, SearchQuery, SearchResult};
use crate::services::ServiceContext;

pub const DEFAULT_SEARCH_PAGE_SIZE: u32 = 24;
pub const DEFAULT_SEARCH_SUBSTRING: bool = false;
pub const DEFAULT_TEXT_CONFIG: &str = "english";

pub struct SearchService<'a> {
    ctx: &'a ServiceContext,
}

/// Search results.
#[derive(Debug, serde::Serialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub current_page: u32,
    pub page_size: u32,
    /// Exact. `search_content_count()` counts the same `search_all_hits()` the
    /// page comes from, so the two cannot disagree.
    pub total: u64,
    pub total_pages: u32,
    /// True when another page exists. Kept alongside `total` because a caller
    /// driving a cursor does not need the count, and deriving it is one extra
    /// column of response either way.
    pub has_more: bool,
}

impl<'a> SearchService<'a> {
    pub fn new(ctx: &'a ServiceContext) -> Self {
        Self { ctx }
    }

    /// Calls the same `search_content` the CLI calls, with the same parameters,
    /// so a result here ranks exactly as it does in `tango-rs search`.
    ///
    /// The `$n::int` casts are required, not decorative: Rust's `u32` arrives
    /// as PostgreSQL `bigint`, and function resolution will not narrow bigint
    /// to int implicitly, so without them the call fails to resolve at all.
    /// The field list is the same problem in array form and needs `$4::text[]`.
    pub async fn list(&self, params: ListSearchParams) -> Result<SearchResponse, ApiError> {
        params.pagination.validate()?;
        let query = SearchQuery::parse(&params.q)?;

        // One extra row is how `has_more` is known without a second count: if
        // the page comes back full-plus-one, there is at least one more.
        let fetch = params.pagination.page_size() + 1;

        let sql = "SELECT * FROM public.search_content(\
             $1, $2::int, $3::int, $4::text[], $5, $6::regconfig, $7, $8)";

        // The count is a second call rather than a window function over the
        // page, because the page is only 24 rows and a count over those would
        // count the page, not the matches.
        let count_sql =
            "SELECT public.search_content_count($1, $4::text[], $5, $6::regconfig, $7, $8)";

        // A text array, bound as one. NULL means "every field", which is the
        // database's default rather than a restatement of it here.
        let fields = match &params.search_in {
            Some(fields) => Value::Array(
                sea_orm::sea_query::ArrayType::String,
                Some(Box::new(
                    fields
                        .iter()
                        .map(|f| Value::String(Some(f.clone())))
                        .collect(),
                )),
            ),
            None => Value::String(None),
        };

        let page = self.ctx.db.query_all_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            sql,
            [
                query.as_str().into(),
                (params.pagination.page() as i64).into(),
                (fetch as i64).into(),
                fields.clone(),
                params.channel_id.clone().into(),
                params.text_config.clone().into(),
                params.include_fuzzy.into(),
                params.substring.into(),
            ],
        ));

        // Issued together with the page rather than after it: the count is
        // independent of the page, so there is nothing to wait for.
        let count_fut = self.ctx.db.query_one_raw(Statement::from_sql_and_values(
            DbBackend::Postgres,
            count_sql,
            [
                query.as_str().into(),
                (params.pagination.page() as i64).into(),
                (fetch as i64).into(),
                fields,
                params.channel_id.clone().into(),
                params.text_config.clone().into(),
                params.include_fuzzy.into(),
                params.substring.into(),
            ],
        ));

        let (rows, counted) = tokio::join!(page, count_fut);
        let rows = rows?;
        // `search_content_count` returns bigint, and sqlx-postgres has no u64
        // codec - reading it as one fails at runtime.
        let total: u64 = counted?
            .map(|row| row.try_get::<i64>("", "search_content_count"))
            .transpose()?
            .unwrap_or(0)
            .max(0) as u64;

        let has_more = rows.len() > params.pagination.page_size() as usize;
        let results: Vec<SearchResult> = rows
            .iter()
            .take(params.pagination.page_size() as usize)
            .map(SearchResult::from_row)
            .collect::<Result<_, _>>()?;

        Ok(SearchResponse {
            results,
            current_page: params.pagination.page(),
            page_size: params.pagination.page_size(),
            total_pages: (total as f64 / params.pagination.page_size() as f64).ceil() as u32,
            has_more,
            total,
        })
    }
}
