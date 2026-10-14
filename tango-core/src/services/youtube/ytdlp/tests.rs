//! Tests for the yt-dlp path.
//!
//! The argument assertions exist because `--ies` is yt-dlp's alias for
//! `--use-extractors`, not `--ignore-extractors`. One call site passed `youtube`
//! where it needed `youtube:tab,youtube`, and every playlist fetch in the
//! project failed with "No suitable extractor found" without a single test
//! failing. The bug looked like a YouTube problem, so nothing pointed here.
//!
//! The fixtures are real recorded payloads, trimmed to the fields the code
//! reads. Deserialization fails quietly in the dangerous direction: a missing
//! `#[serde(default)]` yields `None` instead of an error, and a video ends up
//! with no statistics with nothing to show for it.

use super::*;

// ---------------------------------------------------------------------------
// Argument vectors
// ---------------------------------------------------------------------------

/// The value following `--ies` in an argument vector.
fn extractor_allowlist(args: &[String]) -> Option<&str> {
    args.iter()
        .position(|a| a == "--ies")
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

#[test]
fn watch_urls_allow_only_the_youtube_extractor() {
    let args = video_args("https://www.youtube.com/watch?v=abc");
    // Narrowing is correct here: a watch URL is served by `youtube`.
    assert_eq!(extractor_allowlist(&args), Some("youtube"));
    assert!(args.contains(&"--no-playlist".to_string()));
}

#[test]
fn playlist_and_channel_urls_must_allow_youtube_tab() {
    // The bug. `youtube:tab` serves playlist and channel URLs; excluding it
    // makes the extractor decline and every call fail.
    for args in [
        playlist_args("https://www.youtube.com/playlist?list=PL_x"),
        channel_args("https://www.youtube.com/@x/videos", Some(5)),
        channel_about_args("https://www.youtube.com/@x/about"),
    ] {
        assert_eq!(
            extractor_allowlist(&args),
            Some("youtube:tab,youtube"),
            "a playlist or channel URL needs youtube:tab in the allowlist"
        );
    }
}

#[test]
fn the_target_url_is_the_final_argument() {
    // yt-dlp takes the URL last. Anywhere else and it is silently ignored.
    let url = "https://www.youtube.com/watch?v=abc";
    assert_eq!(video_args(url).last().unwrap(), url);

    let channel = "https://www.youtube.com/@x/videos";
    assert_eq!(channel_args(channel, Some(5)).last().unwrap(), channel);

    let playlist = "https://www.youtube.com/playlist?list=PL_x";
    assert_eq!(playlist_args(playlist).last().unwrap(), playlist);
}

#[test]
fn the_limit_is_passed_as_playlist_end() {
    // Not just truncating client-side: yt-dlp has to stop fetching too,
    // otherwise a limit of 5 still enumerates the whole tab.
    let args = channel_args("https://www.youtube.com/@x/videos", Some(7));
    assert!(args.contains(&"--playlist-end=7".to_string()));
}

#[test]
fn an_unlimited_listing_sends_no_playlist_end_at_all() {
    // A run without `--limit` harvests the tab to the end, and the way to say
    // that to yt-dlp is the absence of `--playlist-end`. Sending a huge number
    // instead would cap the tab at a number nobody chose, and would make the
    // "listing came back short of the limit" completeness test meaningless.
    let args = channel_args("https://www.youtube.com/@x/videos", None);
    assert!(!args.iter().any(|a| a.starts_with("--playlist-end")));
    assert_eq!(args.last().unwrap(), "https://www.youtube.com/@x/videos");
}

#[test]
fn flat_playlist_listings_never_download() {
    // `--flat-playlist` is the guarantee: yt-dlp does not resolve or fetch the
    // entries of a flat listing, so there is nothing for it to download. That is
    // the property worth pinning.
    //
    // Deliberately not asserting that `--skip-download` is absent. It rides
    // along on the playlist call as a second line of defence, and it is what
    // would stop a media fetch if `--flat-playlist` were ever dropped from that
    // argument set. Pinning its absence would trade a real safeguard for a
    // tidier-looking test.
    for args in [
        channel_args("https://www.youtube.com/@x/videos", Some(5)),
        playlist_args("https://www.youtube.com/playlist?list=PL_x"),
    ] {
        assert!(args.contains(&"--flat-playlist".to_string()));
        // Nothing here is ever written to disk, so a bare filename is never
        // enough: without an output template yt-dlp would reject a real
        // download rather than litter the working directory.
        assert!(!args.iter().any(|a| a == "--no-simulate" || a == "-o"));
    }
}

#[test]
fn single_object_fetches_skip_the_flat_flag() {
    // With --flat-playlist the about tab yields nothing at all, so this is the
    // difference between a working metadata fetch and a silent empty result.
    let args = channel_about_args("https://www.youtube.com/@x/about");
    assert!(!args.contains(&"--flat-playlist".to_string()));
    assert!(args.contains(&"--dump-single-json".to_string()));
}

#[test]
fn every_invocation_ignores_user_config_and_bounds_its_own_socket() {
    for args in [
        video_args("https://www.youtube.com/watch?v=abc"),
        channel_args("https://www.youtube.com/@x/videos", Some(5)),
        playlist_args("https://www.youtube.com/playlist?list=PL_x"),
        channel_about_args("https://www.youtube.com/@x/about"),
    ] {
        assert!(args.contains(&"--ignore-config".to_string()));
        assert!(args.contains(&"--socket-timeout".to_string()));
        assert!(args.contains(&"30".to_string()));
    }
}

// ---------------------------------------------------------------------------
// URL normalization
// ---------------------------------------------------------------------------

#[test]
fn a_tab_is_appended_to_a_bare_channel_url() {
    assert_eq!(
        normalize_channel_url("https://www.youtube.com/@example", "shorts"),
        "https://www.youtube.com/@example/shorts"
    );
}

#[test]
fn an_existing_tab_is_not_appended_twice() {
    for tab in ["videos", "shorts", "live", "playlists"] {
        let url = format!("https://www.youtube.com/@example/{tab}");
        assert_eq!(normalize_channel_url(&url, "videos"), url);
    }
}

#[test]
fn a_trailing_slash_does_not_produce_a_double_slash() {
    assert_eq!(
        normalize_channel_url("https://www.youtube.com/@example/", "videos"),
        "https://www.youtube.com/@example/videos"
    );
}

#[test]
fn a_non_channel_url_is_left_alone() {
    // A playlist URL is not a channel; appending a tab to it would produce a
    // URL that does not exist.
    let playlist = "https://www.youtube.com/playlist?list=PL_x";
    assert_eq!(normalize_channel_url(playlist, "videos"), playlist);

    let watch = "https://www.youtube.com/watch?v=abc";
    assert_eq!(normalize_channel_url(watch, "videos"), watch);
}

// ---------------------------------------------------------------------------
// Retry classification
// ---------------------------------------------------------------------------

#[test]
fn deleted_and_gated_videos_are_not_retried() {
    // Retrying these burns the whole budget on a row that is never coming back.
    for message in [
        "ERROR: [youtube] abc: This video is unavailable",
        "ERROR: Video unavailable. This video is private",
        "ERROR: This video has been removed by the uploader",
        "ERROR: [youtube] abc: Video not found",
        "ERROR: Sign in to confirm your age",
    ] {
        assert!(is_permanent(message), "should not retry: {message}");
    }
}

#[test]
fn transient_failures_are_retried() {
    for message in [
        "ERROR: unable to download video data: HTTP Error 429: Too Many Requests",
        "ERROR: read timed out",
        "ERROR: unable to resolve host",
    ] {
        assert!(!is_permanent(message), "should retry: {message}");
    }
}

#[test]
fn permanence_is_case_insensitive() {
    assert!(is_permanent("error: this video is UNAVAILABLE"));
}

// ---------------------------------------------------------------------------
// Recorded payloads
// ---------------------------------------------------------------------------

/// A real `--dump-json` payload, trimmed to the fields `VideoDetail` reads.
const VIDEO_JSON: &str = r#"{
  "id": "wt4p2oalmRY",
  "title": "Is spider web really stronger than steel?",
  "webpage_url": "https://www.youtube.com/watch?v=wt4p2oalmRY",
  "duration": 159.0,
  "duration_string": "2:39",
  "channel_id": "UCHnyfMqiRRG1u-2MsSQLbXA",
  "channel": "Veritasium",
  "uploader_id": "@veritasium",
  "view_count": 1234567,
  "like_count": 89000,
  "comment_count": 4200,
  "upload_date": "20260802",
  "timestamp": 1785670871,
  "description": "Spiders make stronger silk than steel.",
  "tags": ["spider", "silk"],
  "categories": ["Science & Technology"],
  "age_limit": 0,
  "is_live": false,
  "was_live": false,
  "thumbnails": [
    {"url": "https://i.ytimg.com/vi/wt4p2oalmRY/hq.jpg", "width": 480, "height": 360}
  ],
  "subtitles": {
    "en": [{"ext": "vtt", "url": "https://example/en.vtt", "name": "English"}]
  },
  "automatic_captions": {
    "en": [
      {"ext": "vtt", "url": "https://example/en-auto.vtt", "name": "English auto"},
      {"ext": "vtt", "url": "https://example/fr.vtt?tlang=fr", "name": "French"}
    ]
  }
}"#;

