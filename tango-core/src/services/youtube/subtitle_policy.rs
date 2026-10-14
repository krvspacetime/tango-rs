//! Which caption track to fetch for a video, given what is available.
//!
//! Ported from `yt_subs/core/resolver.py` and `yt_subs/languages.py`, which
//! are pure functions over language sets with no I/O. That is what makes them
//! worth porting rather than shelling out for: the hard part of transcript
//! work is deciding *which* track to take, and that decision is a handful of
//! rules that are far easier to keep correct in one implementation than to
//! keep in sync across a process boundary.
//!
//! The rules, unchanged from the reference:
//!
//!   - `EXACT` considers only the code you asked for. `REGIONAL` also considers
//!     regional variants of it, sorted, with the exact code first.
//!   - An explicit variant list is tried in the order given, then regional
//!     discovery runs as a fallback.
//!   - The source policy decides which pool is consulted first, and the first
//!     candidate present in a pool wins. Candidate order breaks ties within a
//!     pool.
//!   - A language can be in both pools at once - YouTube reports automatic
//!     captions for languages that also have a manual track - so the policy
//!     order, not the language, is what decides.
//!   - Nothing resolvable yields an unresolved result, never a guess.

use std::collections::BTreeSet;
use std::fmt;

/// How far from the requested code a match may be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageMatch {
    /// Only the exact code. `en` will not match an `en-GB` track.
    Exact,
    /// The exact code first, then any regional variant of it, sorted.
    Regional,
}

impl fmt::Display for LanguageMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Exact => "exact",
            Self::Regional => "regional",
        })
    }
}

/// Which pool of tracks to consult, and in what order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleSourcePolicy {
    ManualOnly,
    AutoOnly,
    ManualThenAuto,
    AutoThenManual,
}

impl fmt::Display for SubtitleSourcePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ManualOnly => "manual_only",
            Self::AutoOnly => "auto_only",
            Self::ManualThenAuto => "manual_then_auto",
            Self::AutoThenManual => "auto_then_manual",
        })
    }
}

impl std::str::FromStr for SubtitleSourcePolicy {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "manual_only" => Ok(Self::ManualOnly),
            "auto_only" => Ok(Self::AutoOnly),
            "manual_then_auto" => Ok(Self::ManualThenAuto),
            "auto_then_manual" => Ok(Self::AutoThenManual),
            other => Err(format!(
                "{other:?} is not a source policy. Use manual_only, auto_only, \
                 manual_then_auto or auto_then_manual."
            )),
        }
    }
}

impl std::str::FromStr for LanguageMatch {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "exact" => Ok(Self::Exact),
            "regional" => Ok(Self::Regional),
            other => Err(format!(
                "{other:?} is not a language match mode. Use exact or regional."
            )),
        }
    }
}

/// How a track was made. Part of the transcript primary key, because it is the
/// largest quality signal there is and is not recoverable from the text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleSource {
    Manual,
    Auto,
}

impl SubtitleSource {
    /// The value stored in `video_transcripts.source`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
        }
    }
}

/// A rejection of a language request, reported rather than silently coerced.
///
/// These come from a CLI flag or a config file, so they are user-facing: a
/// language that quietly became something else is worse than a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageParseError {
    TooShort(String),
    VariantMismatch { requested: String, variant: String },
}

impl fmt::Display for LanguageParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(code) => write!(
                f,
                "invalid language code: {code:?}. Use languages='en' or languages={{'en': ['en-US']}}."
            ),
            Self::VariantMismatch { requested, variant } => write!(
                f,
                "variant {variant:?} is not valid for requested language {requested:?}; \
                 expected {requested:?} or a regional code like {requested}-US"
            ),
        }
    }
}

impl std::error::Error for LanguageParseError {}

/// One requested language, with the regional variants to try before falling
/// back to discovery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageSpec {
    pub requested: String,
    pub variants: Vec<String>,
}

