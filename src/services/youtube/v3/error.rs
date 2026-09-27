use std::fmt;

use serde::Deserialize;

/// A Data API v3 failure, kept typed because callers branch on it.
///
/// [`V3Error::QuotaExceeded`] is not an exceptional case: with a 10,000 unit
/// daily budget a large channel legitimately exhausts it, and the documented
/// response is to continue on the yt-dlp backend. Collapsing that into a
/// generic error would make the fallback indistinguishable from a bug.
///
/// A 403 is the only status the API uses for both "your key is wrong" and
/// "you are out of quota", so the reason string in the body is the only way to
/// tell them apart.
#[derive(Debug, Clone, PartialEq)]
pub enum V3Error {
    /// Daily quota exhausted, or the request rate was too high.
    QuotaExceeded { reason: String, message: String },
    /// The key was rejected. Distinct from quota: retrying will not help, and
    /// the key needs replacing.
    InvalidKey { reason: String, message: String },
    /// The channel, playlist, or video does not exist, or is not public.
    NotFound { message: String },
    /// Transport failure: DNS, TLS, timeout, connection reset.
    Transport { message: String },
    /// A 2xx response that did not parse, or an unexpected status.
    Malformed { message: String },
}

/// Quota state is not consulted yet: the fallback to yt-dlp on exhaustion is
/// the next piece of work, and these predicates exist for it to call.
#[allow(dead_code)]
impl V3Error {
    pub fn is_quota_exhausted(&self) -> bool {
        matches!(self, V3Error::QuotaExceeded { .. })
    }

    /// Whether falling back to another backend is a sensible response.
    ///
    /// A rejected key is excluded on purpose: retrying the same key on another
    /// backend would just be slower, and the operator needs to be told.
    pub fn should_fall_back(&self) -> bool {
        matches!(
            self,
            V3Error::QuotaExceeded { .. } | V3Error::Transport { .. }
        )
    }
}

impl fmt::Display for V3Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            V3Error::QuotaExceeded { reason, message } => {
                write!(f, "YouTube API quota exhausted ({reason}): {message}")
            }
            V3Error::InvalidKey { reason, message } => {
                write!(f, "YouTube API key rejected ({reason}): {message}")
            }
            V3Error::NotFound { message } => write!(f, "not found: {message}"),
            V3Error::Transport { message } => write!(f, "YouTube API request failed: {message}"),
            V3Error::Malformed { message } => {
                write!(f, "unexpected YouTube API response: {message}")
            }
        }
    }
}

impl std::error::Error for V3Error {}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    #[serde(default)]
    error: Option<ErrorBody>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    errors: Vec<ErrorDetail>,
}

#[derive(Debug, Deserialize)]
struct ErrorDetail {
    #[serde(default)]
    reason: Option<String>,
}

/// Reason codes meaning "out of quota" or "slow down" rather than "bad key".
const QUOTA_REASONS: [&str; 3] = [
    "quotaExceeded",
    "rateLimitExceeded",
    "userRateLimitExceeded",
];

/// Extracts the reason from an error body, falling back to the HTTP status
/// when the body is missing or unparseable.
pub fn reason_from_body(body: &[u8], status: u16) -> String {
    serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.errors.into_iter().next())
        .and_then(|detail| detail.reason)
        .unwrap_or_else(|| format!("http {status}"))
}

pub fn message_from_body(body: &[u8]) -> String {
    serde_json::from_slice::<ErrorEnvelope>(body)
        .ok()
        .and_then(|envelope| envelope.error)
        .and_then(|error| error.message)
        .unwrap_or_else(|| String::from_utf8_lossy(body).trim().to_string())
}

/// Maps a non-success response onto a typed error.
///
/// The split that matters: 403 is either quota or a bad key, decided by the
/// reason string. Everything else is classified by status.
pub fn classify(status: u16, body: &[u8]) -> V3Error {
    let reason = reason_from_body(body, status);
    let message = message_from_body(body);

    match status {
        403 if QUOTA_REASONS.contains(&reason.as_str()) => {
            V3Error::QuotaExceeded { reason, message }
        }
        403 => V3Error::InvalidKey { reason, message },
        // Not officially documented for this API, but it is what a proxy or
        // the frontend returns when rate limiting, and treating it as a
        // generic failure would lose the fallback signal.
        429 => V3Error::QuotaExceeded {
            reason: "rateLimitExceeded".to_string(),
            message,
        },
        404 | 400..=499 => V3Error::NotFound { message },
        _ => V3Error::Malformed {
            message: format!("status {status}: {message}"),
        },
    }
}
