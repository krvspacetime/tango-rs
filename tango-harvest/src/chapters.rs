//! Fetching chapter lists for already-harvested videos.
//!
//! Chapters are a yt-dlp-only fact: the Data API has no field for them, so the
//! v3 backend cannot fill them and a separate pass is the only way to cover a
//! v3-harvested channel. The pass is deliberately shaped like `transcript`:
//! one `--dump-json` call per video, newest first, keyed on the video so a
//! re-run replaces rather than duplicates.
//!
//! The one thing chapters have on transcripts is that the harvest path can fill
//! them for free. A yt-dlp `--dump-json` payload already carries `chapters`, so
//! `app.rs` stores them alongside each harvested video; this pass then only has
//! to cover what a v3 harvest or an older yt-dlp run left behind.
//!
//! `chapters_status` on the video row records the outcome, so "checked, none"
//! is distinguishable from "never checked" - most videos have no chapters.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;

use crate::models::youtube::{Chapter, ChapterEntry};
use crate::services::db::{ChapterTarget, DbService};
use crate::services::youtube::ytdlp::YtdlpBackend;
use crate::transcript_filter::VideoScope;

/// How far to let a run get, and whether it is a rehearsal.
pub struct ChapterOptions {
    pub limit: u64,
    /// Skip videos already checked (`fetched` or `no_chapters`), so an
    /// interrupted or repeated run resumes rather than re-fetching.
    pub skip_existing: bool,
    /// Report what would be checked. Contacts neither YouTube nor the database
    /// for writes.
    pub dry_run: bool,
}

/// One video's chapters, for a `--json` report.
#[derive(Debug, serde::Serialize, Clone)]
pub struct ChapterResult {
    pub video_id: String,
    pub title: String,
    pub chapters: Vec<Chapter>,
}

/// What a run did. Every counter is a separate outcome because they mean
/// different things to a caller deciding whether to re-run.
#[derive(Debug, Default)]
pub struct ChapterReport {
    pub targeted: u64,
    /// Videos a `--dry-run` would check.
    pub planned: u64,
    pub fetched: u64,
    /// Fetched successfully, but the video has no chapters. Kept separate from
    /// `fetched` because several videos in a row saying so is the expected
    /// shape of a normal channel, not a problem.
    pub no_chapters: u64,
    pub failed: u64,
    pub chapter_count: u64,
    pub fetch_seconds: f64,
    pub store_seconds: f64,
    pub results: Vec<ChapterResult>,
}

pub struct ChapterRunner {
    backend: YtdlpBackend,
    db: Arc<DbService>,
}

impl ChapterRunner {
    pub fn new(db: Arc<DbService>, ytdlp_path: PathBuf, timeout: Option<Duration>) -> Self {
        Self {
            backend: YtdlpBackend::with_timeout(ytdlp_path, timeout),
            db,
        }
    }

    /// Fetches and stores chapters for the videos the scope selects.
    pub async fn run(
        &self,
        scope: &VideoScope,
        options: &ChapterOptions,
    ) -> anyhow::Result<ChapterReport> {
        let start = Instant::now();
        let targets = self
            .db
            .chapter_targets(scope, options.limit, options.skip_existing)
            .await?;
        let mut report = ChapterReport {
            targeted: targets.len() as u64,
            ..Default::default()
        };

        if targets.is_empty() {
            eprintln!(
                "[summary] no videos matched ({:.1?}). Check the filter, harvest the channel \
                 first, or pass --skip-existing only when some are already checked.",
                start.elapsed()
            );
            return Ok(report);
        }

        eprintln!("[chapters] {} video(s) to check", report.targeted);

        for (position, target) in targets.iter().enumerate() {
            let prefix = format!("[{}/{}]", position + 1, targets.len());
            self.handle_target(target, options, &mut report, &prefix)
                .await;
        }

        self.report(&report, start.elapsed());
        Ok(report)
    }

