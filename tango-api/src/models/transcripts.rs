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
    /// Kept, but no longer the relevance signal on its own: it is small, it is
    /// relative to the query rather than absolute, and it is the same number on
    /// every row that matched the same number of terms. Read `matched_terms`
    /// first and use this to break a tie.
    pub rank: f32,
    /// How many of the query's terms this cue actually contains.
    ///
    /// The honest relevance number, and what the default order sorts on. A cue
    /// satisfying two of three terms is a better answer than one satisfying
    /// one, which a single float does not distinguish when every row scores the
    /// same. Stopwords are not counted, so this is out of the terms the caller
    /// can expect to see matched.
    pub matched_terms: i64,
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
    /// A bare column name of the derived table the results are sorted in.
    ///
    /// Bare, and unqualified, because that is what has to be referenced there:
    /// the sort is applied to the subquery that projected `t.*` and `v.*` into
    /// one flat row, and inside it there is no `t` and no `v` left. Emitting
    /// `t.start_ms` or `v.published_at` produced `h.t.start_ms`, which is not
    /// valid SQL - so every sort key except `rank` failed outright.
    ///
    /// `rank` is quoted, because it is a reserved word in some positions and is
    /// parsed as the window function rather than the alias without it.
    pub fn as_order_by(&self) -> &'static str {
        match self {
            TranscriptSortBy::Rank => "\"rank\"",
            TranscriptSortBy::PublishedAt => "published_at",
            TranscriptSortBy::ViewCount => "view_count",
            TranscriptSortBy::StartMs => "start_ms",
        }
    }
}
