use std::collections::HashMap;

use crate::models::youtube::{SubtitleAvailability, VideoDetail};

pub fn inspect_subtitles(detail: &VideoDetail) -> SubtitleAvailability {
    let empty = HashMap::new();

    let manual = detail.subtitles.as_ref().unwrap_or(&empty);
    let auto = detail.automatic_captions.as_ref().unwrap_or(&empty);

    let mut manual_langs: Vec<String> = manual.keys().cloned().collect();
    manual_langs.sort();

    let mut auto_langs: Vec<String> = auto
        .iter()
        .filter(|(_, tracks)| {
            tracks
                .iter()
                .any(|t| t.ext.as_deref() == Some("vtt") && t.is_native())
        })
        .map(|(lang, _)| lang.clone())
        .collect();
    auto_langs.sort();

    SubtitleAvailability {
        manual_langs,
        auto_langs,
    }
}