#[test]
fn a_recorded_video_payload_parses() {
    let detail: VideoDetail = serde_json::from_str(VIDEO_JSON).unwrap();
    assert_eq!(detail.id, "wt4p2oalmRY");
    assert_eq!(detail.view_count, Some(1_234_567));
    assert_eq!(detail.duration, Some(159.0));
    assert_eq!(
        detail.tags.unwrap(),
        vec!["spider".to_string(), "silk".to_string()]
    );
}

/// A real `--dump-json` flat listing entry, using yt-dlp's playlist-prefixed
/// field names.
const CHANNEL_ENTRY_JSON: &str = r#"{
  "id": "VKlulHwMxgU",
  "title": "What happens when you open the valve?",
  "duration": 94.0,
  "duration_string": "1:34",
  "url": "https://www.youtube.com/watch?v=VKlulHwMxgU",
  "webpage_url": "https://www.youtube.com/watch?v=VKlulHwMxgU",
  "thumbnails": [
    {"url": "https://i.ytimg.com/vi/VKlulHwMxgU/hq.jpg", "width": 480, "height": 360}
  ],
  "playlist_id": "UUHnyfMqiRRG1u-2MsSQLbXA",
  "playlist_title": "Veritasium - Shorts",
  "playlist_index": 0,
  "playlist_channel_id": "UCHnyfMqiRRG1u-2MsSQLbXA",
  "playlist_channel": "Veritasium",
  "playlist_uploader_id": "@veritasium"
}"#;

