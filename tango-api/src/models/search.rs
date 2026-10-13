use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};

use crate::models::pagination::PaginationParams;
use crate::services::search::{
    DEFAULT_SEARCH_EXACT_ONLY, DEFAULT_SEARCH_PAGE_SIZE, DEFAULT_TEXT_CONFIG,
};

#[derive(Deserialize)]
pub struct SearchParams {
    pub q: Option<String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub exact_only: Option<bool>,
    pub channel_id: Option<String>,
    /// Drop the fuzzy trigram tier. It matches whole words, so it forgives a
    /// typo; this asks for the exact answer instead. Transcript hits are *not*
    /// affected: they are real full-text, and asking for precision should not
    /// discard them.
    pub no_fuzzy: Option<bool>,
    pub no_transcripts: Option<bool>,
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
    pub exact_only: bool,
    pub channel_id: Option<String>,
    pub include_fuzzy: bool,
    pub include_transcripts: bool,
    pub text_config: String,
}

impl From<SearchParams> for ListSearchParams {
    fn from(p: SearchParams) -> Self {
        Self {
            pagination: PaginationParams {
                page: p.page.unwrap_or(1),
                page_size: p.page_size.unwrap_or(DEFAULT_SEARCH_PAGE_SIZE),
            },
            q: p.q.unwrap_or_default(),
            exact_only: p.exact_only.unwrap_or(DEFAULT_SEARCH_EXACT_ONLY),
            channel_id: p.channel_id,
            include_fuzzy: !p.no_fuzzy.unwrap_or(false),
            include_transcripts: !p.no_transcripts.unwrap_or(false),
            text_config: p
                .text_config
                .unwrap_or_else(|| DEFAULT_TEXT_CONFIG.to_string()),
        }
    }
}

/// A row from `search_content`.
///
/// Every column of the function's result is exposed, because the ordering means
/// nothing without them: `match_tier` is what separates a title hit from a
/// fuzzy one from a transcript one, and `score` only orders *within* a tier. A
/// flattened `rank` would lose both, and would also fail to deserialise - the
/// function has never returned a column by that name.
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
    /// 2 = title/description full text, 1 = fuzzy title, 0 = transcript.
    pub match_tier: i32,
    /// `fts`, `fuzzy`, `substring` or `transcript`.
    pub matched_by: String,
    pub snippet: String,
    /// Offset of the best matching transcript cue; null for anything that is
    /// not a transcript. Present for a multi-word query even when no single cue
    /// held every term, in which case it points at the best partial match.
    pub start_ms: Option<i32>,
    /// A ready-to-open link that seeks to `start_ms` when there is one.
    pub url: String,
}

impl SearchResult {
    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        let id: String = row.try_get("", "id")?;
        let source: String = row.try_get("", "source")?;
        let start_ms: Option<i32> = row.try_get("", "start_ms")?;

        // `&t=` takes seconds; passing milliseconds would seek to about a
        // thousand times the intended position.
        let url = match start_ms {
            Some(ms) => format!("https://www.youtube.com/watch?v={id}&t={}s", ms / 1000),
            None => format!("https://www.youtube.com/watch?v={id}"),
        };

        Ok(Self {
            id,
            channel_id: row.try_get("", "channel_id")?,
            title: row.try_get("", "title")?,
            description: row.try_get("", "description")?,
            thumbnail_url: row.try_get("", "thumbnail_url")?,
            published_at: row.try_get("", "published_at")?,
            source,
            score: row.try_get("", "score")?,
            match_tier: row.try_get("", "match_tier")?,
            matched_by: row.try_get("", "matched_by")?,
            snippet: row.try_get("", "snippet")?,
            url,
            start_ms,
        })
    }
}

/// A validated query string.
///
/// The character filter is not decoration. The search function is called twice
/// per transcript hit: once for the AND that decides which documents match, and
/// again to build an OR-ed variant that locates a cue. An unbalanced quote is
/// absorbed by the first and is a parse error in the second, so the input is
/// reduced to characters that mean something before it ever reaches SQL.
pub struct SearchQuery(String);

impl SearchQuery {
    pub fn parse(raw: &str) -> Result<Self, crate::errors::ApiError> {
        use crate::errors::ApiError;

        let q = raw.trim();
        if q.is_empty() {
            return Err(ApiError::BadRequest("q cannot be empty".into()));
        }
        if q.chars().count() < 3 {
            return Err(ApiError::BadRequest(
                "q must be at least 3 characters".into(),
            ));
        }
        if q.chars().count() > 100 {
            return Err(ApiError::BadRequest(
                "q must be 100 characters or less".into(),
            ));
        }

        let q: String = q
            .chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace() || "-:'\"()".contains(*c))
            .collect();
        let q = q.trim().to_string();

        if q.is_empty() {
            return Err(ApiError::BadRequest(
                "q contains no searchable characters".into(),
            ));
        }
        Ok(Self(q))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}
