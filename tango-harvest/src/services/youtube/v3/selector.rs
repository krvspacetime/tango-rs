//! Channel input parsing.
//!
//! Accepts every form a user might paste: a bare `UC…` id, an `@handle`, a
//! full channel URL, or a handle without the `@`. The Data API resolves a
//! channel by `id` or `forHandle` and has no notion of a URL, so something has
//! to turn one into the other.
//!
//! Hand-written rather than regex-based: tango-rs has no regex dependency,
//! and these patterns are simple enough that adding one would not pay.

/// What a user typed, normalized to something the API can look up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelSelector {
    /// A `UC…` channel id.
    Id(String),
    /// A handle with a leading `@`, e.g. `@veritasium`.
    Handle(String),
}

/// `UC` followed by 22 url-safe base64 characters.
const CHANNEL_ID_LENGTH: usize = 24;

pub fn is_channel_id(value: &str) -> bool {
    value.len() == CHANNEL_ID_LENGTH
        && value.starts_with("UC")
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Handles allow word characters, dots, and hyphens.
fn is_valid_handle_body(value: &str) -> bool {
    !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '-')
}

/// Normalizes a handle to a leading `@`, or `None` if it is not one.
pub fn canonical_handle(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let body = trimmed.strip_prefix('@').unwrap_or(trimmed);
    is_valid_handle_body(body).then(|| format!("@{body}"))
}

/// Strips the leading `@` for the API's `forHandle` parameter.
pub fn handle_body(value: &str) -> Option<String> {
    canonical_handle(value).map(|h| h.trim_start_matches('@').to_string())
}

/// Extracts the path from a YouTube URL, or `None` if it is not one.
fn youtube_path(value: &str) -> Option<&str> {
    let after_scheme = value
        .strip_prefix("https://")
        .or_else(|| value.strip_prefix("http://"))
        .unwrap_or(value);
    let without_www = after_scheme.strip_prefix("www.").unwrap_or(after_scheme);

    if !(without_www.contains("youtube.com") || without_www.contains("youtu.be")) {
        return None;
    }

    // Drop the host. Without this, segments include "www.youtube.com" and the
    // first segment is never the handle.
    let path = match without_www.find('/') {
        Some(index) => &without_www[index..],
        None => "",
    };

    // Cut the query and fragment: /playlist?list=X must not fold the query
    // into the path.
    let path = path.split_once('?').map(|(p, _)| p).unwrap_or(path);
    Some(path.split_once('#').map(|(p, _)| p).unwrap_or(path))
}

/// Parses any accepted channel input.
///
/// Ordered from most to least specific: a bare id, then a bare handle, then a
/// URL. A URL is only considered once the bare forms have been ruled out,
/// because `youtube.com/@foo` contains something handle-shaped.
pub fn parse_channel_selector(raw: &str) -> Option<ChannelSelector> {
    let normalized = raw.trim();
    if normalized.is_empty() {
        return None;
    }

    if is_channel_id(normalized) {
        return Some(ChannelSelector::Id(normalized.to_string()));
    }

    // A truncated or malformed UC id is a mistake, not a handle. Accepting it
    // as one would produce a 404 with a message about the wrong thing.
    if normalized.starts_with("UC") {
        return None;
    }

    let path = youtube_path(normalized);
    let is_url = path.is_some();

    if !is_url {
        if let Some(handle) = canonical_handle(normalized) {
            return Some(ChannelSelector::Handle(handle));
        }
    }

    let path = path?;
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    if let Some(channel_id) = segments.iter().find(|segment| is_channel_id(segment)) {
        return Some(ChannelSelector::Id((*channel_id).to_string()));
    }

    // /channel/UC… is covered by the loop above; this handles /@handle.
    if let Some(first) = segments.first() {
        if first.starts_with('@') || *first == "@" {
            let candidate = if *first == "@" {
                segments.get(1).copied().unwrap_or_default()
            } else {
                *first
            };
            if let Some(handle) = canonical_handle(candidate) {
                return Some(ChannelSelector::Handle(handle));
            }
        }
    }

    // /user/NAME - the legacy form, which the API cannot resolve directly
    // because it is not a handle. Surfaced as unsupported rather than
    // silently treated as a handle, which would 404.
    if segments.first() == Some(&"user") {
        return None;
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(value: &str) -> Option<ChannelSelector> {
        Some(ChannelSelector::Id(value.to_string()))
    }

    fn handle(value: &str) -> Option<ChannelSelector> {
        Some(ChannelSelector::Handle(value.to_string()))
    }

    #[test]
    fn parses_bare_channel_id() {
        assert_eq!(
            parse_channel_selector("UCHnyfMqiRRG1u-2MsSQLbXA"),
            id("UCHnyfMqiRRG1u-2MsSQLbXA")
        );
    }

    #[test]
    fn truncated_channel_id_is_rejected_not_treated_as_a_handle() {
        // One character short of a real id. Sending it as a handle would 404
        // with a misleading "channel not found".
        assert_eq!(parse_channel_selector("UCHnyfMqiRRG1u-2MsSQL"), None);
    }

    #[test]
    fn parses_bare_handle_with_and_without_at() {
        assert_eq!(parse_channel_selector("@veritasium"), handle("@veritasium"));
        assert_eq!(parse_channel_selector("veritasium"), handle("@veritasium"));
        assert_eq!(
            parse_channel_selector("  @veritasium  "),
            handle("@veritasium")
        );
    }

    #[test]
    fn parses_channel_urls() {
        let cases = [
            "https://www.youtube.com/@veritasium",
            "https://youtube.com/@veritasium/videos",
            "http://www.youtube.com/@veritasium/shorts?view=0",
            "https://www.youtube.com/channel/UCHnyfMqiRRG1u-2MsSQLbXA",
            "https://www.youtube.com/c/UCHnyfMqiRRG1u-2MsSQLbXA",
        ];
        for case in cases {
            let parsed = parse_channel_selector(case).unwrap_or_else(|| panic!("{case}"));
            let expected = if case.contains("UC") {
                ChannelSelector::Id("UCHnyfMqiRRG1u-2MsSQLbXA".to_string())
            } else {
                ChannelSelector::Handle("@veritasium".to_string())
            };
            assert_eq!(parsed, expected, "{case}");
        }
    }

    #[test]
    fn legacy_user_url_is_rejected_rather_than_mistaken_for_a_handle() {
        assert_eq!(
            parse_channel_selector("https://www.youtube.com/user/somebody"),
            None
        );
    }

    #[test]
    fn unrelated_input_is_rejected() {
        for case in [
            "",
            "   ",
            "https://example.com/@veritasium",
            "not a channel",
        ] {
            assert_eq!(parse_channel_selector(case), None, "{case}");
        }
    }

    #[test]
    fn handle_body_strips_the_at_sign() {
        assert_eq!(handle_body("@veritasium").as_deref(), Some("veritasium"));
        assert_eq!(handle_body("veritasium").as_deref(), Some("veritasium"));
    }
}
