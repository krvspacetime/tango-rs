//! Fast chapter extraction from the watch page.
//!
//! The chapter pass used to be one `yt-dlp --dump-json` per video, which costs
//! ~7.5s at best and 20s+ when YouTube throttles: a Python process running the
//! whole extraction pipeline. The chapter markers are, however, already in the
//! watch page a browser downloads, so a single HTTP GET (~1s) plus a small JSON
//! read gets the same list.
//!
//! Two facts are read from the page:
//!
//!   - the video details (`ytInitialPlayerResponse.videoDetails`), for the title
//!     and `lengthSeconds`; and
//!   - every `macroMarkersListItemRenderer` object, wherever it sits. They are
//!     read one object at a time by brace-matching, not by parsing the whole
//!     `ytInitialData` document, which is huge, deeply nested, and (on some
//!     pages) past `serde_json`'s default nesting limit. The marker key is the
//!     only piece of the route that matters, so a reshuffle of the surrounding
//!     renderers does not break it.
//!
//! This is the fast path, not a replacement. The page can be a consent wall or
//! a robot check on a datacenter IP, and the marker shape is an internal
//! detail that can change; when the player response is missing the caller falls
//! back to yt-dlp. Set `TANGO_CHAPTERS_DIRECT=0` to disable the fast path.

use std::cmp::Ordering;
use std::collections::HashSet;

use anyhow::{Context, Result};
use reqwest::header::{ACCEPT_LANGUAGE, USER_AGENT};
use serde_json::Value;

use crate::models::youtube::ChapterEntry;

const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
     AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";
const ACCEPT_LANGUAGE_VALUE: &str = "en-US,en;q=0.9";
/// The JSON key each chapter marker is nested under.
const MARKER_KEY: &str = "\"macroMarkersListItemRenderer\"";

/// What the page gave us: the pieces `chapters.rs` needs, nothing more.
pub struct DirectChapters {
    pub title: Option<String>,
    pub duration: Option<f64>,
    pub chapters: Vec<ChapterEntry>,
}

/// Fetches one watch page and reads its chapter markers.
///
/// `Err` means the page was unusable (not fetched, no player response, or a
/// consent/robot page); the caller retries with yt-dlp. A real watch page that
/// genuinely lists no chapters returns `Ok` with an empty list, which is the
/// truthful "checked, none".
pub async fn fetch(client: &reqwest::Client, video_id: &str) -> Result<DirectChapters> {
    let url = format!("https://www.youtube.com/watch?v={video_id}");
    let html = client
        .get(&url)
        .header(USER_AGENT, BROWSER_USER_AGENT)
        .header(ACCEPT_LANGUAGE, ACCEPT_LANGUAGE_VALUE)
        .send()
        .await
        .with_context(|| format!("watch page request failed for {video_id}"))?
        .error_for_status()
        .with_context(|| format!("watch page returned an error for {video_id}"))?
        .text()
        .await
        .with_context(|| format!("could not read the watch page for {video_id}"))?;
    parse(&html)
}

