use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::ApiError;
use crate::models::pagination::PaginationParams;
use crate::services::search::{
    DEFAULT_SEARCH_DESC, DEFAULT_SEARCH_PAGE_SIZE, DEFAULT_SEARCH_SUBSTRING, DEFAULT_TEXT_CONFIG,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchParams {
    pub q: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    /// Which text may match: `title`, `description`, `tags`, `transcript`.
    /// Comma separated. Omitted, all four are searched.
    ///
    /// `transcript` is in the list rather than a flag of its own because it is
    /// the same question asked once: dropping it is how transcripts are left
    /// out. Transcript hits are real full-text and precise, which is why
    /// `no_fuzzy` does not remove them.
    #[serde(rename = "in")]
    pub search_in: Option<String>,
    /// Match the text literally instead of through the full-text index.
    /// Applies to whichever fields `in` names, and returns nothing from the
    /// fuzzy or transcript tiers.
    ///
    /// Replaces `exact_only`, which selected a field (title) *and* a mode
    /// (literal) in one boolean, and so could be neither widened into a field
    /// list nor applied to anything but the title.
    pub substring: Option<bool>,
    pub channel_id: Option<String>,
    /// What to order results by: `relevance` (default), `published_at` or
    /// `title`.
    ///
    /// Sorting by anything but relevance discards the tier ordering, which is
    /// what the request means: the newest of whatever matched, rather than the
    /// best match. `score` is deliberately not offered — ts_rank is not
    /// comparable across tiers, which is the reason the tiers exist.
    pub sort_by: Option<String>,
    /// Descending. Meaningless for `relevance`, which is always best-first.
    pub desc: Option<bool>,
    /// Drop the fuzzy trigram tier. It matches whole words, so it forgives a
    /// typo; this asks for the exact answer instead. Transcript hits are *not*
    /// affected: they are real full-text, and asking for precision should not
    /// discard them.
    pub no_fuzzy: Option<bool>,
    /// Advisory. The generated tsvector columns are fixed at `english`, so a
    /// different configuration cannot be honoured for transcripts and will not
    /// change their ranking.
    pub text_config: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListSearchParams {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub q: String,
    /// Canonical field names, or `None` for every field.
    pub search_in: Option<Vec<String>>,
    pub substring: bool,
    pub channel_id: Option<String>,
    pub include_fuzzy: bool,
    pub sort_by: tango_core::search::SearchSort,
    pub desc: bool,
    pub text_config: String,
}

impl SearchParams {
    /// Validated, defaulted parameters. Fallsible because `in` is a list the
    /// caller can get wrong, and a wrong field name has to be a 400 rather
    /// than a search over a different set of text than the one asked for.
    pub fn into_list(self) -> Result<ListSearchParams, crate::errors::ApiError> {
        Ok(ListSearchParams {
            pagination: PaginationParams {
                page: self.page.unwrap_or(1),
                page_size: self.page_size.unwrap_or(DEFAULT_SEARCH_PAGE_SIZE),
            },
            q: self.q.unwrap_or_default(),
            search_in: parse_search_fields(self.search_in.as_deref())?,
            substring: self.substring.unwrap_or(DEFAULT_SEARCH_SUBSTRING),
            channel_id: self.channel_id,
            include_fuzzy: !self.no_fuzzy.unwrap_or(false),
            // Parsed here rather than by serde, so the error names the accepted
            // keys. The other endpoints take `sort_by` straight from the query
            // string, and an unrecognised one there fails with serde's wording.
            sort_by: match self.sort_by.as_deref() {
                Some(key) => tango_core::search::SearchSort::parse(key)
                    .map_err(|e| ApiError::BadRequest(e.to_string()))?,
                None => tango_core::search::SearchSort::default(),
            },
            desc: self.desc.unwrap_or(DEFAULT_SEARCH_DESC),
            text_config: self
                .text_config
                .unwrap_or_else(|| DEFAULT_TEXT_CONFIG.to_string()),
        })
    }
}

/// Parses `in` into the canonical field list the database takes.
///
/// Delegates to the library, which is where the rule lives: the CLI's `--in`
/// and this `?in=` must accept and reject exactly the same things, and the
/// error text is what a caller pastes into a bug report.
///
/// `None` rather than the full list when `in` is absent, so the database
/// default is the one definition of an unqualified search and a client cannot
/// drift from it by restating it.
pub fn parse_search_fields(raw: Option<&str>) -> Result<Option<Vec<String>>, ApiError> {
    match raw {
        None => Ok(None),
        Some(raw) => tango_core::search::parse_search_fields(Some(raw))
            .map(Some)
            .map_err(|e| ApiError::BadRequest(e.to_string())),
    }
}

/// A row from `search_content`.
///
/// Every column of the function's result is exposed, because the ordering means
/// nothing without them: `match_tier` is what separates a title hit from a
/// fuzzy one from a transcript one, and `score` only orders *within* a tier. A
/// flattened `rank` would lose both.
#[derive(Debug, Serialize, Deserialize)]
pub struct SearchResult {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub thumbnail_url: String,
    pub published_at: Option<DateTime<Utc>>,
    /// `video`, `playlist` or `transcript`.
    pub source: String,
    pub score: f32,
    /// 2 = full-text hit, 1 = fuzzy title, 0 = transcript hit.
    pub match_tier: i32,
    /// The mode that matched: `fts`, `fuzzy`, `substring` or `transcript`.
    pub matched_by: String,
    /// Which field it matched in: `title`, `description`, `tags` or
    /// `transcript`. Null only for a fuzzy hit, which only ever looks at
    /// titles and would otherwise repeat `matched_by`.
    pub matched_field: Option<String>,
    pub snippet: String,
    /// Offset of the best matching transcript cue; null for anything that is
    /// not a transcript. Present for a multi-word query even when no single cue
    /// held every term, in which case it points at the best partial match.
    pub start_ms: Option<i32>,
    /// A ready-to-open link that seeks to `start_ms` when there is one.
    pub url: String,
}

impl SearchResult {
    /// A library hit, plus the one thing HTTP needs and SQL does not: a link a
    /// browser can open.
    ///
    /// `reference()` in the library already builds that link, including the
    /// playlist case and the `&t=` seek for a transcript hit, so the two
    /// front-ends cannot hand out different URLs for the same row.
    pub fn from_hit(hit: tango_core::search::SearchHit) -> Self {
        let url = hit.reference();
        Self {
            id: hit.id,
            channel_id: hit.channel_id,
            title: hit.title,
            description: hit.description,
            thumbnail_url: hit.thumbnail_url,
            published_at: hit.published_at.map(|at| at.with_timezone(&Utc)),
            source: hit.source,
            score: hit.score,
            match_tier: hit.match_tier,
            matched_by: hit.matched_by,
            matched_field: hit.matched_field,
            snippet: hit.snippet,
            start_ms: hit.start_ms,
            url,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(q: &str) -> SearchParams {
        SearchParams {
            q: Some(q.to_string()),
            page: None,
            page_size: None,
            search_in: None,
            substring: None,
            channel_id: None,
            sort_by: None,
            desc: None,
            no_fuzzy: None,
            text_config: None,
        }
    }

    #[test]
    fn relevance_is_the_default_order() {
        let list = params("spider").into_list().unwrap();
        assert_eq!(list.sort_by, tango_core::search::SearchSort::Relevance);
        // Descending, so `?sort_by=published_at` is newest first without a
        // second parameter being required.
        assert!(list.desc);
    }

    #[test]
    fn a_sort_key_from_the_query_string_reaches_the_library_query() {
        let list = SearchParams {
            sort_by: Some("published_at".into()),
            desc: Some(false),
            ..params("spider")
        }
        .into_list()
        .unwrap();
        assert_eq!(list.sort_by, tango_core::search::SearchSort::PublishedAt);
        assert!(!list.desc);
    }

    #[test]
    fn an_unknown_sort_key_is_a_400_naming_the_accepted_ones() {
        // `score` is the one a caller is most likely to try, and the reason it
        // is not a key is worth the error saying.
        let err = SearchParams {
            sort_by: Some("score".into()),
            ..params("spider")
        }
        .into_list()
        .unwrap_err();
        let message = err.to_string();
        assert!(message.contains("score"), "{message}");
        assert!(
            message.contains("relevance, published_at, title"),
            "{message}"
        );
    }

    #[test]
    fn an_unknown_field_is_refused_before_the_search_runs() {
        assert!(
            SearchParams {
                search_in: Some("title,descriptoin".into()),
                ..params("spider")
            }
            .into_list()
            .is_err()
        );
    }

    #[test]
    fn an_absent_field_list_stays_absent_rather_than_being_restated() {
        // NULL, so the database default is the one definition of an
        // unqualified search and a client cannot drift from it.
        assert_eq!(params("spider").into_list().unwrap().search_in, None);
    }
}