    async fn handle_target(
        &self,
        target: &ChapterTarget,
        options: &ChapterOptions,
        report: &mut ChapterReport,
        prefix: &str,
    ) {
        if options.dry_run {
            report.planned += 1;
            eprintln!("{prefix} {}: would fetch chapters", target.id);
            return;
        }

        let fetch_started = Instant::now();
        let detail = match self.backend.video_detail(&watch_url(&target.id)).await {
            Ok(detail) => {
                report.fetch_seconds += fetch_started.elapsed().as_secs_f64();
                detail
            }
            Err(e) => {
                report.failed += 1;
                let _ = self.db.set_chapters_status(&target.id, "failed").await;
                eprintln!("{prefix} {}: fetch failed: {e:#}", target.id);
                return;
            }
        };

        // An absent `chapters` key means "none" for yt-dlp, so it is treated as
        // an empty list rather than as unknown. The status written below makes
        // that explicit on the row.
        let chapters =
            normalize_chapters(detail.chapters.as_deref().unwrap_or(&[]), detail.duration);

        let store_started = Instant::now();
        match self.db.save_chapters(&target.id, &chapters).await {
            Ok(_) => {
                report.store_seconds += store_started.elapsed().as_secs_f64();
                if chapters.is_empty() {
                    report.no_chapters += 1;
                    eprintln!("{prefix} {}: no chapters", target.id);
                } else {
                    report.fetched += 1;
                    report.chapter_count += chapters.len() as u64;
                    eprintln!(
                        "{prefix} {}: stored {} chapter(s)",
                        target.id,
                        chapters.len()
                    );
                }
                report.results.push(ChapterResult {
                    video_id: target.id.clone(),
                    title: detail.title,
                    chapters,
                });
            }
            Err(e) => {
                report.failed += 1;
                let _ = self.db.set_chapters_status(&target.id, "failed").await;
                eprintln!("{prefix} {}: could not store chapters: {e:#}", target.id);
            }
        }
    }

    fn report(&self, report: &ChapterReport, elapsed: Duration) {
        if report.planned > 0 {
            eprintln!(
                "[summary] would check {} video(s) for chapters ({:.1?}) - dry run, nothing written",
                report.planned, elapsed
            );
        }
        eprintln!(
            "[summary] chapters: {} targeted, {} fetched, {} no chapters, {} failed, \
             {} chapter(s) stored ({:.1?})",
            report.targeted,
            report.fetched,
            report.no_chapters,
            report.failed,
            report.chapter_count,
            elapsed
        );
        if report.fetched > 0 || report.no_chapters > 0 || report.failed > 0 {
            eprintln!(
                "[timing] yt-dlp {:.1}s, database {:.1}s (of {:.1?} total)",
                report.fetch_seconds, report.store_seconds, elapsed
            );
        }
    }
}

fn watch_url(video_id: &str) -> String {
    format!("https://www.youtube.com/watch?v={video_id}")
}

/// Turns yt-dlp's chapters into stored rows: milliseconds, sorted, reindexed.
///
/// The conversion is total, because a chapter list is display data and a single
/// malformed entry must not fail a video that is otherwise fine:
///
///   - an entry with no (or a negative) start has no position and is dropped;
///   - a missing end falls back to the next chapter's start, then to the video
///     duration, then to the start itself;
///   - an end before its start is clamped up to the start;
///   - a missing title becomes the empty string;
///   - the list is sorted by start and reindexed from zero, so `chapter_index`
///     is contiguous regardless of the order yt-dlp reported.
pub fn normalize_chapters(raw: &[ChapterEntry], duration_s: Option<f64>) -> Vec<Chapter> {
    let mut entries: Vec<(i32, Option<i32>, String)> = raw
        .iter()
        .filter_map(|entry| {
            let start = entry.start_time.filter(|s| s.is_finite() && *s >= 0.0)?;
            let start_ms = seconds_to_ms(start);
            let end_ms = entry
                .end_time
                .filter(|e| e.is_finite() && *e >= 0.0)
                .map(seconds_to_ms);
            let title = entry.title.clone().unwrap_or_default().trim().to_string();
            Some((start_ms, end_ms, title))
        })
        .collect();

    entries.sort_by_key(|(start_ms, _, _)| *start_ms);
    let starts: Vec<i32> = entries.iter().map(|(start_ms, _, _)| *start_ms).collect();
    let duration_ms = duration_s
        .filter(|d| d.is_finite() && *d >= 0.0)
        .map(seconds_to_ms);

    entries
        .into_iter()
        .enumerate()
        .map(|(i, (start_ms, end_ms, title))| {
            let resolved_end = end_ms
                .or_else(|| starts.get(i + 1).copied())
                .or(duration_ms)
                .unwrap_or(start_ms)
                .max(start_ms);
            Chapter {
                index: i as i32,
                start_ms,
                end_ms: resolved_end,
                title,
            }
        })
        .collect()
}