impl LanguageSpec {
    /// A request with no variant list, e.g. `en`.
    pub fn new(requested: impl Into<String>) -> Result<Self, LanguageParseError> {
        let requested = requested.into();
        if requested.chars().count() < 2 {
            return Err(LanguageParseError::TooShort(requested));
        }
        Ok(Self {
            requested,
            variants: Vec::new(),
        })
    }

    /// A request with an explicit variant order, e.g. `en` with
    /// `["en-orig", "en-US"]`.
    ///
    /// Every variant must be the requested code or a regional form of it. The
    /// reference raises here rather than dropping the variant, and so does this:
    /// a variant that cannot match is a typo, and silently ignoring it would
    /// resolve to something the caller did not ask for.
    pub fn with_variants(
        requested: impl Into<String>,
        variants: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, LanguageParseError> {
        let mut spec = Self::new(requested)?;

        for raw in variants {
            let variant = raw.into();
            if !matches_requested(&spec.requested, &variant) {
                return Err(LanguageParseError::VariantMismatch {
                    requested: spec.requested,
                    variant,
                });
            }
            if !spec.variants.contains(&variant) {
                spec.variants.push(variant);
            }
        }

        Ok(spec)
    }

    pub fn has_variants(&self) -> bool {
        !self.variants.is_empty()
    }
}

fn matches_requested(requested: &str, variant: &str) -> bool {
    variant == requested || variant.starts_with(&format!("{requested}-"))
}

/// What a single request resolved to, or that it did not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSubtitle {
    pub requested: String,
    pub resolved: Option<String>,
    pub source: Option<SubtitleSource>,
}

impl ResolvedSubtitle {
    pub fn is_resolved(&self) -> bool {
        self.resolved.is_some()
    }
}

/// Appends `candidate` unless it is already present, preserving first-seen
/// order. The reference de-duplicates the same way, and it matters: a manual
/// and an automatic `en` would otherwise be offered twice under the same code.
fn push_unique(out: &mut Vec<String>, seen: &mut BTreeSet<String>, candidate: &str) {
    if seen.insert(candidate.to_string()) {
        out.push(candidate.to_string());
    }
}

/// The codes to try for `requested`, in order, from regional discovery alone.
///
/// The exact code first if it exists in either pool, then every regional
/// variant in sorted order. Sorted because the reference iterates a frozenset,
/// and an unsorted set would make resolution non-deterministic between runs.
fn regional_candidates_auto(
    requested: &str,
    manual: &BTreeSet<String>,
    auto: &BTreeSet<String>,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();

    if manual.contains(requested) || auto.contains(requested) {
        push_unique(&mut result, &mut seen, requested);
    }

    for candidate in manual.union(auto) {
        if candidate != requested && candidate.starts_with(&format!("{requested}-")) {
            push_unique(&mut result, &mut seen, candidate);
        }
    }

    result
}

/// Explicit variants first, then regional discovery.
fn merge_candidates(
    preferred: &[String],
    requested: &str,
    manual: &BTreeSet<String>,
    auto: &BTreeSet<String>,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();

    for candidate in preferred {
        push_unique(&mut result, &mut seen, candidate);
    }
    for candidate in regional_candidates_auto(requested, manual, auto) {
        push_unique(&mut result, &mut seen, &candidate);
    }

    result
}

fn candidates_for(
    spec: &LanguageSpec,
    manual: &BTreeSet<String>,
    auto: &BTreeSet<String>,
    language_match: LanguageMatch,
) -> Vec<String> {
    if language_match == LanguageMatch::Exact {
        return vec![spec.requested.clone()];
    }

    if spec.has_variants() {
        return merge_candidates(&spec.variants, &spec.requested, manual, auto);
    }

    regional_candidates_auto(&spec.requested, manual, auto)
}

