//! Which videos a transcript pass should attempt.
//!
//! Transcripts are the expensive part of this tool — roughly 12s a video, most
//! of it a yt-dlp call — so narrowing what gets fetched is worth more here than
//! anywhere else. Everything is optional and everything combines, so
//! `--channel @a --tab shorts` and `--include "game of thrones"` are both just
//! restrictions on one query.
//!
//! Deliberately not a single required channel argument, unlike the first
//! version. A run scoped to a list of ids has no channel to name, and forcing
//! one made the obvious command - retry these five videos - impossible.
//!
//! One asymmetry worth stating, because it makes `--tab` look broken: only the
//! yt-dlp backend records a channel tab. The Data API has no notion of tabs, so
//! a v3 harvest leaves `source_tab` NULL and `--tab` matches nothing. On the dev
//! database, 528 of 544 videos have a NULL tab for exactly that reason.

use crate::filter::VideoFilter;

/// Restricts which videos a per-video pass considers.
///
/// Named for transcripts because that is the pass it was written for, then
/// shared with chapters: both are "one yt-dlp call per harvested video, in
/// newest-first order", so the same channel/id/tab/title/duration scope
/// applies unchanged. [`TranscriptFilter`] is an alias kept so existing
/// callers and docs do not have to change.
#[derive(Debug, Clone, Default)]
pub struct VideoScope {
    /// Channel `UC...` ids or `@handles`. Empty means every channel.
    pub channels: Vec<String>,
    /// Specific video ids. Empty means no restriction.
    pub ids: Vec<String>,
    /// `source_tab` values: `videos`, `shorts`, `live`, `playlists`.
    pub tabs: Vec<String>,
    /// Title phrases, shared with the channel harvest's filter.
    pub title: VideoFilter,
    /// Bounds on `duration_seconds`, which the v3 backend fills from ISO 8601
    /// and yt-dlp from its own field, so it is populated either way.
    pub min_duration: Option<u32>,
    pub max_duration: Option<u32>,
}

impl std::fmt::Display for VideoScope {
    /// Renders like the command line that would produce it, so a log line can
    /// be pasted back into a shell.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut parts: Vec<String> = Vec::new();
        if !self.channels.is_empty() {
            parts.push(format!("channel {}", self.channels.join(" channel ")));
        }
        if !self.ids.is_empty() {
            parts.push(format!("--id {}", self.ids.join(" --id ")));
        }
        if !self.tabs.is_empty() {
            parts.push(format!("--tab {}", self.tabs.join(" --tab ")));
        }
        for p in self.title.include_phrases() {
            parts.push(format!("--include {p:?}"));
        }
        for p in self.title.exclude_phrases() {
            parts.push(format!("--exclude {p:?}"));
        }
        if let Some(d) = self.min_duration {
            parts.push(format!("--min-duration {d}"));
        }
        if let Some(d) = self.max_duration {
            parts.push(format!("--max-duration {d}"));
        }
        f.write_str(&parts.join(" "))
    }
}

impl VideoScope {
    pub fn new(
        channel: Option<&str>,
        ids: &[String],
        tabs: &[String],
        include: &[String],
        exclude: &[String],
        min_duration: Option<u32>,
        max_duration: Option<u32>,
    ) -> Self {
        Self {
            channels: channel.into_iter().map(str::to_string).collect(),
            ids: ids.to_vec(),
            tabs: tabs.to_vec(),
            title: VideoFilter::new(include, exclude),
            min_duration,
            max_duration,
        }
    }

    /// True when nothing was asked for, so a run spans the whole database.
    pub fn is_empty(&self) -> bool {
        self.channels.is_empty()
            && self.ids.is_empty()
            && self.tabs.is_empty()
            && self.title.is_empty()
            && self.min_duration.is_none()
            && self.max_duration.is_none()
    }

    /// The `WHERE` fragment and its bind values.
    ///
    /// The fragment and the placeholders are built together so the two cannot
    /// disagree, which is a class of bug this project has met twice now. Every
    /// value is bound; the only thing interpolated is a fixed fragment per
    /// clause.
    pub fn where_clause(&self) -> (String, Vec<sea_orm::Value>) {
        let mut parts: Vec<String> = Vec::new();
        let mut values: Vec<sea_orm::Value> = Vec::new();

        if !self.channels.is_empty() {
            let mut clauses = Vec::new();
            for channel in &self.channels {
                values.push(channel.clone().into());
                let n = values.len();
                // An id or a handle, as `status` and `categorize` both do.
                clauses.push(format!("(v.channel_id = ${n} OR c.handle = ${n})"));
            }
            parts.push(format!("({})", clauses.join(" OR ")));
        }

        if !self.ids.is_empty() {
            let mut clauses = Vec::new();
            for id in &self.ids {
                values.push(id.clone().into());
                clauses.push(format!("v.id = ${}", values.len()));
            }
            parts.push(format!("({})", clauses.join(" OR ")));
        }

        if !self.tabs.is_empty() {
            let mut clauses = Vec::new();
            for tab in &self.tabs {
                values.push(tab.clone().into());
                clauses.push(format!("v.source_tab = ${}", values.len()));
            }
            parts.push(format!("({})", clauses.join(" OR ")));
        }

        if let Some(min) = self.min_duration {
            values.push((min as i64).into());
            parts.push(format!("v.duration_seconds >= ${}", values.len()));
        }
        if let Some(max) = self.max_duration {
            values.push((max as i64).into());
            parts.push(format!("v.duration_seconds <= ${}", values.len()));
        }

        // Title phrases go into SQL rather than being applied in Rust, because
        // `LIMIT` has to count *surviving* videos. Filtering after the query
        // would return fewer than asked-for whenever the filter is selective,
        // which is exactly when you asked for more.
        //
        // ILIKE '%x%' is the same case-insensitive "contains" the Rust filter
        // does, and the existing `videos_title_trgm_idx` serves it, so the two
        // do not need to agree by luck.
        for phrase in self.title.include_phrases() {
            values.push(format!("%{}%", escape_like(phrase)).into());
            parts.push(format!("v.title ILIKE ${} ESCAPE '\\'", values.len()));
        }
        for phrase in self.title.exclude_phrases() {
            values.push(format!("%{}%", escape_like(phrase)).into());
            parts.push(format!("NOT (v.title ILIKE ${} ESCAPE '\\')", values.len()));
        }

        if parts.is_empty() {
            (String::new(), values)
        } else {
            (format!(" AND {}", parts.join(" AND ")), values)
        }
    }
}

