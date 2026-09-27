use std::collections::HashMap;

use crate::models::youtube::{SubtitleAvailability, SubtitleTrack, VideoDetail};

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

    let mut tracks = Vec::new();
    for (source, pool) in [("manual", manual), ("auto", auto)] {
        for (lang, variants) in pool {
            for track in variants {
                // WebVTT only: it is what the parser reads, and accepting
                // another format here would store a URL the fetch cannot use.
                // Native only, because a machine translation is a rendering of
                // some other track rather than a track in this language.
                if track.ext.as_deref() != Some("vtt") || !track.is_native() {
                    continue;
                }
                let Some(url) = track.url.as_ref().filter(|u| !u.is_empty()) else {
                    continue;
                };
                let track = SubtitleTrack {
                    lang: lang.clone(),
                    source: source.to_string(),
                    url: url.clone(),
                };
                if !tracks.contains(&track) {
                    tracks.push(track);
                }
            }
        }
    }
    tracks.sort_by(|a, b| (&a.lang, &a.source).cmp(&(&b.lang, &b.source)));

    SubtitleAvailability {
        manual_langs,
        auto_langs,
        tracks,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A payload with one manual track, and an auto track list mixing a native
    /// English VTT with a machine translation.
    fn detail() -> VideoDetail {
        serde_json::from_str(
            r#"{
              "id": "abc",
              "title": "T",
              "subtitles": {
                "en": [{"ext": "vtt", "url": "https://example/en.vtt", "name": "English"}]
              },
              "automatic_captions": {
                "en": [{"ext": "vtt", "url": "https://example/en-auto.vtt"}],
                "fr": [{"ext": "vtt", "url": "https://example/fr.vtt?tlang=fr"}]
              }
            }"#,
        )
        .unwrap()
    }

    #[test]
    fn a_machine_translation_is_not_a_natively_available_track() {
        // The French entry is a translation of another track, not a track that
        // exists in French. Counting it would make a source policy resolve
        // 'fr' to a language the creator never captioned.
        let availability = inspect_subtitles(&detail());
        assert_eq!(availability.manual_langs, vec!["en".to_string()]);
        assert_eq!(availability.auto_langs, vec!["en".to_string()]);
    }

    #[test]
    fn languages_are_sorted_so_two_harvests_agree() {
        // Stored as jsonb and compared across runs, so the order has to be
        // stable rather than whatever the deserialised map happened to yield.
        let many = serde_json::from_str(
            r#"{"id":"abc","title":"T","subtitles":{
                 "en":[{"ext":"vtt","url":"u"}],
                 "de":[{"ext":"vtt","url":"u"}],
                 "es":[{"ext":"vtt","url":"u"}]}}"#,
        )
        .unwrap();
        assert_eq!(
            inspect_subtitles(&many).manual_langs,
            vec!["de".to_string(), "en".to_string(), "es".to_string()]
        );
    }

    #[test]
    fn the_stored_json_shape_is_pinned() {
        // The key names are the on-disk contract in
        // `videos.subtitle_availability` and in the COMMENT in migration 0008.
        // Renaming either side without the other would leave a column that
        // reads back as empty rather than as an error.
        //
        // `tracks` is ordered by (lang, source), so `auto` precedes `manual`
        // for the same language. Deliberate, for the same reason the language
        // lists are sorted: two harvests of the same video must produce
        // identical JSON, or every row looks changed.
        let json = serde_json::to_value(inspect_subtitles(&detail())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "manual_langs": ["en"],
                "auto_langs": ["en"],
                "tracks": [
                    {"lang": "en", "source": "auto", "url": "https://example/en-auto.vtt"},
                    {"lang": "en", "source": "manual", "url": "https://example/en.vtt"},
                ],
            })
        );
    }

    #[test]
    fn a_translation_never_reaches_the_download_list() {
        // It is excluded from the language lists, so it must be excluded here
        // too - otherwise a fetch could store a French transcript the
        // resolver never asked for.
        let availability = inspect_subtitles(&detail());
        assert!(availability.tracks.iter().all(|t| t.lang != "fr"));
    }

    #[test]
    fn a_row_written_before_tracks_existed_still_deserialises() {
        // Availability is persisted, so the shape can change under a stored
        // row. Failing here would make every previously harvested video
        // unreadable rather than merely missing a URL.
        let old: SubtitleAvailability =
            serde_json::from_str(r#"{"manual_langs":["en"],"auto_langs":[]}"#).unwrap();
        assert!(old.tracks.is_empty());
    }

    #[test]
    fn a_track_without_a_url_is_not_usable_and_is_dropped() {
        let no_url =
            serde_json::from_str(r#"{"id":"abc","title":"T","subtitles":{"en":[{"ext":"vtt"}]}}"#)
                .unwrap();
        let availability = inspect_subtitles(&no_url);
        // The language is still known, so the policy can still reason about
        // it; there is just nothing to download.
        assert_eq!(availability.manual_langs, vec!["en".to_string()]);
        assert!(availability.tracks.is_empty());
    }

    #[test]
    fn a_non_vtt_format_is_not_offered_for_download() {
        // The parser reads WebVTT. Storing a json3 URL would fetch successfully
        // and then fail to parse, which is a far worse error than not having it.
        let srv = serde_json::from_str(
            r#"{"id":"abc","title":"T","subtitles":{"en":[{"ext":"srv3","url":"u"}]}}"#,
        )
        .unwrap();
        assert!(inspect_subtitles(&srv).tracks.is_empty());
    }

    #[test]
    fn availability_round_trips_through_the_database_representation() {
        // The column is only useful if it can be read back: a source policy
        // resolves against these exact two sets.
        let original = inspect_subtitles(&detail());
        let encoded = serde_json::to_string(&original).unwrap();
        let decoded: SubtitleAvailability = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, original);
    }

    #[test]
    fn a_video_with_no_captions_stores_empty_lists_not_null() {
        // Empty is a real answer and must survive as one. NULL means the
        // backend never looked, and the two mean different things to a policy.
        let none: VideoDetail = serde_json::from_str(r#"{"id":"abc","title":"T"}"#).unwrap();
        let availability = inspect_subtitles(&none);
        assert!(availability.manual_langs.is_empty());
        assert!(availability.auto_langs.is_empty());
        assert!(availability.tracks.is_empty());

        let json = serde_json::to_value(&availability).unwrap();
        assert_eq!(
            json,
            serde_json::json!({ "manual_langs": [], "auto_langs": [], "tracks": [] })
        );
    }
}
