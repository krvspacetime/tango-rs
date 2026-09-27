//! Downloading a caption track over plain HTTP.
//!
//! The yt-dlp payload already carries a signed `timedtext` URL for every
//! WebVTT track, so fetching the file is an ordinary GET rather than another
//! yt-dlp invocation. Measured on 2026-09-28: ~700ms against ~15s, because a
//! yt-dlp fetch re-extracts the YouTube webpage to find a URL we already had.
//!
//! Two consequences worth knowing:
//!
//!   - The URLs are signed and expire (roughly six hours), so a stored one can
//!     be stale. An expired URL fails loudly with 403 rather than returning the
//!     wrong content, and the caller treats that as "rediscover".
//!   - A burst of these is a burst of requests to one API. `REQUEST_SPACING`
//!     keeps it to a sensible rate, since a full channel is hundreds of them.

use std::time::Duration;

/// Minimum gap between caption downloads.
///
/// Not politeness for its own sake: these all hit the same timedtext endpoint,
/// and a few hundred in a row is enough to trip rate limiting. The fetch is
/// fast enough that the gap is a rounding error against the discovery call it
/// accompanies.
const REQUEST_SPACING: Duration = Duration::from_millis(250);

const TIMEOUT: Duration = Duration::from_secs(30);

/// What went wrong fetching a caption, in a form the caller can act on.
#[derive(Debug)]
pub enum FetchError {
    /// The request itself failed, or the server rejected it. The usual cause
    /// is a URL that has expired, which is worth rediscovering rather than
    /// retrying.
    Rejected {
        status: Option<u16>,
        message: String,
    },
    /// The server answered, but not with a caption.
    NotACaption { status: u16, body: String },
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Rejected { status, message } => match status {
                Some(code) => write!(f, "timedtext returned {code}: {message}"),
                None => write!(f, "caption request failed: {message}"),
            },
            Self::NotACaption { status, body } => write!(
                f,
                "timedtext returned {status} but not a caption: {}",
                body.chars().take(80).collect::<String>()
            ),
        }
    }
}

impl std::error::Error for FetchError {}

/// True when the failure is worth rediscovering rather than giving up on.
///
/// A rejected URL is the normal case for a stored one: they expire. Retrying
/// the same URL cannot help, and re-running discovery gets a fresh signature.
pub fn is_recoverable(error: &FetchError) -> bool {
    matches!(
        error,
        FetchError::Rejected { .. } | FetchError::NotACaption { .. }
    )
}

/// Downloads one caption track and returns its WebVTT text.
///
/// The caller must have obtained `url` from a yt-dlp payload; there is no way
/// to synthesise one, because the URL is signed.
pub async fn fetch_caption(url: &str) -> Result<String, FetchError> {
    let client = reqwest::Client::builder()
        .timeout(TIMEOUT)
        // YouTube serves an empty body to clients that do not look like a
        // browser, which is a rejection with no useful status.
        .user_agent("Mozilla/5.0")
        .build()
        .map_err(|e| FetchError::Rejected {
            status: None,
            message: e.to_string(),
        })?;

    tokio::time::sleep(REQUEST_SPACING).await;

    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| FetchError::Rejected {
            status: e.status().map(|s| s.as_u16()),
            message: e.to_string(),
        })?;

    let status = response.status();
    if !status.is_success() {
        return Err(FetchError::Rejected {
            status: Some(status.as_u16()),
            message: status
                .canonical_reason()
                .unwrap_or("request refused")
                .to_string(),
        });
    }

    let body = response.text().await.map_err(|e| FetchError::Rejected {
        status: None,
        message: e.to_string(),
    })?;

    // A bare `fmt=vtt` request can come back as an XML error document. Catching
    // it here means the caller reports "no caption" rather than a parse error
    // twenty lines further on.
    if !body.trim_start().starts_with("WEBVTT") {
        return Err(FetchError::NotACaption {
            status: status.as_u16(),
            body,
        });
    }

    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejected_url_is_worth_rediscovering() {
        // The whole point: a stored URL expires, and retrying it cannot help.
        let expired = FetchError::Rejected {
            status: Some(403),
            message: "Forbidden".into(),
        };
        assert!(is_recoverable(&expired));
    }

    #[test]
    fn a_non_caption_response_is_worth_rediscovering() {
        let not_a_caption = FetchError::NotACaption {
            status: 200,
            body: "<error><code>200</code></error>".into(),
        };
        assert!(is_recoverable(&not_a_caption));
    }

    #[test]
    fn the_error_names_the_status_so_the_log_says_why() {
        let err = FetchError::Rejected {
            status: Some(403),
            message: "Forbidden".into(),
        };
        assert!(err.to_string().contains("403"));
    }

    #[test]
    fn a_long_body_is_truncated_in_the_error() {
        // A multi-kilobyte XML error document would drown the log.
        let err = FetchError::NotACaption {
            status: 200,
            body: "x".repeat(5000),
        };
        assert!(err.to_string().len() < 200);
    }

    #[test]
    fn the_source_label_matches_the_stored_value() {
        assert_eq!(
            crate::services::youtube::subtitle_policy::SubtitleSource::Manual.as_str(),
            "manual"
        );
    }
}