#[test]
fn a_recorded_flat_listing_entry_parses() {
    let entry: ChannelEntry = serde_json::from_str(CHANNEL_ENTRY_JSON).unwrap();
    assert_eq!(entry.id, "VKlulHwMxgU");
    assert_eq!(entry.playlist_index, Some(0));
    // These arrive playlist-prefixed. Reading them from the unprefixed name
    // yields None, which is how uploads membership was silently lost.
    assert_eq!(
        entry.channel_id.as_deref(),
        Some("UCHnyfMqiRRG1u-2MsSQLbXA")
    );
    assert_eq!(entry.channel.as_deref(), Some("Veritasium"));
}

#[test]
fn a_flat_entry_without_playlist_fields_still_parses() {
    // Not every listing carries them, and one malformed entry must not abort
    // the page.
    let minimal = r#"{"id":"abc","title":"T"}"#;
    let entry: ChannelEntry = serde_json::from_str(minimal).unwrap();
    assert_eq!(entry.id, "abc");
    assert!(entry.channel_id.is_none());
}

/// A real `--dump-single-json` payload from an `/about` fetch. The handle
/// arrives as `id`, not under a `handle` key.
const CHANNEL_ABOUT_JSON: &str = r#"{
  "id": "@veritasium",
  "channel": "Veritasium",
  "channel_id": "UCHnyfMqiRRG1u-2MsSQLbXA",
  "title": "Veritasium",
  "description": "An element of truth",
  "channel_follower_count": 21300000,
  "thumbnails": [
    {"url": "https://yt3.ggpht.com/hq.jpg", "width": 240, "height": 240}
  ]
}"#;

#[test]
fn a_recorded_about_payload_reads_the_handle_from_id() {
    let about: ChannelAbout = serde_json::from_str(CHANNEL_ABOUT_JSON).unwrap();
    assert_eq!(about.channel_id, "UCHnyfMqiRRG1u-2MsSQLbXA");
    // The handle is the `id` field. Reading `handle` yields None, and the
    // channel silently loses its @name.
    assert_eq!(about.handle.as_deref(), Some("@veritasium"));
    assert_eq!(about.channel_follower_count, Some(21_300_000));
}

#[test]
fn caption_availability_separates_manual_from_native_auto() {
    let detail: VideoDetail = serde_json::from_str(VIDEO_JSON).unwrap();
    let availability = crate::services::youtube::subtitle::inspect_subtitles(&detail);

    assert_eq!(availability.manual_langs, vec!["en".to_string()]);
    // The French auto caption is a machine translation (tlang=fr) and must not
    // count as a natively-available track.
    assert_eq!(availability.auto_langs, vec!["en".to_string()]);
}

#[test]
fn a_video_with_no_captions_reports_none() {
    let no_captions = r#"{"id":"abc","title":"T"}"#;
    let detail: VideoDetail = serde_json::from_str(no_captions).unwrap();
    let availability = crate::services::youtube::subtitle::inspect_subtitles(&detail);
    assert!(availability.manual_langs.is_empty());
    assert!(availability.auto_langs.is_empty());
}

#[test]
fn a_sparse_video_payload_still_parses() {
    // Everything optional missing at once. If any field loses a
    // #[serde(default)], a sparse real payload becomes a hard failure.
    let sparse = r#"{"id":"abc","title":"T"}"#;
    let detail: VideoDetail = serde_json::from_str(sparse).unwrap();
    assert_eq!(detail.id, "abc");
    assert!(detail.thumbnails.is_none());
    assert!(detail.subtitles.is_none());
}