/// Rounds a non-negative seconds value to whole milliseconds.
///
/// `as i32` saturates rather than wrapping, so an absurd value produces an
/// out-of-range chapter instead of a negative one.
fn seconds_to_ms(seconds: f64) -> i32 {
    (seconds * 1000.0).round() as i32
}

/// Inline `--id` values plus an optional list file, deduplicated in order.
///
/// The file accepts a JSON array (`["id1", "id2"]`), a JSON object with a
/// `video_ids` (or `ids`/`videos`) array, or, when it is not valid JSON, plain
/// newline- or whitespace-delimited text with `#` comments ignored. A bare id
/// or any of the common watch-URL shapes is accepted in either place.
pub fn load_video_ids(inline: &[String], file: Option<&Path>) -> anyhow::Result<Vec<String>> {
    let mut ids = Vec::new();
    for raw in inline {
        ids.push(normalize_video_reference(raw)?);
    }
    if let Some(path) = file {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("could not read a video id list from {}", path.display()))?;
        for raw in parse_id_list(&text)? {
            ids.push(normalize_video_reference(&raw)?);
        }
    }

    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    Ok(ids)
}

/// Reads the list file's entries without normalizing them yet.
fn parse_id_list(text: &str) -> anyhow::Result<Vec<String>> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    if let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return json_video_ids(&value);
    }

    // Not JSON: lines, with `#` comments and blank lines ignored, and any
    // whitespace on a line treated as a separator.
    Ok(trimmed
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .flat_map(|line| line.split_whitespace().map(str::to_string))
        .collect())
}

fn json_video_ids(value: &serde_json::Value) -> anyhow::Result<Vec<String>> {
    let items = match value {
        serde_json::Value::Array(items) => items,
        serde_json::Value::Object(map) => {
            let key = ["video_ids", "ids", "videos"]
                .into_iter()
                .find(|key| map.contains_key(*key));
            match key.and_then(|key| map.get(key)) {
                Some(serde_json::Value::Array(items)) => items,
                _ => anyhow::bail!(
                    "expected a JSON object with a \"video_ids\" array, \
                     e.g. {{\"video_ids\": [\"abc\", \"def\"]}}"
                ),
            }
        }
        _ => {
            anyhow::bail!("expected a JSON array of video ids or a {{\"video_ids\": [...]}} object")
        }
    };

    let mut ids = Vec::with_capacity(items.len());
    for item in items {
        match item {
            serde_json::Value::String(s) => ids.push(s.clone()),
            other => anyhow::bail!("video id list entries must be strings, found {other}"),
        }
    }
    Ok(ids)
}

/// Reduces a bare id or a watch URL to the 11-character video id.
///
/// Anything that is not recognisably a URL is taken as an id as-is, so an
/// unusual but valid id is not rejected by a validation rule invented here.
pub fn normalize_video_reference(raw: &str) -> anyhow::Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("empty video reference");
    }

    let looks_like_url =
        trimmed.contains("://") || trimmed.contains("youtube.com") || trimmed.contains("youtu.be");
    if looks_like_url {
        return video_id_from_url(trimmed)
            .ok_or_else(|| anyhow::anyhow!("could not read a video id from {trimmed:?}"));
    }

    if trimmed.split_whitespace().count() > 1 {
        anyhow::bail!("{trimmed:?} is not a video id or a URL");
    }
    Ok(trimmed.to_string())
}