/// Reads the chapter markers out of a watch page. Split from [`fetch`] so the
/// parser can be tested without a network round trip.
pub fn parse(html: &str) -> Result<DirectChapters> {
    // The player response is the proof this is a real watch page rather than a
    // wall; an empty chapter list is only trustworthy once we have seen it.
    let player = extract_object(html, "ytInitialPlayerResponse")
        .filter(|value| value.get("videoDetails").is_some())
        .context("no ytInitialPlayerResponse with videoDetails (consent wall or robot check)")?;
    let details = player.get("videoDetails");

    let title = details
        .and_then(|d| d.get("title"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let duration = details
        .and_then(|d| d.get("lengthSeconds"))
        .and_then(length_seconds);

    let mut chapters: Vec<ChapterEntry> = marker_chapters(html)
        .filter_map(|renderer| marker_chapter(&renderer))
        .collect();
    chapters.sort_by(|a, b| {
        a.start_time
            .partial_cmp(&b.start_time)
            .unwrap_or(Ordering::Equal)
    });

    // The marker list is embedded more than once (the player bar and the
    // description panel). Identical start times are the same chapter.
    let mut seen = HashSet::new();
    chapters.retain(|chapter| match chapter.start_time {
        Some(start) => seen.insert(seconds_key(start)),
        None => false,
    });

    // yt-dlp opens the list with an untitled chapter at 0 when the first real
    // marker starts later, so a video resumes with the intro, not the first
    // titled beat. Match it, or the stored rows would differ from a yt-dlp run.
    if chapters
        .first()
        .and_then(|chapter| chapter.start_time)
        .map(|start| start > 0.0)
        .unwrap_or(false)
    {
        chapters.insert(
            0,
            ChapterEntry {
                start_time: Some(0.0),
                end_time: None,
                title: Some(String::new()),
            },
        );
    }

    Ok(DirectChapters {
        title,
        duration,
        chapters,
    })
}

/// `lengthSeconds` is a string in the player response, but accept a number too.
fn length_seconds(value: &Value) -> Option<f64> {
    value
        .as_str()
        .and_then(|s| s.trim().parse::<f64>().ok())
        .or_else(|| value.as_f64())
}

/// The largest parseable JSON object assigned to `needle` in the page.
///
/// The name can appear several times (a preload hint, a re-assignment); the
/// real payload is the big one, so the largest object wins rather than the
/// first. The object is located by brace-matching from the first `{` after the
/// name, which is safe because braces and quotes are ASCII and cannot occur
/// inside a multi-byte UTF-8 sequence.
fn extract_object(html: &str, needle: &str) -> Option<Value> {
    let mut best: Option<(usize, Value)> = None;
    let mut from = 0;
    while let Some(rel) = html[from..].find(needle) {
        let at = from + rel;
        from = at + needle.len();
        let Some(open_rel) = html[at..].find('{') else {
            continue;
        };
        let start = at + open_rel;
        let Some(end) = match_object(html, start) else {
            continue;
        };
        let len = end - start + 1;
        if best
            .as_ref()
            .map(|(best_len, _)| len <= *best_len)
            .unwrap_or(false)
        {
            continue;
        }
        if let Ok(value) = serde_json::from_str::<Value>(&html[start..=end]) {
            if value.is_object() {
                best = Some((len, value));
            }
        }
    }
    best.map(|(_, value)| value)
}

/// Every `macroMarkersListItemRenderer` object, parsed on its own.
///
/// Parsing the ~500 KB `ytInitialData` document whole would fail on pages deep
/// enough to trip `serde_json`'s nesting limit, so each marker's small object is
/// matched and parsed in isolation instead.
fn marker_chapters(html: &str) -> impl Iterator<Item = Value> + '_ {
    let mut from = 0;
    std::iter::from_fn(move || {
        while let Some(rel) = html[from..].find(MARKER_KEY) {
            let after_name = from + rel + MARKER_KEY.len();
            from = after_name;
            let rest = &html[after_name..];
            let trimmed = rest.trim_start();
            let Some(after_colon) = trimmed.strip_prefix(':') else {
                continue;
            };
            let spaced = after_colon.trim_start();
            let object_start = after_name + (rest.len() - spaced.len());
            if !spaced.starts_with('{') {
                continue;
            }
            let Some(end) = match_object(html, object_start) else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<Value>(&html[object_start..=end]) {
                return Some(value);
            }
        }
        None
    })
}

/// Byte index of the `}` that closes the object opening at `start`.
fn match_object(html: &str, start: usize) -> Option<usize> {
    let bytes = html.as_bytes();
    if bytes.get(start) != Some(&b'{') {
        return None;
    }
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, &byte) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// One `macroMarkersListItemRenderer` -> a chapter.
fn marker_chapter(renderer: &Value) -> Option<ChapterEntry> {
    let start = renderer
        .pointer("/onTap/watchEndpoint/startTimeSeconds")
        .and_then(Value::as_f64)
        // Older payloads only carry the "0:54" label.
        .or_else(|| {
            renderer
                .pointer("/timeDescription/simpleText")
                .and_then(Value::as_str)
                .and_then(parse_clock)
        })?;
    let title = renderer
        .pointer("/title/simpleText")
        .and_then(Value::as_str)
        .or_else(|| {
            renderer
                .pointer("/title/runs/0/text")
                .and_then(Value::as_str)
        })
        .unwrap_or_default()
        .to_string();
    Some(ChapterEntry {
        start_time: Some(start),
        end_time: None,
        title: Some(title),
    })
}

/// "0:54" or "1:03:49" -> seconds.
fn parse_clock(text: &str) -> Option<f64> {
    let mut seconds = 0.0;
    let mut parts = 0;
    for part in text.trim().split(':') {
        let value: f64 = part.trim().parse().ok()?;
        seconds = seconds * 60.0 + value;
        parts += 1;
    }
    (parts > 0).then_some(seconds)
}

/// Key for de-duplicating markers that share a start time.
fn seconds_key(seconds: f64) -> i64 {
    (seconds * 1000.0).round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Markers in a `ytInitialData` blob (where the real page puts them),
    /// details in the player response.
    const SAMPLE: &str = r#"<html><script>
        var ytInitialPlayerResponse = {"videoDetails":{"title":"An Episode","lengthSeconds":"4000"}};
    </script><script>
        var ytInitialData = {"engagementPanels":[{"x":{"macroMarkersListRenderer":{"contents":[
        {"macroMarkersListItemRenderer":{"title":{"simpleText":"Intro"},"timeDescription":{"simpleText":"0:54"},"onTap":{"watchEndpoint":{"startTimeSeconds":54}}}},
        {"macroMarkersListItemRenderer":{"title":{"runs":[{"text":"Second"}]},"timeDescription":{"simpleText":"1:03:49"}}}
        ]}}}]};
    </script></html>"#;

    #[test]
    fn reads_title_duration_and_markers() {
        let parsed = parse(SAMPLE).expect("sample parses");
        assert_eq!(parsed.title.as_deref(), Some("An Episode"));
        assert_eq!(parsed.duration, Some(4000.0));
        // The first marker starts at 0:54, so an untitled intro at 0 opens the
        // list, exactly as yt-dlp reports it.
        assert_eq!(parsed.chapters.len(), 3);
        assert_eq!(parsed.chapters[0].start_time, Some(0.0));
        assert_eq!(parsed.chapters[0].title.as_deref(), Some(""));
        assert_eq!(parsed.chapters[1].start_time, Some(54.0));
        assert_eq!(parsed.chapters[1].title.as_deref(), Some("Intro"));
        // No startTimeSeconds: the "1:03:49" label is the fallback.
        assert_eq!(parsed.chapters[2].start_time, Some(3829.0));
        assert_eq!(parsed.chapters[2].title.as_deref(), Some("Second"));
    }

    #[test]
    fn a_first_marker_at_zero_gets_no_intro() {
        let html = r#"<script>var ytInitialPlayerResponse = {"videoDetails":{"title":"T"}};
            var d = {"a":{"macroMarkersListItemRenderer":{"title":{"simpleText":"Start"},"onTap":{"watchEndpoint":{"startTimeSeconds":0}}}},
            "b":{"macroMarkersListItemRenderer":{"title":{"simpleText":"Later"},"onTap":{"watchEndpoint":{"startTimeSeconds":30}}}}};</script>"#;
        let parsed = parse(html).expect("parses");
        assert_eq!(parsed.chapters.len(), 2);
        assert_eq!(parsed.chapters[0].start_time, Some(0.0));
        assert_eq!(parsed.chapters[0].title.as_deref(), Some("Start"));
    }

    #[test]
    fn duplicate_markers_are_kept_once() {
        let html = r#"<script>var ytInitialPlayerResponse = {"videoDetails":{"title":"T"}};
            "a":{"macroMarkersListItemRenderer":{"title":{"simpleText":"One"},"onTap":{"watchEndpoint":{"startTimeSeconds":10}}}},
            "b":{"macroMarkersListItemRenderer":{"title":{"simpleText":"One again"},"onTap":{"watchEndpoint":{"startTimeSeconds":10}}}};</script>"#;
        let parsed = parse(html).expect("parses");
        // 0 intro + the single 10s chapter.
        assert_eq!(parsed.chapters.len(), 2);
        assert_eq!(parsed.chapters[1].start_time, Some(10.0));
    }

    #[test]
    fn a_page_without_a_player_response_is_an_error() {
        // A consent wall: no player response at all.
        assert!(parse("<html><body>consent</body></html>").is_err());
    }

    #[test]
    fn a_player_response_without_markers_is_an_empty_success() {
        let html = r#"<script>var ytInitialPlayerResponse = {"videoDetails":{"title":"T","lengthSeconds":"10"}};
            var ytInitialData = {"engagementPanels":[]};</script>"#;
        let parsed = parse(html).expect("parses");
        assert!(parsed.chapters.is_empty());
    }

    #[test]
    fn clock_labels_convert_to_seconds() {
        assert_eq!(parse_clock("0:54"), Some(54.0));
        assert_eq!(parse_clock("1:03:49"), Some(3829.0));
        assert_eq!(parse_clock("2:00:00"), Some(7200.0));
        assert_eq!(parse_clock("junk"), None);
    }
}
