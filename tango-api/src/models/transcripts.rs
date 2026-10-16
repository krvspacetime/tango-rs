use chrono::{DateTime, Utc};
use sea_orm::QueryResult;
use serde::{Deserialize, Serialize};

use crate::models::pagination::PaginationParams;
use crate::services::transcripts::{
    DEFAULT_TRANSCRIPTS_PAGE_SIZE, DEFAULT_TRANSCRIPTS_SORT_BY, DEFAULT_TRANSCRIPTS_SORT_DESC,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TranscriptParams {
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    /// The search text. `q` is accepted as a synonym, because `/search` uses
    /// `q` and a caller reasonably sends the same thing to both - and before
    /// this, sending `q` here was silently ignored and returned zero results
    /// rather than an error.
    pub query: Option<String>,
    #[serde(alias = "q")]
    pub q: Option<String>,
    /// Scope to one video.
    pub video_id: Option<String>,
    pub lang: Option<String>,
    pub source: Option<TranscriptSource>,
    pub sort_by: Option<TranscriptSortBy>,
    pub sort_desc: Option<bool>,
    /// Require every term in the *same cue*.
    ///
    /// Off by default, and the default is the useful one. A cue is a sentence,
    /// so asking it to contain three specific words finds almost nothing: a
    /// two-word query over the dev corpus returned 0 of 74 single-word hits.
    /// Off, a cue containing any term is a hit, ranked by how many it contains.
    pub require_all: Option<bool>,
    /// Require the query's words literally and adjacently.
    ///
    /// Off by default. On, the match is built on the `simple` configuration,
    /// so `racing` is not satisfied by `race` or `races`, and a multi-word
    /// query has to appear as a phrase. The English index still drives the
    /// scan; the literal phrase is a filter on the rows it returns.
    pub exact: Option<bool>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ListTranscriptParams {
    #[serde(flatten)]
    pub pagination: PaginationParams,
    pub query: String,
    pub video_id: Option<String>,
    pub lang: Option<String>,
    pub source: Option<TranscriptSource>,
    pub sort_by: TranscriptSortBy,
    pub sort_desc: bool,
    pub require_all: bool,
    pub exact: bool,
}

impl From<TranscriptParams> for ListTranscriptParams {
    fn from(p: TranscriptParams) -> Self {
        Self {
            pagination: PaginationParams {
                page: p.page.unwrap_or(1),
                page_size: p.page_size.unwrap_or(DEFAULT_TRANSCRIPTS_PAGE_SIZE),
            },
            // `query` first, then the `q` synonym. An empty result is not left
            // to become "no matches": the service rejects it, because a missing
            // parameter and a genuine zero-hit query are different answers and
            // the caller needs to be able to tell them apart.
            query: p.query.or(p.q).unwrap_or_default().trim().to_string(),
            video_id: p.video_id,
            lang: p.lang,
            source: p.source,
            sort_by: p.sort_by.unwrap_or(DEFAULT_TRANSCRIPTS_SORT_BY),
            sort_desc: p.sort_desc.unwrap_or(DEFAULT_TRANSCRIPTS_SORT_DESC),
            require_all: p.require_all.unwrap_or(false),
            exact: p.exact.unwrap_or(false),
        }
    }
}

/// One matching cue: the click-to-seek primitive.
///
/// One row per *cue*, not per video, so a phrase said five times is five
/// results at five positions. Callers wanting "which videos mention this" want
/// `/search` instead, which returns one row per video with a position.
#[derive(Debug, Serialize, Deserialize)]
pub struct TranscriptCue {
    pub video_id: String,
    pub video_title: String,
    /// BCP-47, e.g. `en` or `en-orig`. Not optional: a transcript row is keyed
    /// on it, and a video can carry several.
    pub lang: String,
    /// `manual` or `auto`. Kept because the two differ in quality by more than
    /// any other attribute here, and it is not recoverable from the text.
    pub source: String,
    pub cue_index: i32,
    /// The column is `start_ms`. An earlier draft of a similar model called it
    /// `start_seconds`, which would both misname the column and be wrong by a
    /// factor of a thousand.
    pub start_ms: i32,
    pub end_ms: i32,
    pub content: String,
    pub snippet: String,
    /// Full-text prominence of the match: how tightly the matched terms sit
    /// together, as `ts_rank_cd` scores it.
    ///
    /// Kept, but the lowest relevance signal of the three: for a single-term
    /// query it is little more than how often the speaker repeated the word
    /// (`race, race, race, race` scores 0.4). Read `matched_terms` first, then
    /// `context_matches`; this only breaks what those leave tied.
    pub rank: f32,
    /// How many of the query's terms this cue actually contains.
    ///
    /// The honest relevance number, and what the default order sorts on. A cue
    /// satisfying two of three terms is a better answer than one satisfying
    /// one, which a single float does not distinguish when every row scores the
    /// same. Stopwords are not counted, so this is out of the terms the caller
    /// can expect to see matched.
    pub matched_terms: i64,
    /// How many matching cues sit within +-30 s of this one, in the same
    /// video and track.
    ///
    /// The relevance tie-break under `matched_terms`: a term mentioned once
    /// inside a conversation about it outranks the same term dropped into an
    /// unrelated aside, and unlike `rank` a speaker repeating the word cannot
    /// inflate it.
    pub context_matches: i64,
    pub published_at: Option<DateTime<Utc>>,
    /// A ready-to-open link that seeks to this cue.
    pub url: String,
}

impl TranscriptCue {
    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        let video_id: String = row.try_get("", "video_id")?;
        let start_ms: i32 = row.try_get("", "start_ms")?;

        Ok(Self {
            url: format!(
                "https://www.youtube.com/watch?v={video_id}&t={}s",
                start_ms / 1000
            ),
            video_id,
            video_title: row.try_get("", "video_title")?,
            lang: row.try_get("", "lang")?,
            source: row.try_get("", "source")?,
            cue_index: row.try_get("", "cue_index")?,
            start_ms,
            end_ms: row.try_get("", "end_ms")?,
            content: row.try_get("", "content")?,
            snippet: row.try_get("", "snippet")?,
            rank: row.try_get("", "rank")?,
            matched_terms: row.try_get("", "matched_terms")?,
            context_matches: row.try_get("", "context_matches")?,
            published_at: row.try_get("", "published_at")?,
        })
    }
}

/// The whole deduplicated body of one transcript, for reading rather than
/// searching. Fetched per `(video, language, source)` because a video can carry
/// both a manual and an auto English track, and they are different text.
#[derive(Debug, Serialize, Deserialize)]
pub struct TranscriptDocument {
    pub video_id: String,
    pub video_title: String,
    pub lang: String,
    pub source: String,
    /// Rolling ASR captions repeat themselves; this is the repetition collapsed.
    pub body: String,
    pub cue_count: i64,
    pub duration_ms: Option<i64>,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSource {
    Manual,
    Auto,
}

impl TranscriptSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSortBy {
    /// Full-text relevance. The only sort that means anything on its own.
    #[default]
    Rank,
    PublishedAt,
    ViewCount,
    /// Earliest first: where a topic first comes up, rather than where it is
    /// discussed most densely.
    StartMs,
}

impl TranscriptSortBy {
    /// The sort key as `search_transcripts` expects it.
    ///
    /// A value, never SQL: the function resolves the key through guarded CASE
    /// arms and raises on anything it does not recognise, so this cannot become
    /// part of a query even if it were attacker-controlled. It is a closed enum
    /// here, which makes the raise unreachable - the same belt and braces the
    /// other search endpoints use for the same reason.
    pub fn as_column(&self) -> &'static str {
        match self {
            TranscriptSortBy::Rank => "rank",
            TranscriptSortBy::PublishedAt => "published_at",
            TranscriptSortBy::ViewCount => "view_count",
            TranscriptSortBy::StartMs => "start_ms",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(query: &str) -> TranscriptParams {
        TranscriptParams {
            page: None,
            page_size: None,
            query: Some(query.to_string()),
            q: None,
            video_id: None,
            lang: None,
            source: None,
            sort_by: None,
            sort_desc: None,
            require_all: None,
            exact: None,
        }
    }

    #[test]
    fn relevance_is_the_default_order() {
        let list: ListTranscriptParams = params("racing").into();
        assert_eq!(list.sort_by, TranscriptSortBy::Rank);
        // Descending, so the best answer leads without a second parameter.
        assert!(list.sort_desc);
    }

    #[test]
    fn exact_is_off_unless_asked_for() {
        let off: ListTranscriptParams = params("racing").into();
        assert!(!off.exact);

        let on: ListTranscriptParams = TranscriptParams {
            exact: Some(true),
            ..params("racing")
        }
        .into();
        assert!(on.exact);
    }

    #[test]
    fn q_is_an_alias_for_query_and_query_wins() {
        // The endpoint's own name for the text is `query`; `q` is what /search
        // uses, and a caller reasonably sends the same thing to both.
        let aliased: ListTranscriptParams = TranscriptParams {
            query: None,
            q: Some("root canal".into()),
            ..params("ignored")
        }
        .into();
        assert_eq!(aliased.query, "root canal");

        let both: ListTranscriptParams = TranscriptParams {
            q: Some("root canal".into()),
            ..params("race")
        }
        .into();
        assert_eq!(both.query, "race");
    }

    #[test]
    fn a_blank_query_reaches_the_service_as_empty_rather_than_defaulted() {
        // An absent parameter and a blank one both arrive as "", which the
        // service turns into a 400 rather than an empty page the caller cannot
        // tell apart from a genuine miss.
        let list: ListTranscriptParams = TranscriptParams {
            query: Some("   ".into()),
            ..params("x")
        }
        .into();
        assert_eq!(list.query, "");
    }
}

/// One matching cue in a single video, as returned by the drill-down.
///
/// `moment` is a sequential number: cues more than ten seconds apart begin a new
/// one, so the rolling repeats that cluster around a single mention share a
/// number and can be grouped by the caller without recomputing the gap.
#[derive(Debug, Serialize)]
pub struct TranscriptMoment {
    pub cue_index: i32,
    pub start_ms: i32,
    pub end_ms: i32,
    pub content: String,
    pub snippet: String,
    pub matched_terms: i64,
    pub moment: i32,
    pub url: String,
}

impl TranscriptMoment {
    /// The URL comes back from the function already carrying `&t=`, so this
    /// only fills the struct — it does not rebuild the link the way
    /// `TranscriptCue` does.
    pub fn from_row(row: &QueryResult) -> Result<Self, sea_orm::DbErr> {
        let start_ms: i32 = row.try_get("", "start_ms")?;
        Ok(Self {
            cue_index: row.try_get("", "cue_index")?,
            start_ms,
            end_ms: row.try_get("", "end_ms")?,
            content: row.try_get("", "content")?,
            snippet: row.try_get("", "snippet")?,
            matched_terms: row.try_get("", "matched_terms")?,
            moment: row.try_get("", "moment")?,
            url: row.try_get("", "url")?,
        })
    }
}
