use crate::errors::ApiError;
use crate::models::search::{ListSearchParams, SearchResult};

pub const DEFAULT_SEARCH_PAGE_SIZE: u32 = 24;
pub const DEFAULT_SEARCH_SUBSTRING: bool = false;
/// Descending, so `?sort_by=published_at` is newest first without a second
/// parameter. Meaningless for relevance, which is always best-first.
pub const DEFAULT_SEARCH_DESC: bool = true;

/// The text search configuration the generated tsvector columns are built with.
///
/// Defined once, in the library, and imported by both front-ends. The
/// columns are generated at `'english'`, so a different value changes the
/// transcript ranking and nothing else - see the `text_config` docs.
pub use tango_core::search::DEFAULT_TEXT_CONFIG;

pub struct SearchService<'a> {
    ctx: &'a crate::services::ServiceContext,
}

/// Search results.
#[derive(Debug, serde::Serialize)]
pub struct SearchResponse {
    pub results: Vec<SearchResult>,
    pub current_page: u32,
    pub page_size: u32,
    /// Exact. It counts the same `search_all_hits()` the page comes from, so
    /// the two cannot disagree.
    pub total: u64,
    pub total_pages: u32,
    /// True when another page exists. Kept alongside `total` because a caller
    /// driving a cursor does not need the count, and deriving it is one extra
    /// column of response either way.
    pub has_more: bool,
    /// The order the results came in.
    ///
    /// Echoed because sorting by anything but `relevance` discards the tier
    /// ordering, and a client cannot tell from the rows alone that it was
    /// discarded.
    pub order: SearchOrder,
}

/// What was asked for, as applied.
#[derive(Debug, serde::Serialize)]
pub struct SearchOrder {
    pub sort_by: String,
    pub desc: bool,
}

impl<'a> SearchService<'a> {
    pub fn new(ctx: &'a crate::services::ServiceContext) -> Self {
        Self { ctx }
    }

    /// Calls the library's search, which is what `tango-rs search` calls.
    ///
    /// No SQL here, and no field parsing or query validation either: the
    /// arguments, the `search_content` call and the count all live in
    /// `tango-core`, so the two front-ends cannot answer the same request
    /// differently. What is left is transport: a pager, and the `url` a
    /// browser can open.
    pub async fn list(&self, params: ListSearchParams) -> Result<SearchResponse, ApiError> {
        params.pagination.validate()?;

        let query = self.query(&params)?;

        // One extra row is how `has_more` is known without a second count: if
        // the page comes back full-plus-one, there is at least one more.
        //
        // The count is taken with the caller's own page size: `LIMIT` does not
        // change how many rows match, so a total computed with the oversized
        // fetch would be the same number, and computing it with the real one
        // keeps the two questions the same question.
        let fetch = params.pagination.page_size() + 1;
        let paged = tango_core::search::SearchQuery {
            page: query.page,
            page_size: fetch,
            ..query.clone()
        };

        // Issued together rather than one after the other: the total does not
        // depend on the page, so there is nothing to wait for.
        let (page, total) = tokio::join!(
            tango_core::search::search(&self.ctx.db, &paged),
            tango_core::search::count(&self.ctx.db, &query),
        );
        let hits = page.map_err(ApiError::from)?;
        let total = total.map_err(ApiError::from)?;

        let page_size = params.pagination.page_size();
        let has_more = hits.len() > page_size as usize;
        let results = hits
            .into_iter()
            .take(page_size as usize)
            .map(SearchResult::from_hit)
            .collect();

        Ok(SearchResponse {
            results,
            current_page: params.pagination.page(),
            page_size,
            total_pages: (total as f64 / page_size as f64).ceil() as u32,
            has_more,
            total,
            order: SearchOrder {
                sort_by: params.sort_by.as_str().to_string(),
                desc: params.desc,
            },
        })
    }

    /// The library's query, from validated request parameters.
    fn query(
        &self,
        params: &ListSearchParams,
    ) -> Result<tango_core::search::SearchQuery, ApiError> {
        Ok(tango_core::search::SearchQuery {
            text: tango_core::search::validate_query(&params.q)
                .map_err(|e| ApiError::BadRequest(e.to_string()))?,
            page: params.pagination.page(),
            page_size: params.pagination.page_size(),
            search_in: params.search_in.clone(),
            substring: params.substring,
            channel_id: params.channel_id.clone(),
            text_config: params.text_config.clone(),
            include_fuzzy: params.include_fuzzy,
            sort_by: params.sort_by,
            desc: params.desc,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The order is echoed so a client can see that the tier ordering was
    /// discarded. Its shape is the contract, and nothing else in the crate
    /// would fail if it changed - so it is pinned here rather than discovered.
    #[test]
    fn the_response_echoes_the_order_that_was_applied() {
        let response = SearchResponse {
            results: Vec::new(),
            current_page: 1,
            page_size: 24,
            total: 41,
            total_pages: 2,
            has_more: true,
            order: SearchOrder {
                sort_by: "published_at".to_string(),
                desc: true,
            },
        };

        let json = serde_json::to_value(&response).unwrap();
        assert_eq!(json["order"]["sort_by"], "published_at");
        assert_eq!(json["order"]["desc"], true);
        // The rest of the response is unchanged by the sort addition.
        assert_eq!(json["total"], 41);
        assert_eq!(json["has_more"], true);
    }
}