/// Compatibility alias: the transcript pass still names its scope this way.
pub type TranscriptFilter = VideoScope;

/// Escapes the LIKE wildcards in a user-supplied phrase.
///
/// Without this, a phrase containing `%` matches everything and a phrase
/// containing `_` matches any character - a filter that silently widens is
/// worse than one that errors.
fn escape_like(phrase: &str) -> String {
    phrase
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn an_unrestricted_filter_adds_nothing() {
        let f = TranscriptFilter::new(None, &[], &[], &[], &[], None, None);
        assert!(f.is_empty());
        let (clause, values) = f.where_clause();
        assert!(clause.is_empty());
        assert!(values.is_empty());
    }

    #[test]
    fn a_channel_alone_might_be_an_id_or_a_handle() {
        let f = TranscriptFilter::new(Some("@veritasium"), &[], &[], &[], &[], None, None);
        assert!(!f.is_empty());
        let (clause, values) = f.where_clause();
        assert!(clause.contains("v.channel_id = $1 OR c.handle = $1"));
        assert_eq!(values.len(), 1);
    }

    #[test]
    fn several_channels_or_they_reproduce_placeholder_order() {
        let f = TranscriptFilter::new(None, &[], &[], &[], &[], None, None);
        let mut multi = f;
        multi.channels = s(&["@a", "@b", "@c"]);
        let (clause, values) = multi.where_clause();
        assert!(clause.contains("$1"));
        assert!(clause.contains("$2"));
        assert!(clause.contains("$3"));
        assert_eq!(values.len(), 3, "a placeholder with no bound value");
    }

    #[test]
    fn filters_combine_and_bind_in_order() {
        let mut f = TranscriptFilter::default();
        f.channels = s(&["@a"]);
        f.ids = s(&["x", "y"]);
        f.tabs = s(&["shorts"]);
        f.min_duration = Some(60);
        f.max_duration = Some(600);

        let (clause, values) = f.where_clause();
        assert!(clause.starts_with(" AND "));
        assert!(clause.contains("duration_seconds >= $5"));
        assert!(clause.contains("duration_seconds <= $6"));
        assert_eq!(values.len(), 6);
        // sea-orm binds an i64 as BigInt, which is what the duration columns
        // are compared against. Asserting the variant is the point: a mismatch
        // here would be a runtime cast error, not a compile error.
        assert_eq!(values[4], sea_orm::Value::BigInt(Some(60)));
        assert_eq!(values[5], sea_orm::Value::BigInt(Some(600)));
    }

    #[test]
    fn a_filter_of_only_ids_needs_no_channel() {
        // The case that the old required-channel argument made impossible.
        let f = TranscriptFilter::new(None, &s(&["abc", "def"]), &[], &[], &[], None, None);
        assert!(!f.is_empty());
        let (clause, _) = f.where_clause();
        assert!(clause.contains("v.id = $1"));
        assert!(clause.contains("v.id = $2"));
    }

    #[test]
    fn title_phrases_reach_the_query_rather_than_rust() {
        // Because LIMIT counts survivors; filtering in Rust after the query
        // would return fewer than asked-for whenever the filter is selective.
        let f = TranscriptFilter::new(
            None,
            &[],
            &[],
            &s(&["game of thrones"]),
            &s(&["trailer"]),
            None,
            None,
        );
        let (clause, values) = f.where_clause();
        assert!(clause.contains("v.title ILIKE $1"));
        assert!(clause.contains("NOT (v.title ILIKE $2"));
        assert_eq!(values[0], "%game of thrones%".into());
        assert_eq!(values[1], "%trailer%".into());
    }

    #[test]
    fn like_wildcards_in_a_phrase_are_escaped() {
        // A phrase containing % would otherwise match every video, which is a
        // filter that silently widens rather than one that reports an error.
        assert_eq!(escape_like("100%"), "100\\%");
        assert_eq!(escape_like("a_b"), "a\\_b");
        assert_eq!(escape_like(r"a\b"), r"a\\b");
    }

    #[test]
    fn an_unterminated_phrase_is_escaped_too() {
        let f = TranscriptFilter::new(None, &[], &[], &[], &s(&["back\\slash"]), None, None);
        let (_, values) = f.where_clause();
        assert_eq!(values[0], "%back\\\\slash%".into());
    }
}
