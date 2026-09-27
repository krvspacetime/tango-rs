//! Driving a transcript pass over a channel's harvested videos.
//!
//! A separate command rather than something a harvest triggers, for the same
//! reason `categorize` is: transcripts cost a yt-dlp call per video, and a
//! `--backend v3` run that quietly shelled out to yt-dlp would make the
//! backend choice a lie and hide a network cost.
//!
//! The cost model, measured on 2026-09-27 and the reason for the shape of this
//! loop: discovery and fetch are two separate yt-dlp invocations, because
//! `--dump-json` and `--list-subs` both put yt-dlp into an information-only
//! mode in which `--write-subs` writes nothing. A fetch is ~11s.
//!
//! So the loop is:
//!
//!   1. skip anything the Data API already said has no captions - the one
//!      value that saves a call
//!   2. use stored availability when there is any, otherwise spend one call
//!      discovering it and *store it*, so this is paid once per video ever
//!   3. resolve the request against what is actually available
//!   4. fetch, parse, store
//!
//! Everything is keyed on (video, language, source), so a re-run refreshes
//! rather than duplicating, and `--skip-existing` turns it into a resume.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use crate::models::youtube::SubtitleAvailability;
use crate::services::db::{DbService, TranscriptTarget};
use crate::services::youtube::subtitle_policy::{
    LanguageMatch, LanguageParseError, LanguageSpec, ResolvedSubtitle, SubtitleSource,
    SubtitleSourcePolicy, resolve_subtitles,
};
use crate::services::youtube::ytdlp::YtdlpBackend;
use crate::transcript::{deduplicate_blocks, parse_vtt_cues};

/// How far to let a run get before stopping, and what to ask for.
pub struct TranscriptOptions {
    pub limit: u64,
    pub languages: Vec<String>,
    pub source_policy: SubtitleSourcePolicy,
    pub language_match: LanguageMatch,
    pub skip_existing: bool,
    /// Report what would happen using only what is already stored. No YouTube,
    /// no writes.
    pub dry_run: bool,
}

/// What a run did. Every counter is a separate outcome because they mean
/// different things to a caller deciding whether to re-run.
#[derive(Debug, Default)]
pub struct TranscriptReport {
    pub targeted: u64,
    pub discovered: u64,
    pub resolved: u64,
    pub unresolved: u64,
    pub fetched: u64,
    pub failed: u64,
    /// Fetches a `--dry-run` would make. Counted rather than listed, because
    /// each one is already reported on its own line as the run reaches it.
    pub planned: u64,
}

fn watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

/// Scratch directory for the caption files yt-dlp writes.
fn scratch_dir() -> PathBuf {
    std::env::temp_dir().join("tango-rs-transcript")
}

pub struct TranscriptRunner {
    backend: YtdlpBackend,
    db: Arc<DbService>,
}

impl TranscriptRunner {
    pub fn new(db: Arc<DbService>, ytdlp_path: PathBuf) -> Self {
        Self {
            backend: YtdlpBackend::new(ytdlp_path),
            db,
        }
    }

