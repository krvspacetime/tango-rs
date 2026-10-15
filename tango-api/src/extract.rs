use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use crate::errors::ApiError;

/// A query string that refuses names it does not know.
///
/// Every query struct here is `#[serde(deny_unknown_fields)]`, so
/// `?sor_by=published_at` is a `400` that names the parameter you meant rather
/// than a search over a different set of text than the one you asked for. The
/// same reasoning as an unknown search field, and the same cost when it is
/// wrong: nothing was searched and nothing said so.
///
/// The extractor exists only to control the *error shape*. Axum's own `Query`
/// also returns a 400, but as plain text - `Failed to deserialize query
/// string: unknown field ...` - which is not the `{"error": "..."}` envelope
/// every other failure in this API uses. Parsing the query here means one
/// error shape for a 400 whether it came from a bad parameter name, a
/// mistyped `page_size`, or an empty `q`.
///
/// The trade: strictness breaks a client that sends a parameter a newer server
/// added, against a server that has not been updated yet. For a read-only API
/// with one client that is worth it; for a public one it would need a version
/// prefix instead.
pub struct Params<T>(pub T);

impl<S, T> FromRequestParts<S> for Params<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        let query = parts.uri.query().unwrap_or_default();

        // `serde_urlencoded` rather than a round trip through `serde_json`.
        // A query string is all strings, and coercing them is that crate's
        // job: `page=2` has to become the number 2, and a JSON round trip turns
        // it into the string "2", which every numeric and boolean field then
        // rejects. Rebuilding the request by hand also loses percent decoding,
        // so `q=a%26b` would come back as two parameters.
        let parsed = serde_urlencoded::from_str::<T>(query).map_err(|e| {
            ApiError::BadRequest(name_the_culprit::<T>(query, &clean_up(&e.to_string())))
        })?;

        Ok(Self(parsed))
    }
}

/// Prefixes the message with the parameter that caused it.
///
/// serde_urlencoded reports a bad number as `invalid digit found in string`,
/// with no field name, so a request carrying six parameters would fail with a
/// sentence about none of them. Parsing each parameter on its own and keeping
/// the first that fails costs nothing - it only runs once the whole string has
/// already been rejected - and turns that into `page: invalid digit found in
/// string`.
///
/// Every parameter here is optional, so a single pair is enough to provoke a
/// type error while the rest simply read as absent. If a struct ever had a
/// required field every pair would fail on its own and the original message is
/// kept instead.
fn name_the_culprit<T: DeserializeOwned>(query: &str, message: &str) -> String {
    let Ok(pairs) = serde_urlencoded::from_str::<Vec<(String, String)>>(query) else {
        return message.to_string();
    };

    for (key, value) in pairs {
        let single = serde_urlencoded::to_string([(&key, &value)]).unwrap_or_default();
        if serde_urlencoded::from_str::<T>(&single).is_err() {
            return format!("{key}: {message}");
        }
    }
    message.to_string()
}
/// serde's message is prefixed with the position in the input, which is noise
/// when the caller sent a query string rather than a JSON document.
fn clean_up(message: &str) -> String {
    match message.split_once(" at line 1 column ") {
        Some((head, _)) => head.to_string(),
        None => message.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize, Debug)]
    #[serde(deny_unknown_fields)]
    struct Example {
        q: Option<String>,
        page: Option<u32>,
        desc: Option<bool>,
    }

    fn parse(query: &str) -> Result<Example, String> {
        serde_urlencoded::from_str::<Example>(query).map_err(|e| {
            let message = clean_up(&e.to_string());
            name_the_culprit::<Example>(query, &message)
        })
    }

    #[test]
    fn a_string_parameter_parses() {
        assert_eq!(parse("q=spider").unwrap().q.as_deref(), Some("spider"));
    }

    #[test]
    fn a_number_and_a_boolean_are_coerced_from_their_text() {
        // The bug this extractor was first written with: a query string is all
        // strings, and `page=2` has to arrive as 2.
        let parsed = parse("page=2&desc=false").unwrap();
        assert_eq!(parsed.page, Some(2));
        assert_eq!(parsed.desc, Some(false));
    }

    #[test]
    fn a_percent_escaped_separator_does_not_become_a_parameter() {
        // `a%26b` is the string "a&b", not two parameters.
        assert_eq!(parse("q=a%26b").unwrap().q.as_deref(), Some("a&b"));
    }

    #[test]
    fn an_unknown_parameter_names_itself_and_the_accepted_ones() {
        let message = parse("q=spider&sor_by=published_at").unwrap_err();
        assert!(message.contains("sor_by"), "{message}");
        assert!(message.contains("page"), "{message}");
    }

    #[test]
    fn a_mistyped_number_says_which_parameter_was_wrong() {
        let message = parse("page=two").unwrap_err();
        assert!(message.contains("page"), "{message}");
    }
}