/// Pulls the video id out of the watch-URL shapes yt-dlp and YouTube use.
///
/// No URL crate: the shapes are fixed and few, and a dependency for this would
/// be more surface than the parsing is worth.
fn video_id_from_url(url: &str) -> Option<String> {
    let take_segment = |rest: &str| -> Option<String> {
        rest.split(['?', '&', '/'])
            .next()
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .map(str::to_string)
    };

    // youtu.be/<id>
    if let Some(rest) = url.split("youtu.be/").nth(1) {
        return take_segment(rest);
    }

    // .../watch?v=<id>&...
    if let Some((_, query)) = url.split_once('?') {
        for pair in query.split('&') {
            if let Some(id) = pair.strip_prefix("v=") {
                return take_segment(id);
            }
        }
    }

    // /shorts/<id>, /embed/<id>, /live/<id>, /v/<id>
    for marker in ["/shorts/", "/embed/", "/live/", "/v/"] {
        if let Some(rest) = url.split(marker).nth(1) {
            return take_segment(rest);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(start: Option<f64>, end: Option<f64>, title: &str) -> ChapterEntry {
        ChapterEntry {
            start_time: start,
            end_time: end,
            title: Some(title.to_string()),
        }
    }

    #[test]
    fn chapters_become_milliseconds_and_keep_order() {
        let raw = vec![
            entry(Some(0.0), Some(12.5), "Intro"),
            entry(Some(12.5), Some(145.25), "Setup"),
        ];
        let chapters = normalize_chapters(&raw, Some(600.0));
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[0].index, 0);
        assert_eq!(chapters[0].start_ms, 0);
        assert_eq!(chapters[0].end_ms, 12_500);
        assert_eq!(chapters[1].start_ms, 12_500);
        assert_eq!(chapters[1].end_ms, 145_250);
    }

    #[test]
    fn an_unsorted_list_is_sorted_and_reindexed_contiguously() {
        let raw = vec![
            entry(Some(60.0), Some(90.0), "Second"),
            entry(Some(0.0), Some(10.0), "First"),
        ];
        let chapters = normalize_chapters(&raw, None);
        assert_eq!(chapters[0].title, "First");
        assert_eq!(chapters[0].index, 0);
        assert_eq!(chapters[1].title, "Second");
        assert_eq!(chapters[1].index, 1);
    }

    #[test]
    fn a_missing_end_falls_back_to_the_next_start() {
        let raw = vec![
            entry(Some(0.0), None, "Intro"),
            entry(Some(30.0), Some(60.0), "Body"),
        ];
        let chapters = normalize_chapters(&raw, Some(120.0));
        assert_eq!(chapters[0].end_ms, 30_000);
    }

    #[test]
    fn the_last_missing_end_falls_back_to_the_duration() {
        let raw = vec![
            entry(Some(0.0), Some(30.0), "Intro"),
            entry(Some(30.0), None, "Outro"),
        ];
        let chapters = normalize_chapters(&raw, Some(90.0));
        assert_eq!(chapters[1].end_ms, 90_000);
    }

    #[test]
    fn an_end_before_its_start_is_clamped_up() {
        // A malformed end must not produce a negative-length span.
        let raw = vec![entry(Some(50.0), Some(10.0), "Bad")];
        let chapters = normalize_chapters(&raw, None);
        assert_eq!(chapters[0].start_ms, 50_000);
        assert_eq!(chapters[0].end_ms, 50_000);
    }

    #[test]
    fn an_entry_without_a_start_is_dropped() {
        let raw = vec![
            entry(None, Some(10.0), "Nowhere"),
            entry(Some(0.0), Some(10.0), "Real"),
        ];
        let chapters = normalize_chapters(&raw, None);
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "Real");
    }

    #[test]
    fn an_empty_payload_is_no_chapters_not_an_error() {
        assert!(normalize_chapters(&[], Some(120.0)).is_empty());
    }

    #[test]
    fn a_json_array_is_read_as_video_ids() {
        let ids = parse_id_list(r#"["abc", "def"]"#).unwrap();
        assert_eq!(ids, vec!["abc", "def"]);
    }

    #[test]
    fn a_json_object_reads_its_video_ids_array() {
        let ids = parse_id_list(r#"{"video_ids": ["abc", "def"]}"#).unwrap();
        assert_eq!(ids, vec!["abc", "def"]);
    }

    #[test]
    fn a_plain_list_is_read_line_by_line_with_comments_ignored() {
        let ids = parse_id_list("# a comment\nabc\n\ndef\n").unwrap();
        assert_eq!(ids, vec!["abc", "def"]);
    }

    #[test]
    fn a_watch_url_is_reduced_to_its_id() {
        assert_eq!(
            normalize_video_reference("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=30s").unwrap(),
            "dQw4w9WgXcQ"
        );
        assert_eq!(
            normalize_video_reference("https://youtu.be/dQw4w9WgXcQ").unwrap(),
            "dQw4w9WgXcQ"
        );
        assert_eq!(
            normalize_video_reference("https://www.youtube.com/shorts/dQw4w9WgXcQ").unwrap(),
            "dQw4w9WgXcQ"
        );
    }

    #[test]
    fn a_bare_id_passes_through() {
        assert_eq!(
            normalize_video_reference(" dQw4w9WgXcQ ").unwrap(),
            "dQw4w9WgXcQ"
        );
    }

    #[test]
    fn inline_ids_are_deduplicated_in_order() {
        let inline = vec![
            "abc".to_string(),
            "https://youtu.be/def".to_string(),
            "abc".to_string(),
        ];
        let ids = load_video_ids(&inline, None).unwrap();
        assert_eq!(ids, vec!["abc", "def"]);
    }
}
