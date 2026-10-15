//! Driving a transcript pass over a channel's harvested videos.
//!
//! A separate command rather than something a harvest triggers, for the same
//! reason `categorize` is: transcripts cost a yt-dlp call per video, and a
//! `--backend v3` run that quietly shelled out to yt-dlp would make the
//! backend choice a lie and hide a network cost.
//!
//! The cost model, measured on 2026-09-28 and the reason for the shape of this
//! loop. A transcript pass makes **one** yt-dlp call per video, the discovery
//! that lists the available tracks - and that call also hands back a signed
//! `timedtext` URL for every WebVTT track, so downloading the file is an
//! ordinary GET rather than a second subprocess.
//!
//! An earlier version spent two yt-dlp calls per video, because `--dump-json`
//! and `--list-subs` both put yt-dlp into an information-only mode in which
//! `--write-subs` writes nothing, so a fetch had to be a separate invocation.
//! It worked, and was ~20x slower than it needed to be: ~700ms for the GET
//! against ~15s for a yt-dlp fetch that re-extracts the YouTube webpage to
//! find a URL the payload already contained. Ten videos went from 285s to 108s
//! on the pass that populates the URLs, and to 17s on the next.
//!
//! So the loop is:
//!
//!   1. skip anything the Data API already said has no captions - the one
//!      value that saves a call
//!   2. use stored availability - and the signed URLs in it - when there are
//!      any, otherwise spend one call discovering them and **store that**, so
//!      the cost is paid once per video rather than once per run
//!   3. resolve the request against what is actually available
//!   4. fetch over HTTP, parse, store
//!
//! The stored URLs expire, about six hours out. That is the trade for not
//! paying a second subprocess: a run the next morning rediscovers, and costs
//! what the first run costs rather than what the second one did.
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
use crate::transcript::fetch::{fetch_caption, is_recoverable};
use crate::transcript::{
    deduplicate_blocks, deduplicate_cues, merge_cues_into_utterances, parse_vtt_cues,
};
use crate::transcript_filter::TranscriptFilter;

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
    // Wall time by phase, in seconds. A run against a remote database is
    // dominated by something other than YouTube, and without this the summary
    // cannot say what. Measured 2026-09-28 over 50 videos: 265s of yt-dlp,
    // 35s of HTTP, and roughly 1000s of database writes.
    pub discovery_seconds: f64,
    pub fetch_seconds: f64,
    pub store_seconds: f64,
}

fn watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

pub struct TranscriptRunner {
    backend: YtdlpBackend,
    db: Arc<DbService>,
}

impl TranscriptRunner {
    pub fn new(
        db: Arc<DbService>,
        ytdlp_path: PathBuf,
        timeout: Option<std::time::Duration>,
    ) -> Self {
        Self {
            backend: YtdlpBackend::with_timeout(ytdlp_path, timeout),
            db,
        }
    }