/// Resolves every request against what a video actually has.
///
/// Availability is a set, so a language present in both pools is normal rather
/// than contradictory: the source policy decides which is taken, and candidate
/// order breaks ties inside one pool.
pub fn resolve_subtitles(
    requested: &[LanguageSpec],
    manual: &BTreeSet<String>,
    auto: &BTreeSet<String>,
    language_match: LanguageMatch,
    source_policy: SubtitleSourcePolicy,
) -> Vec<ResolvedSubtitle> {
    requested
        .iter()
        .map(|spec| {
            let candidates = candidates_for(spec, manual, auto, language_match);

            let pools: Vec<(SubtitleSource, &BTreeSet<String>)> = match source_policy {
                SubtitleSourcePolicy::ManualOnly => vec![(SubtitleSource::Manual, manual)],
                SubtitleSourcePolicy::AutoOnly => vec![(SubtitleSource::Auto, auto)],
                SubtitleSourcePolicy::ManualThenAuto => {
                    vec![
                        (SubtitleSource::Manual, manual),
                        (SubtitleSource::Auto, auto),
                    ]
                }
                SubtitleSourcePolicy::AutoThenManual => {
                    vec![
                        (SubtitleSource::Auto, auto),
                        (SubtitleSource::Manual, manual),
                    ]
                }
            };

            let hit = pools.iter().find_map(|(source, pool)| {
                candidates
                    .iter()
                    .find(|c| pool.contains(*c))
                    .map(|c| (c.clone(), *source))
            });

            match hit {
                Some((code, source)) => ResolvedSubtitle {
                    requested: spec.requested.clone(),
                    resolved: Some(code),
                    source: Some(source),
                },
                // Unresolved, never a guess. A caller that stores a
                // substitute here is storing a transcript nobody asked for
                // under a language it does not have.
                None => ResolvedSubtitle {
                    requested: spec.requested.clone(),
                    resolved: None,
                    source: None,
                },
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(codes: &[&str]) -> BTreeSet<String> {
        codes.iter().map(|c| c.to_string()).collect()
    }

    fn resolve_one(
        requested: &str,
        manual: &[&str],
        auto: &[&str],
        language_match: LanguageMatch,
        source_policy: SubtitleSourcePolicy,
    ) -> ResolvedSubtitle {
        let spec = LanguageSpec::new(requested).unwrap();
        resolve_subtitles(
            &[spec],
            &set(manual),
            &set(auto),
            language_match,
            source_policy,
        )
        .remove(0)
    }

    // --- exact vs regional ---

    #[test]
    fn exact_match_takes_the_requested_code_and_nothing_else() {
        let hit = resolve_one(
            "en",
            &["en-GB"],
            &[],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        // An en-GB track exists and would satisfy a regional request, but EXACT
        // must not silently hand back a track in a language nobody asked for.
        assert_eq!(hit.resolved, None);
    }

    #[test]
    fn regional_match_prefers_the_exact_code_then_sorts_variants() {
        let hit = resolve_one(
            "en",
            &["en-GB", "en"],
            &["en-AU"],
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        // en before en-AU before en-GB: the exact code wins, then sorted
        // regionals. Deterministic, because a set iterated unordered would
        // resolve differently between runs.
        assert_eq!(hit.resolved.as_deref(), Some("en"));
        assert_eq!(hit.source, Some(SubtitleSource::Manual));
    }

    #[test]
    fn regional_match_falls_through_to_the_first_variant_in_sorted_order() {
        let hit = resolve_one(
            "en",
            &[],
            &["en-US", "en-GB"],
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        // en-GB, not en-US. The reference iterates a frozenset and sorts, so
        // with no exact `en` track the alphabetically first regional variant
        // wins. Asserting en-US was a mistake in the test rather than a bug -
        // the sort is exactly what makes resolution reproducible.
        assert_eq!(hit.resolved.as_deref(), Some("en-GB"));
        assert_eq!(hit.source, Some(SubtitleSource::Auto));
    }

    // --- source policy ---

    #[test]
    fn manual_then_auto_prefers_a_human_track_when_both_exist() {
        // A language in both pools is normal: YouTube reports automatic
        // captions for languages that also have a manual track.
        let hit = resolve_one(
            "en",
            &["en"],
            &["en"],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        assert_eq!(hit.resolved.as_deref(), Some("en"));
        assert_eq!(hit.source, Some(SubtitleSource::Manual));
    }

    #[test]
    fn auto_then_manual_prefers_the_machine_track_when_both_exist() {
        let hit = resolve_one(
            "en",
            &["en"],
            &["en"],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::AutoThenManual,
        );
        assert_eq!(hit.source, Some(SubtitleSource::Auto));
    }

    #[test]
    fn manual_only_leaves_a_track_unresolved_rather_than_downgrading() {
        let hit = resolve_one(
            "en",
            &[],
            &["en"],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::ManualOnly,
        );
        // Auto-captions exist, but MANUAL_ONLY asked for a human track. Taking
        // the auto one would store a worse transcript under a policy that
        // forbade it.
        assert_eq!(hit.resolved, None);
        assert_eq!(hit.source, None);
    }

    #[test]
    fn auto_only_ignores_a_better_manual_track() {
        let hit = resolve_one(
            "en",
            &["en"],
            &["en"],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::AutoOnly,
        );
        assert_eq!(hit.source, Some(SubtitleSource::Auto));
    }

    #[test]
    fn a_source_policy_still_falls_back_to_the_other_pool() {
        let hit = resolve_one(
            "en",
            &[],
            &["en"],
            LanguageMatch::Exact,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        assert_eq!(hit.resolved.as_deref(), Some("en"));
        assert_eq!(hit.source, Some(SubtitleSource::Auto));
    }

    // --- explicit variants ---

    #[test]
    fn variants_are_tried_in_the_order_given() {
        let spec = LanguageSpec::with_variants("en", ["en-US", "en-GB"]).unwrap();
        let hit = resolve_subtitles(
            &[spec],
            &set(&["en-GB", "en-US"]),
            &set(&[]),
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        )
        .remove(0);
        // en-GB exists but en-US was asked for first, so en-US wins. A set
        // would have picked either.
        assert_eq!(hit.resolved.as_deref(), Some("en-US"));
    }

    #[test]
    fn variants_fall_back_to_regional_discovery() {
        let spec = LanguageSpec::with_variants("en", ["en-US"]).unwrap();
        let hit = resolve_subtitles(
            &[spec],
            &set(&[]),
            &set(&["en-AU"]),
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        )
        .remove(0);
        // en-US was not available, so discovery found en-AU instead.
        assert_eq!(hit.resolved.as_deref(), Some("en-AU"));
    }

    #[test]
    fn en_orig_is_offered_as_a_regional_variant_of_english() {
        // yt-dlp reports `en-orig` for the original ASR track before
        // translation, and it starts with `en-`, so regional discovery offers
        // it. Observed in the dev database: a real video reports
        // auto_langs ["en", "en-orig"].
        let spec = LanguageSpec::with_variants("en", ["en-orig"]).unwrap();
        let hit = resolve_subtitles(
            &[spec],
            &set(&[]),
            &set(&["en", "en-orig"]),
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        )
        .remove(0);
        assert_eq!(hit.resolved.as_deref(), Some("en-orig"));
    }

    // --- unresolved ---

    #[test]
    fn an_absent_language_is_unresolved_not_substituted() {
        let hit = resolve_one(
            "de",
            &["en"],
            &["es"],
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        assert_eq!(hit.resolved, None);
        assert_eq!(hit.source, None);
        assert_eq!(hit.requested, "de");
        // The requested code is preserved even when unresolved, so a caller can
        // report what it asked for and could not get.
        assert!(!hit.is_resolved());
    }

    #[test]
    fn a_video_with_no_captions_resolves_to_nothing() {
        let hit = resolve_one(
            "en",
            &[],
            &[],
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        assert!(!hit.is_resolved());
    }

    #[test]
    fn several_requests_resolve_independently_and_keep_their_order() {
        let specs = vec![
            LanguageSpec::new("en").unwrap(),
            LanguageSpec::new("de").unwrap(),
            LanguageSpec::new("fr").unwrap(),
        ];
        let hits = resolve_subtitles(
            &specs,
            &set(&["en"]),
            &set(&["fr"]),
            LanguageMatch::Regional,
            SubtitleSourcePolicy::ManualThenAuto,
        );
        let summary: Vec<(&str, Option<&str>)> = hits
            .iter()
            .map(|h| (h.requested.as_str(), h.resolved.as_deref()))
            .collect();
        assert_eq!(
            summary,
            vec![("en", Some("en")), ("de", None), ("fr", Some("fr"))]
        );
    }

    // --- request validation ---

    #[test]
    fn a_one_character_language_code_is_rejected() {
        assert_eq!(
            LanguageSpec::new("e").unwrap_err(),
            LanguageParseError::TooShort("e".into())
        );
    }

    #[test]
    fn a_variant_from_another_language_is_rejected_rather_than_dropped() {
        // Silently dropping it would resolve to something else entirely and
        // look like it worked.
        let err = LanguageSpec::with_variants("en", ["de-DE"]).unwrap_err();
        assert_eq!(
            err,
            LanguageParseError::VariantMismatch {
                requested: "en".into(),
                variant: "de-DE".into()
            }
        );
    }

    #[test]
    fn duplicate_variants_collapse() {
        let spec = LanguageSpec::with_variants("en", ["en-US", "en-US"]).unwrap();
        assert_eq!(spec.variants, vec!["en-US".to_string()]);
    }

    #[test]
    fn the_source_stored_matches_the_primary_key() {
        // `source` is part of the transcript primary key, so these strings are
        // on-disk values, not display text.
        assert_eq!(SubtitleSource::Manual.as_str(), "manual");
        assert_eq!(SubtitleSource::Auto.as_str(), "auto");
    }

    #[test]
    fn the_policy_names_match_the_reference_cli() {
        // These are the strings a user types, so they are a contract.
        assert_eq!(SubtitleSourcePolicy::ManualOnly.to_string(), "manual_only");
        assert_eq!(SubtitleSourcePolicy::AutoOnly.to_string(), "auto_only");
        assert_eq!(
            SubtitleSourcePolicy::ManualThenAuto.to_string(),
            "manual_then_auto"
        );
        assert_eq!(
            SubtitleSourcePolicy::AutoThenManual.to_string(),
            "auto_then_manual"
        );
    }

    #[test]
    fn policy_names_parse_back_to_themselves() {
        // Round-trip, because the CLI takes the Display form as input. A
        // mismatch would make --source reject a value the docs advertise.
        for policy in [
            SubtitleSourcePolicy::ManualOnly,
            SubtitleSourcePolicy::AutoOnly,
            SubtitleSourcePolicy::ManualThenAuto,
            SubtitleSourcePolicy::AutoThenManual,
        ] {
            let parsed: SubtitleSourcePolicy = policy.to_string().parse().unwrap();
            assert_eq!(parsed, policy);
        }
    }

    #[test]
    fn an_unknown_policy_name_is_refused_with_the_valid_set() {
        let err = "whatever".parse::<SubtitleSourcePolicy>().unwrap_err();
        assert!(
            err.contains("manual_then_auto"),
            "should list the options: {err}"
        );

        assert!("nope".parse::<LanguageMatch>().is_err());
        assert_eq!(
            "exact".parse::<LanguageMatch>().unwrap(),
            LanguageMatch::Exact
        );
        assert_eq!(
            "regional".parse::<LanguageMatch>().unwrap(),
            LanguageMatch::Regional
        );
    }
}
