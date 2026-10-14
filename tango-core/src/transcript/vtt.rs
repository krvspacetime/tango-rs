//! WebVTT parsing, ported from `yt_subs/extensions/cleaner/parsers/vtt.py`
//! and `common.py`.
//!
//! The shape of a WebVTT file is a header, then blank-line-separated blocks
//! each of which is a timing line followed by its text. Only the timing line
//! carries structure; everything else is content.
//!
//! tango-rs always requests `--sub-format vtt` from yt-dlp, so this is the
//! only parser needed. An SRT file is a different format in every respect
//! except that it also has timing lines, which is why the reference has a
//! second parser.

use super::normalize::normalize_caption_text;

/// One subtitle cue, ready for the `video_transcripts` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCue {
    pub index: i32,
    pub start_ms: i32,
    pub end_ms: i32,
    pub text: String,
}

/// Header lines that are structure rather than content.
///
/// A substring check on the start of the line, as in the reference, so
/// `Language: en` is skipped. This is why a cue whose text legitimately began
/// with these words would be dropped — an obscure failure that has not been
/// seen in practice and is reproduced rather than fixed.
const SKIP_PREFIXES: [&str; 4] = ["WEBVTT", "Kind:", "Language:", "Style:"];

/// Parses a caption timestamp into milliseconds.
///
/// Accepts `HH:MM:SS.mmm` and `HH:MM:SS,mmm`; the reference tolerates both
/// because its SRT path uses the comma form.
///
/// Divergence, and a deliberate one: the reference builds this from a float
/// (`int(seconds * 1000)`), which truncates. `00:00:02.900` becomes 2899ms in
/// the reference because 2.9 * 1000 is 2899.9999999999995 in binary floating
/// point. Parsing the milliseconds as an integer here gives 2900. The
/// timestamps land in a `start_ms` used to seek a player, so being 1ms out
/// every time a caption ends in .9 is worth not reproducing.
pub fn timestamp_to_ms(value: &str) -> Option<i32> {
    let normalized = value.trim().replace(',', ".");
    let mut parts = normalized.split(':');

    let hours: i32 = parts.next()?.parse().ok()?;
    let minutes: i32 = parts.next()?.parse().ok()?;
    let seconds_field = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    let (whole, fraction) = match seconds_field.split_once('.') {
        Some((w, f)) => (w, f),
        None => (seconds_field, ""),
    };
    let seconds: i32 = whole.parse().ok()?;

    // Fractional seconds scaled to milliseconds. Padded or truncated to three
    // digits so ".9" means 900ms rather than 9ms.
    let mut millis_text = fraction.to_string();
    while millis_text.len() < 3 {
        millis_text.push('0');
    }
    millis_text.truncate(3);
    let millis: i32 = millis_text.parse().ok()?;

    Some(hours * 3_600_000 + minutes * 60_000 + seconds * 1_000 + millis)
}

/// `HH:MM:SS.mmm`, exactly 12 bytes.
const TIMESTAMP_LEN: usize = 12;

fn is_timestamp_at(bytes: &[u8], at: usize) -> bool {
    if at + TIMESTAMP_LEN > bytes.len() {
        return false;
    }
    let t = &bytes[at..at + TIMESTAMP_LEN];
    t[2] == b':'
        && t[5] == b':'
        && t[8] == b'.'
        && t[..2].iter().all(u8::is_ascii_digit)
        && t[3..5].iter().all(u8::is_ascii_digit)
        && t[6..8].iter().all(u8::is_ascii_digit)
        && t[9..12].iter().all(u8::is_ascii_digit)
}

/// The two timestamps of a timing line, if this is one.
///
/// The reference uses a regex `search`, so the timing line is recognised
/// anywhere in the line rather than only at the start.
fn parse_timing_line(line: &str) -> Option<(i32, i32)> {
    let bytes = line.as_bytes();

    for at in 0..bytes.len() {
        if !is_timestamp_at(bytes, at) {
            continue;
        }
        let mut cursor = at + TIMESTAMP_LEN;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if cursor + 3 > bytes.len() || &bytes[cursor..cursor + 3] != b"-->" {
            continue;
        }
        cursor += 3;
        while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
            cursor += 1;
        }
        if !is_timestamp_at(bytes, cursor) {
            continue;
        }
        let start = &line[at..at + TIMESTAMP_LEN];
        let end = &line[cursor..cursor + TIMESTAMP_LEN];
        return Some((timestamp_to_ms(start)?, timestamp_to_ms(end)?));
    }

    None
}

/// Parses a whole WebVTT document into cues.
///
/// Text is normalised as each cue is built, which is what `cleaner.py` does
/// separately and why a stage direction cannot break overlap detection later.
///
/// Cues whose normalised text is empty are dropped entirely, and `index` is
/// assigned after that decision — so indices are contiguous over the cues
/// actually stored, and cue N is the Nth row in `video_transcripts`.
pub fn parse_vtt_cues(content: &str) -> Vec<ParsedCue> {
    let mut cues: Vec<ParsedCue> = Vec::new();
    let mut current_lines: Vec<&str> = Vec::new();
    let mut start_ms: Option<i32> = None;
    let mut end_ms: Option<i32> = None;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || SKIP_PREFIXES.iter().any(|p| line.starts_with(p)) {
            continue;
        }

        if let Some((start, end)) = parse_timing_line(line) {
            flush(&mut cues, &mut current_lines, &mut start_ms, &mut end_ms);
            start_ms = Some(start);
            end_ms = Some(end);
            continue;
        }

        current_lines.push(line);
    }

    flush(&mut cues, &mut current_lines, &mut start_ms, &mut end_ms);
    cues
}

