//! Search across everything harvested, videos and playlists together.
//!
//! All the work happens in PostgreSQL: `ts_rank` over the generated `fts`
//! columns, and `word_similarity` over trigram-indexed titles. Scoring in Rust
//! would mean reading rows and ranking them in memory, throwing away the GIN
//! indexes that make this fast.
//!
//! Results come back in two tiers. A full-text hit is stronger evidence than a
//! fuzzy title match, so it always sorts above one - see the comment in
//! `sql/0005_search.sql` for why those cannot share a single rank.

use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement};

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub id: String,
    pub channel_id: String,
    pub title: String,
    pub description: String,
    pub thumbnail_url: String,
    pub published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// `video` or `playlist`.
    pub source: String,
    pub score: f32,
    /// 2 for a title/description full-text hit, 1 for a fuzzy title match, 0
    /// for a transcript hit. Separate tiers rather than one numeric scale,
    /// because a title match and a transcript hit are different kinds of
    /// evidence - see migration 0011.
    pub match_tier: i32,
    pub matched_by: String,
    pub snippet: String,
    /// Position of the best matching transcript cue, in milliseconds. `None`
    /// for everything that is not a transcript.
    ///
    /// Seek with `player.seekTo(start_ms / 1000)`. This is the reason a
    /// transcript hit is worth surfacing separately from a title match: it
    /// answers *where*, not just *which video*.
    pub start_ms: Option<i32>,
}

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub text: String,
    pub page: u32,
    pub page_size: u32,
    pub exact_only: bool,
    pub channel_id: Option<String>,
    /// Postgres text search configuration, e.g. `english`, `spanish`, `simple`.
    pub text_config: String,
    /// Include the fuzzy trigram tier. See the note on the SQL: it matches
    /// whole words, so it forgives a typo without matching a fragment of an
    /// unrelated one, and a well-formed query may still want it off.
    pub include_fuzzy: bool,
    /// Include transcript full-text hits.
    ///
    /// Separate from `include_fuzzy` on purpose: transcripts are matched with
    /// real full-text and are precise, so asking for less fuzzy matching
    /// should not throw them away with the noisy tier.
    pub include_transcripts: bool,
}

/// Deliberately not built with the query builder: the search is a call to
/// `search_content`, and hand-rolling it in SeaQuery would only obscure what
/// SQL actually runs. Values are still bound, never interpolated.
///
/// The `::int` casts are required. Rust's `u32` arrives as PostgreSQL `bigint`,
/// and function resolution will not narrow bigint to int implicitly, so the
/// call fails to resolve without them.
const CALL: &str =
    "SELECT * FROM public.search_content($1, $2::int, $3::int, $4, $5, $6::regconfig, $7, $8)";

pub async fn search(db: &DatabaseConnection, q: &SearchQuery) -> anyhow::Result<Vec<SearchHit>> {
    let statement = Statement::from_sql_and_values(
        DbBackend::Postgres,
        CALL,
        [
            q.text.clone().into(),
            q.page.max(1).into(),
            q.page_size.max(1).into(),
            q.exact_only.into(),
            q.channel_id.clone().into(),
            q.text_config.clone().into(),
            q.include_fuzzy.into(),
            q.include_transcripts.into(),
        ],
    );

    let rows = db
        .query_all_raw(statement)
        .await
        .map_err(|e| anyhow::anyhow!("search failed: {e}"))?;

    rows.iter().map(to_hit).collect()
}

fn to_hit(row: &QueryResult) -> anyhow::Result<SearchHit> {
    // Read straight into the chrono type. The column is TIMESTAMPTZ, so
    // pulling it out as text and re-parsing would both fail and lose the
    // offset Postgres already resolved.
    let published_at: Option<chrono::DateTime<chrono::FixedOffset>> =
        row.try_get("", "published_at")?;
    Ok(SearchHit {
        id: row.try_get("", "id")?,
        channel_id: row.try_get("", "channel_id")?,
        title: row.try_get("", "title")?,
        description: row.try_get("", "description")?,
        thumbnail_url: row.try_get("", "thumbnail_url")?,
        published_at,
        source: row.try_get("", "source")?,
        score: row.try_get("", "score")?,
        match_tier: row.try_get("", "match_tier")?,
        matched_by: row.try_get("", "matched_by")?,
        snippet: row.try_get("", "snippet")?,
        start_ms: row.try_get("", "start_ms")?,
    })
}

impl SearchHit {
    /// A timestamped watch URL for a transcript hit, a plain one otherwise.
    ///
    /// The `&t=` parameter is seconds, which is why this divides. It is
    /// YouTube's own convention, so the link works when pasted anywhere.
    pub fn reference(&self) -> String {
        match self.source.as_str() {
            "playlist" => format!("https://www.youtube.com/playlist?list={}", self.id),
            "transcript" => match self.start_ms {
                Some(ms) => format!(
                    "https://www.youtube.com/watch?v={}&t={}s",
                    self.id,
                    ms / 1000
                ),
                None => format!("https://www.youtube.com/watch?v={}", self.id),
            },
            _ => format!("https://www.youtube.com/watch?v={}", self.id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(source: &str) -> SearchHit {
        SearchHit {
            id: "abc".into(),
            channel_id: "UC_x".into(),
            title: "t".into(),
            description: String::new(),
            thumbnail_url: String::new(),
            published_at: None,
            source: source.into(),
            score: 0.5,
            match_tier: 1,
            matched_by: "fts".into(),
            snippet: String::new(),
            start_ms: None,
        }
    }

    #[test]
    fn video_hits_reference_a_watch_url() {
        assert_eq!(
            hit("video").reference(),
            "https://www.youtube.com/watch?v=abc"
        );
    }

    #[test]
    fn playlist_hits_reference_a_playlist_url() {
        // The id is already a playlist id, so it is not wrapped in a watch URL.
        assert_eq!(
            hit("playlist").reference(),
            "https://www.youtube.com/playlist?list=abc"
        );
    }

    #[test]
    fn a_transcript_hit_links_straight_to_the_moment() {
        // The whole point of keeping transcripts in their own tier: the result
        // answers *where*, not just which video.
        let mut transcript = hit("transcript");
        transcript.start_ms = Some(7_320);
        assert_eq!(
            transcript.reference(),
            "https://www.youtube.com/watch?v=abc&t=7s"
        );
    }

    #[test]
    fn a_transcript_hit_without_a_position_is_still_linkable() {
        // A document can match with no cue at all, if the phrase only survives
        // deduplication. Better a working link than a broken one.
        assert_eq!(
            hit("transcript").reference(),
            "https://www.youtube.com/watch?v=abc"
        );
    }

    #[test]
    fn the_seek_parameter_is_seconds_not_milliseconds() {
        // `&t=` takes seconds. Passing milliseconds would seek to roughly
        // 1000x the intended position - a plausible-looking link that lands
        // somewhere else entirely.
        let mut transcript = hit("transcript");
        transcript.start_ms = Some(94_160);
        assert!(transcript.reference().ends_with("&t=94s"));
    }
}
