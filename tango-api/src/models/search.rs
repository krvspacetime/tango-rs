use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};

use crate::errors::ApiError;
use crate::models::pagination::PaginationParams;
use crate::services::search::{
    DEFAULT_SEARCH_PAGE_SIZE, DEFAULT_SEARCH_SUBSTRING, DEFAULT_TEXT_CONFIG,
};

#[derive(Deserialize)]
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
            text_config: self
                .text_config
                .unwrap_or_else(|| DEFAULT_TEXT_CONFIG.to_string()),
        })
    }
}

/// Every field a search can be pointed at.
pub const SEARCH_FIELDS: [&str; 4] = ["title", "description", "tags", "transcript"];

/// Parses `in` into the canonical field list the database takes.
///
/// Aliases resolve to the canonical name, so the database never has to know
/// that `desc` and `descriptions` both mean `description`.
///
/// An unknown field is a 400. Silently dropping it would narrow the search,
/// and a narrowed search that finds nothing looks exactly like a query with no
/// matches - indistinguishable from the truth.
pub fn parse_search_fields(raw: Option<&str>) -> Result<Option<Vec<String>>, ApiError> {
    let Some(raw) = raw else {
        // `None` rather than the full list, so the database default is the one
        // definition of an unqualified search and a client cannot drift from
        // it by restating it.
        return Ok(None);
    };

    let mut fields: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let part = part.trim().to_lowercase();
        if part.is_empty() {
            continue;
        }
        let canonical = match part.as_str() {
            "title" | "titles" => "title",
            "description" | "desc" | "descriptions" => "description",
            "tags" | "tag" => "tags",
            "transcript" | "transcripts" => "transcript",
            other => {
                return Err(ApiError::BadRequest(format!(
                    "unknown search field {other:?}. Expected a comma-separated list of: {}",
                    SEARCH_FIELDS.join(", ")
                )));
            }
        };
        if !fields.iter().any(|f| f == canonical) {
            fields.push(canonical.to_string());
        }
    }

    if fields.is_empty() {
        return Err(ApiError::BadRequest(format!(
            "in named no fields. Expected a comma-separated list of: {}",
            SEARCH_FIELDS.join(", ")
        )));
    }
    Ok(Some(fields))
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
            matched_field: row.try_get("", "matched_field")?,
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
