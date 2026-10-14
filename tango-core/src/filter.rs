//! Which videos a harvest should keep.
//!
//! Inclusive and exclusive phrases, matched against the title, case
//! insensitively. Both may be given: "game of thrones" and not "trailer".
//!
//! The point is to apply this as early as possible. A v3 run filters a page
//! before the enrichment call that costs quota; a yt-dlp run filters the flat
//! listing before the 10-17s extraction. Filtering after either would save
//! nothing and cost a round trip per excluded video.
//!
//! Phrases rather than regular expressions, deliberately. A title filter is
//! nearly always a name or a topic, `ILIKE` covers it, and it composes with the
//! trigram index the schema already has on `videos.title`. A regular
//! expression here would be one more way for a harvest to behave differently
//! from what its author expected.

/// A title filter. `None` means "keep everything"; a `Some` with no phrases
/// behaves the same, so an all-excluded run and a filtered run never differ by
/// accident.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoFilter {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl VideoFilter {
    pub fn new(include: &[String], exclude: &[String]) -> Self {
        // Normalised once, here, so the matching below does not re-trim and
        // re-case on every video.
        let clean = |phrases: &[String]| {
            let mut out: Vec<String> = phrases
                .iter()
                .map(|p| p.trim().to_lowercase())
                .filter(|p| !p.is_empty())
                .collect();
            out.sort();
            out.dedup();
            out
        };
        Self {
            include: clean(include),
            exclude: clean(exclude),
        }
    }

    /// True when no filtering was asked for.
    pub fn is_empty(&self) -> bool {
        self.include.is_empty() && self.exclude.is_empty()
    }

    /// The normalised phrases, for callers that need them in SQL rather than
    /// in Rust - the transcript filter, where `LIMIT` has to count survivors.
    pub fn include_phrases(&self) -> &[String] {
        &self.include
    }

    pub fn exclude_phrases(&self) -> &[String] {
        &self.exclude
    }

    /// Whether a title survives the filter.
    ///
    /// An empty include list means "no opinion", so a video is kept unless an
    /// exclude phrase catches it.
    pub fn matches(&self, title: &str) -> bool {
        let haystack = title.to_lowercase();

        if !self.include.is_empty() && !self.include.iter().any(|p| haystack.contains(p)) {
            return false;
        }
        !self.exclude.iter().any(|p| haystack.contains(p))
    }

    /// A stable identity for the filter, stored alongside the waterline.
    ///
    /// A harvest that kept only Game of Thrones has *not* stored the videos
    /// below that filter, so an incremental run using a different filter must
    /// not stop at the same point - it would walk past an entire gap the way an
    /// unfiltered run correctly does not. Comparing this is what keeps the
    /// incremental boundary honest once filtering exists.
    pub fn identity(&self) -> String {
        if self.is_empty() {
            return "all".to_string();
        }
        format!("+{:?}-{:?}", self.include, self.exclude)
    }
}

impl std::fmt::Display for VideoFilter {
    /// Renders the filter the way it would be typed, so a log line and a
    /// command line look the same.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_empty() {
            return f.write_str("no filter (every video)");
        }
        let mut first = true;
        for p in &self.include {
            if !first {
                f.write_str(" and ")?;
            }
            first = false;
            write!(f, "title contains {p:?}")?;
        }
        for p in &self.exclude {
            if !first {
                f.write_str(" and ")?;
            }
            first = false;
            write!(f, "title does not contain {p:?}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phrases(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn an_empty_filter_keeps_everything() {
        let filter = VideoFilter::default();
        assert!(filter.is_empty());
        assert!(filter.matches("anything at all"));
        assert!(filter.matches(""));
    }

    #[test]
    fn blank_phrases_are_not_a_filter() {
        // `--include "  "` must not become a filter that keeps nothing.
        let filter = VideoFilter::new(&phrases(&["", "   "]), &phrases(&[""]));
        assert!(filter.is_empty());
        assert!(filter.matches("some title"));
    }

    #[test]
    fn include_requires_at_least_one_phrase() {
        let filter = VideoFilter::new(&phrases(&["game of thrones"]), &[]);
        assert!(filter.matches("Game of Thrones - the series"));
        assert!(!filter.matches("a different video"));
    }

    #[test]
    fn exclude_rejects_any_phrase() {
        let filter = VideoFilter::new(&[], &phrases(&["trailer"]));
        assert!(!filter.matches("Season 1 TRAILER"));
        assert!(filter.matches("Season 1 episode"));
    }

    #[test]
    fn include_and_exclude_combine() {
        // "this topic, but not the trailer for it" is the shape of a real rule.
        let filter = VideoFilter::new(&phrases(&["game of thrones"]), &phrases(&["trailer"]));
        assert!(filter.matches("Game of Thrones season 8 review"));
        assert!(!filter.matches("Game of Thrones season 8 trailer"));
        assert!(!filter.matches("something else entirely"));
    }

    #[test]
    fn matching_ignores_case_and_surrounding_phrase_whitespace() {
        let padded = phrases(&["  GAME OF THRONES  "]);
        let filter = VideoFilter::new(&padded, &[]);
        assert!(filter.matches("game of thrones explained"));
        assert!(filter.matches("Game Of Thrones Explained"));
    }

    #[test]
    fn duplicates_and_order_do_not_change_behaviour() {
        let a = VideoFilter::new(&phrases(&["b", "a", "a"]), &phrases(&["z", "z"]));
        let b = VideoFilter::new(&phrases(&["a", "b"]), &phrases(&["z"]));
        assert_eq!(a, b);
        // And the identity, which is what gets stored, is stable across them.
        assert_eq!(a.identity(), b.identity());
    }

    #[test]
    fn different_filters_have_different_identities() {
        // This is what stops an incremental run filtered to one topic from
        // stopping at the waterline written by a run filtered to another.
        let all = VideoFilter::default();
        let got = VideoFilter::new(&phrases(&["game of thrones"]), &[]);
        let not_trailers = VideoFilter::new(&[], &phrases(&["trailer"]));
        let got_no_trailers =
            VideoFilter::new(&phrases(&["game of thrones"]), &phrases(&["trailer"]));

        let identities = [
            all.identity(),
            got.identity(),
            not_trailers.identity(),
            got_no_trailers.identity(),
        ];
        for (i, a) in identities.iter().enumerate() {
            for (j, b) in identities.iter().enumerate() {
                assert_eq!(i == j, a == b, "collided: {a} == {b}");
            }
        }
    }

    #[test]
    fn a_phrase_matching_nothing_yields_an_empty_filter_not_an_impossible_one() {
        // A typo should reject everything and be noticed, not silently pass
        // everything through. These differ, and that is the point.
        let typo = VideoFilter::new(&phrases(&["gaem of thrones"]), &[]);
        assert!(!typo.matches("game of thrones explained"));
    }
}