    /// Fetches and indexes transcripts for the videos the filter selects.
    pub async fn run(
        &self,
        filter: &TranscriptFilter,
        options: &TranscriptOptions,
    ) -> anyhow::Result<TranscriptReport> {
        let start = Instant::now();
        let specs = parse_languages(&options.languages)?;

        let targets = self
            .db
            .transcript_targets(filter, options.limit, options.skip_existing)
            .await?;
        let mut report = TranscriptReport {
            targeted: targets.len() as u64,
            ..Default::default()
        };

        if targets.is_empty() {
            eprintln!(
                "[summary] no videos matched ({:.1?}). Check the filter, harvest the channel \
                 first, or note that videos the Data API reports as caption-less are skipped.",
                start.elapsed()
            );
            return Ok(report);
        }

        eprintln!(
            "[transcript] {} video(s) to attempt, languages [{}], policy {}, match {}",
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
                let discovery = Instant::now();
                match self
                    .backend
                    .subtitle_availability(&watch_url(&target.id))
                    .await
                {
                    Ok(found) => {
                        report.discovered += 1;
                        report.discovery_seconds += discovery.elapsed().as_secs_f64();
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

            match self
                .fetch_one(&target.id, lang, source, &availability, report)
                .await
            {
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
    ///
    /// Prefers the URL already stored alongside the availability. Those URLs
    /// are signed and expire, so one recorded earlier fails rather than
    /// returning the wrong content - which is a signal to rediscover, not to
    /// give up.
    async fn fetch_one(
        &self,
        video_id: &str,
        lang: &str,
        source: SubtitleSource,
        availability: &SubtitleAvailability,
        report: &mut TranscriptReport,
    ) -> anyhow::Result<usize> {
        let stored = availability
            .tracks
            .iter()
            .find(|t| t.lang == lang && t.source == source.as_str())
            .map(|t| t.url.clone());

        let vtt = match stored {
            Some(url) => {
                let started = Instant::now();
                let outcome = fetch_caption(&url).await;
                report.fetch_seconds += started.elapsed().as_secs_f64();
                match outcome {
                    Ok(vtt) => vtt,
                    Err(e) if is_recoverable(&e) => {
                        eprintln!(
                            "[transcript] {video_id}: stored {lang} URL unusable ({e}); rediscovering"
                        );
                        self.rediscover(video_id, lang, source, report).await?
                    }
                    Err(e) => return Err(anyhow::anyhow!("{e}")),
                }
            }
            // A row written before URLs were stored, or one whose payload had
            // no WebVTT for this track. A signed URL cannot be synthesised, so
            // discovery is the only way to get one.
            None => self.rediscover(video_id, lang, source, report).await?,
        };

        // YouTube's captions roll, so the raw cues restate each other: roughly
        // half of them say nothing the cue before them did not. The repetition
        // is dropped here, before anything is stored, so a search does not come
        // back with the same moment three times over.
        let raw_cues = parse_vtt_cues(&vtt);
        if raw_cues.is_empty() {
            anyhow::bail!("the caption file parsed to no cues");
        }
        // What remains is still a stream of six-word fragments, which is enough
        // to time a moment but not enough to quote one. Grouped into utterances
        // before storage, so that a search result reads as a sentence.
        let cues = merge_cues_into_utterances(&deduplicate_cues(&raw_cues));
        if cues.is_empty() {
            anyhow::bail!("the caption file held no cue with any words in it");
        }
        // Built from the cues that were stored, so the document and its cues
        // cannot end up telling different stories.
        let document = deduplicate_blocks(&cues.iter().map(|c| c.text.clone()).collect::<Vec<_>>());

        let started = Instant::now();
        self.db
            .save_transcript(video_id, lang, source.as_str(), &cues, &document)
            .await?;
        let _ = self.db.set_transcript_status(video_id, "fetched").await;
        report.store_seconds += started.elapsed().as_secs_f64();
        Ok(cues.len())
    }

    /// Re-runs discovery and re-downloads, so an expired URL is replaced
    /// rather than merely reported.
    async fn rediscover(
        &self,
        video_id: &str,
        lang: &str,
        source: SubtitleSource,
        report: &mut TranscriptReport,
    ) -> anyhow::Result<String> {
        report.discovered += 1;
        let started = Instant::now();
        let availability = self
            .backend
            .subtitle_availability(&watch_url(video_id))
            .await
            .map_err(|e| anyhow::anyhow!("discovery failed for {video_id}: {e:#}"))?;
        report.discovery_seconds += started.elapsed().as_secs_f64();
        let _ = self
            .db
            .save_subtitle_availability(video_id, &availability)
            .await;

        let url = availability
            .tracks
            .iter()
            .find(|t| t.lang == lang && t.source == source.as_str())
            .map(|t| t.url.clone())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "discovery for {video_id} has no {lang} ({}) track to download",
                    source.as_str()
                )
            })?;

        let fetch_started = Instant::now();
        let vtt = fetch_caption(&url)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        report.fetch_seconds += fetch_started.elapsed().as_secs_f64();
        Ok(vtt)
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
        // Broken out because the total does not say what it is made of, and a
        // slow run against a remote database is usually not slow where you
        // would guess. A run that is mostly `store` is the database, not
        // YouTube, and no amount of yt-dlp tuning will move it.
        if report.fetched > 0 || report.discovered > 0 {
            eprintln!(
                "[timing] yt-dlp {:.1}s, http {:.1}s, database {:.1}s (of {:.1?} total)",
                report.discovery_seconds, report.fetch_seconds, report.store_seconds, elapsed
            );
        }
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
            tracks: Vec::new(),
        };
        let (manual, auto) = availability_sets(&availability);
        assert!(manual.contains("en"));
        assert!(auto.contains("en"));
        assert!(!manual.contains("es"));
    }
}