/// Closes the cue in progress, if there is one.
///
/// Text accumulated before any timing line is discarded: there is no timestamp
/// to attach it to, and inventing one would put a seek position in the wrong
/// place.
fn flush(
    cues: &mut Vec<ParsedCue>,
    current_lines: &mut Vec<&str>,
    start_ms: &mut Option<i32>,
    end_ms: &mut Option<i32>,
) {
    let (Some(start), Some(end)) = (*start_ms, *end_ms) else {
        current_lines.clear();
        return;
    };

    let text = if current_lines.is_empty() {
        String::new()
    } else {
        normalize_caption_text(&current_lines.join(" "))
    };

    if !text.is_empty() {
        cues.push(ParsedCue {
            index: cues.len() as i32,
            start_ms: start,
            end_ms: end,
            text,
        });
    }

    current_lines.clear();
    *start_ms = None;
    *end_ms = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_parse_to_milliseconds() {
        assert_eq!(timestamp_to_ms("00:00:00.090"), Some(90));
        assert_eq!(timestamp_to_ms("01:02:03.456"), Some(3_723_456));
        assert_eq!(timestamp_to_ms("00:00:02.500"), Some(2_500));
    }

    #[test]
    fn a_comma_fraction_is_accepted() {
        assert_eq!(timestamp_to_ms("00:00:01,250"), Some(1_250));
    }

    #[test]
    fn sub_millisecond_precision_is_not_truncated_downwards() {
        // The reference computes 2.9 * 1000 in floating point and gets
        // 2899.9999999999995, then truncates to 2899. This is the fix.
        assert_eq!(timestamp_to_ms("00:00:02.900"), Some(2_900));
        assert_eq!(timestamp_to_ms("00:00:00.001"), Some(1));
    }

    #[test]
    fn a_short_fraction_is_scaled_not_treated_as_milliseconds() {
        assert_eq!(timestamp_to_ms("00:00:00.9"), Some(900));
        assert_eq!(timestamp_to_ms("00:00:00.09"), Some(90));
    }

    #[test]
    fn a_malformed_timestamp_is_rejected() {
        for bad in ["", "4:13", "garbage", "00:00", "00:00:00:00", "PT1M"] {
            assert_eq!(timestamp_to_ms(bad), None, "should reject {bad:?}");
        }
    }

    #[test]
    fn a_realistic_file_parses_into_ordered_cues() {
        let vtt = "WEBVTT\nKind: captions\nLanguage: en\n\n\
                   00:00:00.090 --> 00:00:02.760\n\
                   - This is the largest\namount of spider silk\n\n\
                   00:00:02.760 --> 00:00:05.070\n\
                   that's ever been put together\nfor a test like this.\n";

        let cues = parse_vtt_cues(vtt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].index, 0);
        assert_eq!(cues[0].start_ms, 90);
        assert_eq!(cues[0].end_ms, 2_760);
        // Multi-line cues are joined, and a leading dash is content.
        assert_eq!(cues[0].text, "- This is the largest amount of spider silk");
        assert_eq!(cues[1].index, 1);
        assert_eq!(
            cues[1].text,
            "that's ever been put together for a test like this."
        );
    }

    #[test]
    fn indices_are_contiguous_over_stored_cues_only() {
        // A cue that normalises to nothing is dropped and must not consume an
        // index, or the stored cue_index would not line up with its position.
        let vtt = "WEBVTT\n\n\
                   00:00:00.000 --> 00:00:01.000\nfirst\n\n\
                   00:00:01.000 --> 00:00:02.000\n[Music]\n\n\
                   00:00:02.000 --> 00:00:03.000\nthird\n";

        let cues = parse_vtt_cues(vtt);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].index, 0);
        assert_eq!(cues[1].index, 1);
        assert_eq!(cues[1].text, "third");
    }

    #[test]
    fn text_before_any_timing_line_is_discarded() {
        // There is no timestamp to attach it to, and inventing one would put
        // a seek position in the wrong place.
        let vtt = "WEBVTT\n\nstray text\n\n\
                   00:00:00.000 --> 00:00:01.000\nreal cue\n";
        let cues = parse_vtt_cues(vtt);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "real cue");
    }

    #[test]
    fn cue_text_is_normalised_as_it_is_parsed() {
        let vtt = "WEBVTT\n\n\
                   00:00:00.000 --> 00:00:01.000\n<c>hello</c> [Music] &amp; bye\n";
        let cues = parse_vtt_cues(vtt);
        assert_eq!(cues[0].text, "hello & bye");
    }

    #[test]
    fn a_cue_whose_text_is_only_markup_yields_nothing() {
        let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\n</c>\n";
        assert!(parse_vtt_cues(vtt).is_empty());
    }

    #[test]
    fn an_empty_document_yields_no_cues() {
        assert!(parse_vtt_cues("").is_empty());
        assert!(parse_vtt_cues("WEBVTT\nKind: captions\nLanguage: en\n").is_empty());
    }

    #[test]
    fn a_timing_line_is_recognised_with_leading_whitespace() {
        // The reference searches rather than anchoring, so this holds there too.
        let vtt = "WEBVTT\n\n   00:00:00.000 --> 00:00:01.000\ncue\n";
        let cues = parse_vtt_cues(vtt);
        assert_eq!(cues.len(), 1);
        assert_eq!(cues[0].text, "cue");
    }

    #[test]
    fn a_missing_end_timestamp_is_not_a_timing_line() {
        // It falls through to being treated as text, exactly as the reference
        // does when the regex does not match.
        let vtt = "WEBVTT\n\n00:00:00.000 --> \nbroken\n";
        let cues = parse_vtt_cues(vtt);
        assert!(cues.is_empty());
    }
}
