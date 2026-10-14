use crate::models::youtube_v3::ThumbnailMap;

/// The normalized size names tango-rs stores, matching the keys the Data API
/// and yt-dlp both reduce to.
#[allow(dead_code)]
pub const SIZE_NAMES: [&str; 5] = [
    "default",
    "mqdefault",
    "hqdefault",
    "sddefault",
    "maxresdefault",
];

/// Preference order for the single `thumbnail_url` column.
///
/// Deliberately not "largest": `maxres` is absent for most uploads, and a
/// 1280x720 hqdefault is the largest that reliably exists. A Short has no
/// `maxres` at all, so relying on it would leave those blank.
const PREFERENCE: [&str; 5] = [
    "hqdefault",
    "sddefault",
    "maxresdefault",
    "mqdefault",
    "default",
];

/// Picks the URL to store in the single-thumbnail column.
pub fn select_thumbnail_url(thumbnails: &ThumbnailMap) -> String {
    for key in PREFERENCE {
        if let Some(entry) = thumbnails.get(key) {
            if !entry.url.is_empty() {
                return entry.url.clone();
            }
        }
    }
    // Unknown size names still beat storing nothing.
    thumbnails
        .values()
        .find(|entry| !entry.url.is_empty())
        .map(|entry| entry.url.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::youtube_v3::ThumbnailEntry;

    fn map(pairs: &[(&str, &str)]) -> ThumbnailMap {
        pairs
            .iter()
            .map(|(k, url)| {
                (
                    k.to_string(),
                    ThumbnailEntry {
                        url: url.to_string(),
                        width: Some(480),
                        height: Some(360),
                    },
                )
            })
            .collect()
    }

    #[test]
    fn prefers_hqdefault_over_larger_absent_names() {
        let t = map(&[("default", "d"), ("hqdefault", "hq")]);
        assert_eq!(select_thumbnail_url(&t), "hq");
    }

    #[test]
    fn falls_through_when_preferred_sizes_are_missing() {
        let t = map(&[("mqdefault", "mq")]);
        assert_eq!(select_thumbnail_url(&t), "mq");
    }

    #[test]
    fn skips_empty_urls_rather_than_storing_them() {
        let t = map(&[("hqdefault", ""), ("default", "d")]);
        assert_eq!(select_thumbnail_url(&t), "d");
    }

    #[test]
    fn empty_map_yields_empty_string_not_a_panic() {
        assert_eq!(select_thumbnail_url(&ThumbnailMap::new()), "");
    }

    #[test]
    fn unknown_size_names_are_still_usable() {
        let t = map(&[("storyboard", "s")]);
        assert_eq!(select_thumbnail_url(&t), "s");
    }
}
