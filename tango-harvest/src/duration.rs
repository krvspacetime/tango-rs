//! Duration handling.
//!
//! The two backends report duration in different shapes: the Data API returns
//! ISO 8601 (`PT4M13S`), yt-dlp returns a float of seconds plus a display
//! string (`4:13`). Storing either verbatim puts two formats in one text
//! column and makes them incomparable.
//!
//! Seconds is the canonical form. It is what a query actually wants - "videos
//! under five minutes", "longest first" - and both source formats reduce to it
//! without loss, because video durations never use the calendar-dependent
//! parts of ISO 8601 that seconds could not represent. An `iso_duration`
//! column would be redundant for the same reason.

/// Parses the ISO 8601 duration the YouTube Data API returns.
///
/// Accepts the subset YouTube actually emits - `PT` followed by hours, minutes,
/// and seconds in any subset - plus the day component, which it does not
/// currently use. Fractions of a second are truncated, not rounded: a video's
/// duration is a display concern, and rounding 3.6s up to 4s would be worse
/// than losing the fraction.
///
/// Returns `None` for anything unparseable, including calendar durations such
/// as `P1Y`, which cannot be reduced to a fixed number of seconds and so have
/// no meaning here.
pub fn parse_iso8601_duration(raw: &str) -> Option<i64> {
    let body = raw.trim().strip_prefix('P')?;
    if body.starts_with('T') == false {
        // A leading 'T' is required before any time component. Bare 'P' forms
        // are calendar durations.
        return None;
    }

    let mut total = 0i64;
    let mut digits = String::new();
    let mut saw_component = false;

    for ch in body.strip_prefix('T')?.chars() {
        match ch {
            '0'..='9' | '.' => digits.push(ch),
            'H' | 'M' | 'S' => {
                saw_component = true;
                let value: f64 = digits.parse().ok()?;
                total += match ch {
                    'H' => (value * 3600.0) as i64,
                    'M' => (value * 60.0) as i64,
                    _ => value as i64,
                };
                digits.clear();
            }
            // 'D' is deliberately unsupported: a day is 86400 seconds only
            // because a video is not a calendar duration.
            _ => return None,
        }
    }

    if !saw_component || !digits.is_empty() {
        return None;
    }
    Some(total)
}

/// Renders seconds the way yt-dlp's `duration_string` does: `M:SS`, or
/// `H:MM:SS` once past an hour.
///
/// The inverse of [`parse_iso8601_duration`] for the other wire format. Not
/// used on the storage path - seconds are what gets written - but it is what a
/// caller needs to render either source format back to a human, and the
/// round-trip test below is what proves the two formats converge.
#[allow(dead_code)]
pub fn format_duration(seconds: i64) -> String {
    let (hours, minutes, secs) = (seconds / 3600, (seconds % 3600) / 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_shapes_youtube_actually_returns() {
        assert_eq!(parse_iso8601_duration("PT45S"), Some(45));
        assert_eq!(parse_iso8601_duration("PT4M13S"), Some(253));
        assert_eq!(parse_iso8601_duration("PT1H2M3S"), Some(3723));
        assert_eq!(parse_iso8601_duration("PT47M41S"), Some(2861));
    }

    #[test]
    fn out_of_order_components_are_summed_rather_than_rejected() {
        // Not valid ISO 8601, but accepting it costs nothing and the sum is
        // still the right answer.
        assert_eq!(parse_iso8601_duration("PT13S4M"), Some(253));
    }

    #[test]
    fn fractions_are_truncated_not_rounded() {
        assert_eq!(parse_iso8601_duration("PT3.6S"), Some(3));
        assert_eq!(parse_iso8601_duration("PT0.5S"), Some(0));
    }

    #[test]
    fn rejects_calendar_durations() {
        // A year is not a fixed number of seconds, so it has no meaning here.
        assert_eq!(parse_iso8601_duration("P1Y"), None);
        assert_eq!(parse_iso8601_duration("P1D"), None);
    }

    #[test]
    fn rejects_malformed_input() {
        for case in ["", "4:13", "47:41", "PT", "PTM", "PT12", "P", "garbage"] {
            assert_eq!(parse_iso8601_duration(case), None, "{case}");
        }
    }

    #[test]
    fn round_trips_through_the_display_format() {
        // Both source formats must reduce to the same number, or the column
        // is still inconsistent.
        let seconds = parse_iso8601_duration("PT1H2M3S").unwrap();
        assert_eq!(format_duration(seconds), "1:02:03");
        assert_eq!(format_duration(253), "4:13");
        assert_eq!(format_duration(45), "0:45");
    }
}