    /// Fetches and indexes transcripts for a channel's videos.
    ///
    /// `channel` is a `UC...` id or an `@handle`; URLs are reduced to one of
    /// those by the caller, as `categorize` does.
    pub async fn run(
        &self,
        channel: &str,
        options: &TranscriptOptions,
    ) -> anyhow::Result<TranscriptReport> {
        let start = Instant::now();
        let specs = parse_languages(&options.languages)?;

        let targets = self
            .db
            .transcript_targets(channel, options.limit, options.skip_existing)
            .await?;
        let mut report = TranscriptReport {
            targeted: targets.len() as u64,
            ..Default::default()
        };

        if targets.is_empty() {
            eprintln!(
                "[summary] {channel}: no videos to attempt ({:.1?}). Harvest the channel first, or \
                 every video it knows about is marked as having no captions.",
                start.elapsed()
            );
            return Ok(report);
        }

        eprintln!(
            "[transcript] {channel}: {} video(s) to attempt, languages [{}], policy {}, match {}",
            report.targeted,
            // The resolved specs, not the raw flags: with no --lang the list is
            // empty and the default to `en` happens during parsing, so logging
            // the flags would say "languages []" and mean English.
            specs
                .iter()
                .map(|s| s.requested.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            options.source_policy,
            options.language_match
        );

        for (position, target) in targets.iter().enumerate() {
            let prefix = format!("[{}/{}]", position + 1, targets.len());
            self.handle_target(target, &specs, options, &mut report, &prefix)
                .await;
        }

        self.report(&report, start.elapsed());
        Ok(report)
    }

    async fn handle_target(
        &self,
        target: &TranscriptTarget,
        specs: &[LanguageSpec],
        options: &TranscriptOptions,
        report: &mut TranscriptReport,
        prefix: &str,
    ) {
        // Step 1: what tracks exist. Stored if we have ever looked, otherwise
        // one call - and stored afterwards, so the next run skips it.
        let availability = match &target.availability {
            Some(known) => known.clone(),
            None => {
                if options.dry_run {
                    eprintln!(
                        "{prefix} {}: no stored availability; a real run would discover it first",
                        target.id
                    );
                    return;
                }
                match self
                    .backend
                    .subtitle_availability(&watch_url(&target.id))
                    .await
                {
                    Ok(found) => {
                        report.discovered += 1;
                        if let Err(e) = self.db.save_subtitle_availability(&target.id, &found).await
                        {
                            eprintln!(
                                "{prefix} {}: could not store availability: {e:#}",
                                target.id
                            );
                        }
                        found
                    }
                    Err(e) => {
                        report.failed += 1;
                        let _ = self.db.set_transcript_status(&target.id, "failed").await;
                        eprintln!("{prefix} {}: discovery failed: {e:#}", target.id);
                        return;
                    }
                }
            }
        };

        // Step 2: what to fetch. Unresolved stays unresolved - no substitute.
        let (manual, auto) = availability_sets(&availability);
        let resolved = resolve_subtitles(
            specs,
            &manual,
            &auto,
            options.language_match,
            options.source_policy,
        );

        let wanted: Vec<ResolvedSubtitle> = resolved
            .iter()
            .filter(|r| r.is_resolved())
            .cloned()
            .collect();

        for miss in resolved.iter().filter(|r| !r.is_resolved()) {
            report.unresolved += 1;
            eprintln!(
                "{prefix} {}: no track for {:?} (manual: {}, auto: {})",
                target.id,
                miss.requested,
                join_or_none(&availability.manual_langs),
                join_or_none(&availability.auto_langs)
            );
        }

        if wanted.is_empty() {
            if !options.dry_run {
                let _ = self
                    .db
                    .set_transcript_status(&target.id, "no_transcript")
                    .await;
            }
            return;
        }
        report.resolved += wanted.len() as u64;

        // Step 3: fetch, parse, store.
        for hit in &wanted {
            let (Some(lang), Some(source)) = (hit.resolved.as_deref(), hit.source) else {
                continue;
            };

            if options.dry_run {
                report.planned += 1;
                eprintln!(
                    "{prefix} {}: would fetch {lang} ({})",
                    target.id,
                    source.as_str()
                );
                continue;
            }

            match self.fetch_one(&target.id, lang, source).await {
                Ok(count) => {
                    report.fetched += 1;
                    eprintln!(
                        "{prefix} {}: stored {lang} ({source:?}), {count} cue(s)",
                        target.id
                    );
                }
                Err(e) => {
                    report.failed += 1;
                    let _ = self.db.set_transcript_status(&target.id, "failed").await;
                    eprintln!("{prefix} {}: {lang} ({source:?}) failed: {e:#}", target.id);
                }
            }
        }
    }

    /// One video, one language, one source.
    async fn fetch_one(
        &self,
        video_id: &str,
        lang: &str,
        source: SubtitleSource,
    ) -> anyhow::Result<usize> {
        let vtt = self
            .backend
            .fetch_subtitle(&watch_url(video_id), video_id, lang, source, &scratch_dir())
            .await?;

        let cues = parse_vtt_cues(&vtt);
        if cues.is_empty() {
            anyhow::bail!("the caption file parsed to no cues");
        }
        let document = deduplicate_blocks(&cues.iter().map(|c| c.text.clone()).collect::<Vec<_>>());

        self.db
            .save_transcript(video_id, lang, source.as_str(), &cues, &document)
            .await?;
        let _ = self.db.set_transcript_status(video_id, "fetched").await;
        Ok(cues.len())
    }

    fn report(&self, report: &TranscriptReport, elapsed: std::time::Duration) {
        if report.planned > 0 {
            eprintln!(
                "[summary] would fetch {} transcript(s) for {} video(s) ({:.1?}) - dry run, nothing written",
                report.planned, report.targeted, elapsed
            );
        }
        eprintln!(
            "[summary] transcript: {} targeted, {} discovered, {} resolved, {} unresolved, \
             {} fetched, {} failed ({:.1?})",
            report.targeted,
            report.discovered,
            report.resolved,
            report.unresolved,
            report.fetched,
            report.failed,
            elapsed
        );
    }
}

fn availability_sets(availability: &SubtitleAvailability) -> (BTreeSet<String>, BTreeSet<String>) {
    (
        availability.manual_langs.iter().cloned().collect(),
        availability.auto_langs.iter().cloned().collect(),
    )
}

fn join_or_none(values: &[String]) -> String {
    if values.is_empty() {
        "none".to_string()
    } else {
        values.join(",")
    }
}

/// Parses the `--lang` flags into validated specs.
///
/// Two forms, matching the shapes the reference accepts:
///
///   `--lang en`                  a plain request
///   `--lang "en:en-orig,en-US"`  an explicit variant order, tried first
///
/// The variant form matters more than it looks. `en-orig` is yt-dlp's marker
/// for the original ASR track before translation, and a video in the dev
/// database reports both `en` and `en-orig`. Without a way to prefer one,
/// regional discovery picks alphabetically and you get whichever it reached
/// first.
///
/// Refusing a malformed request here rather than coercing it: a language that
/// quietly became something else is worse than a clear error, since the run
/// would report success having fetched a transcript nobody asked for.
pub fn parse_languages(requested: &[String]) -> anyhow::Result<Vec<LanguageSpec>> {
    if requested.is_empty() {
        return Ok(vec![LanguageSpec::new("en")?]);
    }
    requested.iter().map(|raw| Ok(parse_one(raw)?)).collect()
}

fn parse_one(raw: &str) -> Result<LanguageSpec, LanguageParseError> {
    match raw.split_once(':') {
        None => LanguageSpec::new(raw.trim()),
        Some((requested, variants)) => LanguageSpec::with_variants(
            requested.trim(),
            variants.split(',').map(str::trim).filter(|s| !s.is_empty()),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_languages_requested_defaults_to_english() {
        let specs = parse_languages(&[]).unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].requested, "en");
    }

    #[test]
    fn requested_languages_keep_their_order() {
        // Order is the preference order the resolver walks.
        let specs = parse_languages(&["de".to_string(), "en".to_string()]).unwrap();
        let order: Vec<&str> = specs.iter().map(|s| s.requested.as_str()).collect();
        assert_eq!(order, vec!["de", "en"]);
    }

    #[test]
    fn a_malformed_language_is_refused_rather_than_coerced() {
        assert!(parse_languages(&["x".to_string()]).is_err());
    }

    #[test]
    fn a_variant_order_can_be_given_inline() {
        // Needed to prefer en-orig, yt-dlp's marker for the pre-translation
        // ASR track, over a plain en.
        let specs = parse_languages(&["en:en-orig,en-US".to_string()]).unwrap();
        assert_eq!(specs[0].requested, "en");
        assert_eq!(specs[0].variants, vec!["en-orig", "en-US"]);
    }

    #[test]
    fn a_variant_from_another_language_is_refused() {
        // Silently dropping it would resolve to something else entirely and
        // still look like it worked.
        let err = parse_languages(&["en:de-DE".to_string()]).unwrap_err();
        assert!(
            err.to_string().contains("de-DE"),
            "should name the variant: {err}"
        );
    }

    #[test]
    fn a_trailing_comma_does_not_become_an_empty_variant() {
        let specs = parse_languages(&["en:en-US,".to_string()]).unwrap();
        assert_eq!(specs[0].variants, vec!["en-US"]);
    }

    #[test]
    fn an_empty_track_list_is_reported_as_none_not_blank() {
        assert_eq!(join_or_none(&[]), "none");
        assert_eq!(join_or_none(&["en".to_string()]), "en");
    }

    #[test]
    fn availability_becomes_independent_sets() {
        // A language in both pools is normal, and the policy decides between
        // them, so the two sets must not alias each other.
        let availability = SubtitleAvailability {
            manual_langs: vec!["en".to_string()],
            auto_langs: vec!["en".to_string(), "es".to_string()],
        };
        let (manual, auto) = availability_sets(&availability);
        assert!(manual.contains("en"));
        assert!(auto.contains("en"));
        assert!(!manual.contains("es"));
    }
}
