//! Parsing tests against recorded Data API v3 payloads.
//!
//! These are the responses the API actually returns, trimmed to the fields the
//! client reads. They exist because deserialization fails quietly in the
//! dangerous direction: a missing `#[serde(default)]` yields `None` rather
//! than an error, and a video ends up with no statistics with nothing to show
//! for it. A parse test is the only thing that catches that.

use super::youtube_v3::*;
use crate::services::youtube::v3::error;

const CHANNELS_RESPONSE: &str = r#"{
  "kind": "youtube#channelListResponse",
  "items": [{
    "id": "UCHnyfMqiRRG1u-2MsSQLbXA",
    "snippet": {
      "title": "Veritasium",
      "description": "An element of truth",
      "customUrl": "https://www.youtube.com/@veritasium",
      "thumbnails": {
        "default":  {"url": "https://yt3.ggpht.com/default.jpg",  "width": 88,  "height": 88},
        "hqdefault": {"url": "https://yt3.ggpht.com/hq.jpg",     "width": 240, "height": 240},
        "maxresdefault": {"url": "https://yt3.ggpht.com/maxres.jpg", "width": 800, "height": 800}
      }
    },
    "contentDetails": {
      "relatedPlaylists": {
        "uploads": "UUHnyfMqiRRG1u-2MsSQLbXA",
        "likes": "",
        "favorites": ""
      }
    },
    "statistics": {
      "viewCount": "1234567890",
      "subscriberCount": "21300000",
      "hiddenSubscriberCount": false,
      "videoCount": "1500"
    }
  }]
}"#;

const PLAYLIST_ITEMS_RESPONSE: &str = r#"{
  "kind": "youtube#playlistItemListResponse",
  "nextPageToken": "CBUQAA",
  "items": [
    {
      "id": "UEx2QUhSb2dlbi0x",
      "snippet": {
        "publishedAt": "2026-09-24T13:00:24Z",
        "title": "Recent video",
        "description": "A description",
        "channelId": "UCHnyfMqiRRG1u-2MsSQLbXA",
        "position": 0,
        "resourceId": {"kind": "youtube#video", "videoId": "J1WoNuemKOg"},
        "thumbnails": {"hqdefault": {"url": "https://i.ytimg.com/vi/J1WoNuemKOg/hq.jpg"}}
      },
      "contentDetails": {"videoId": "J1WoNuemKOg", "videoPublishedAt": "2026-09-24T13:00:24Z"}
    },
    {
      "id": "UEx2QUhSb2dlbi0y",
      "snippet": {
        "publishedAt": "2026-09-20T09:00:00Z",
        "position": 1,
        "resourceId": {"videoId": "del-00000001"}
      },
      "contentDetails": {"videoId": ""}
    }
  ]
}"#;

const VIDEOS_RESPONSE: &str = r#"{
  "kind": "youtube#videoListResponse",
  "items": [{
    "id": "J1WoNuemKOg",
    "snippet": {
      "channelId": "UCHnyfMqiRRG1u-2MsSQLbXA",
      "publishedAt": "2026-09-24T13:00:24Z",
      "title": "Recent video",
      "description": "A description",
      "categoryId": "27",
      "defaultAudioLanguage": "en",
      "liveBroadcastContent": "none",
      "tags": ["science", "physics"],
      "thumbnails": {"maxresdefault": {"url": "https://i.ytimg.com/vi/J1WoNuemKOg/max.jpg"}}
    },
    "contentDetails": {"duration": "PT4M13S"},
    "statistics": {"viewCount": "1234567", "likeCount": "89000", "commentCount": ""}
  }]
}"#;

#[test]
fn content_details_captions_are_parsed_from_the_api_key() {
    // The key is `caption`, not `captionsAvailable` and not `hasCaptions`. It
    // costs no extra quota because `contentDetails` is already requested on
    // every video fetch, so a rename mistake here would silently cost an ~11s
    // yt-dlp call per video to discover what was already in the response.
    let body: VideoListResponse = serde_json::from_str(
        r#"{"items":[{
            "id":"abc","snippet":{"title":"T"},
            "contentDetails":{"duration":"PT1M","caption":true}
        }]}"#,
    )
    .unwrap();
    assert_eq!(
        body.items[0].content_details.as_ref().unwrap().caption,
        Some(true)
    );
}

#[test]
fn an_absent_caption_flag_is_unknown_not_false() {
    // The distinction the column depends on. A missing `contentDetails`, or a
    // response without the field, must stay None: `false` is a definite "no
    // captions", and a transcript planner skipping on it would skip videos
    // that have captions.
    let without_details: VideoListResponse =
        serde_json::from_str(r#"{"items":[{"id":"abc","snippet":{"title":"T"}}]}"#).unwrap();
    assert!(without_details.items[0].content_details.is_none());

    let without_flag: VideoListResponse = serde_json::from_str(
        r#"{"items":[{"id":"abc","snippet":{"title":"T"},"contentDetails":{"duration":"PT1M"}}]}"#,
    )
    .unwrap();
    assert_eq!(
        without_flag.items[0]
            .content_details
            .as_ref()
            .unwrap()
            .caption,
        None
    );
}

#[test]
fn an_explicit_false_caption_flag_is_preserved() {
    // The value worth keeping: it is the one that lets a fetch be skipped.
    let body: VideoListResponse = serde_json::from_str(
        r#"{"items":[{"id":"abc","snippet":{"title":"T"},
            "contentDetails":{"duration":"PT1M","caption":false}}]}"#,
    )
    .unwrap();
    assert_eq!(
        body.items[0].content_details.as_ref().unwrap().caption,
        Some(false)
    );
}

#[test]
fn a_string_caption_flag_is_parsed_like_a_boolean() {
    // The form the API actually sends. Deserializing straight into `bool` does
    // not drop this field, it fails the whole video list response and the
    // harvest writes nothing - seen live on 2026-09-27.
    for (wire, expected) in [("\"true\"", Some(true)), ("\"false\"", Some(false))] {
        let body: VideoListResponse = serde_json::from_str(&format!(
            r#"{{"items":[{{"id":"abc","snippet":{{"title":"T"}},
                 "contentDetails":{{"duration":"PT1M","caption":{wire}}}}}]}}"#
        ))
        .unwrap();
        assert_eq!(
            body.items[0].content_details.as_ref().unwrap().caption,
            expected,
            "wire form {wire}"
        );
    }
}

#[test]
fn a_boolean_caption_flag_is_also_parsed() {
    // Both forms appear; neither is the only one.
    let body: VideoListResponse = serde_json::from_str(
        r#"{"items":[{"id":"abc","snippet":{"title":"T"},
            "contentDetails":{"duration":"PT1M","caption":true}}]}"#,
    )
    .unwrap();
    assert_eq!(
        body.items[0].content_details.as_ref().unwrap().caption,
        Some(true)
    );
}

#[test]
fn an_unrecognised_caption_flag_is_unknown_not_false() {
    // Guessing here would make a video look caption-less and get skipped,
    // which is the one outcome this column cannot afford.
    let body: VideoListResponse = serde_json::from_str(
        r#"{"items":[{"id":"abc","snippet":{"title":"T"},
            "contentDetails":{"duration":"PT1M","caption":"maybe"}}]}"#,
    )
    .unwrap();
    assert_eq!(
        body.items[0].content_details.as_ref().unwrap().caption,
        None
    );
}

const PLAYLISTS_RESPONSE: &str = r#"{
  "kind": "youtube#playlistListResponse",
  "items": [
    {
      "id": "PL_public",
      "snippet": {
        "channelId": "UCHnyfMqiRRG1u-2MsSQLbXA",
        "title": "Public playlist",
        "description": "Visible",
        "publishedAt": "2020-01-01T00:00:00Z",
        "thumbnails": {}
      },
      "contentDetails": {"itemCount": 42},
      "status": {"privacyStatus": "public"}
    },
    {
      "id": "PL_private",
      "snippet": {"channelId": "UCHnyfMqiRRG1u-2MsSQLbXA", "title": "Unlisted"},
      "contentDetails": {"itemCount": 1},
      "status": {"privacyStatus": "unlisted"}
    }
  ]
}"#;

const QUOTA_ERROR_BODY: &str = r#"{
  "error": {
    "code": 403,
    "message": "The request cannot be completed because you have exceeded your quota.",
    "errors": [{"message": "Quota exceeded", "domain": "youtube.quota", "reason": "quotaExceeded"}]
  }
}"#;

const BAD_KEY_ERROR_BODY: &str = r#"{
  "error": {
    "code": 403,
    "message": "The request is not properly authenticated.",
    "errors": [{"message": "API key not valid", "domain": "usageLimits", "reason": "keyInvalid"}]
  }
}"#;

#[test]
fn channel_response_parses_counts_that_arrive_as_strings() {
    let body: ChannelListResponse = serde_json::from_str(CHANNELS_RESPONSE).unwrap();
    let resource = &body.items[0];

    assert_eq!(resource.id, "UCHnyfMqiRRG1u-2MsSQLbXA");
    assert_eq!(
        resource
            .content_details
            .as_ref()
            .unwrap()
            .related_playlists
            .uploads,
        "UUHnyfMqiRRG1u-2MsSQLbXA"
    );

    let stats = resource.statistics.clone().unwrap();
    // The whole point: these are JSON strings, not numbers.
    assert_eq!(
        parse_count(stats.view_count.as_deref()),
        Some(1_234_567_890)
    );
    assert_eq!(
        parse_count(stats.subscriber_count.as_deref()),
        Some(21_300_000)
    );
    assert_eq!(parse_count(stats.video_count.as_deref()), Some(1500));
    assert_eq!(stats.hidden_subscriber_count, Some(false));
}

#[test]
fn empty_count_string_is_absent_not_zero() {
    // The API sends "" for a statistic it has not computed. Treating that as
    // zero would overwrite a real value on the next upsert.
    assert_eq!(parse_count(Some("")), None);
    assert_eq!(parse_count(Some("   ")), None);
    assert_eq!(parse_count(None), None);
    assert_eq!(parse_count(Some("not a number")), None);
    assert_eq!(parse_count(Some("0")), Some(0));
}

#[test]
fn missing_statistics_section_yields_no_counts() {
    let without_stats = r#"{"items":[{"id":"UC_x","snippet":{"title":"T"},
        "contentDetails":{"relatedPlaylists":{"uploads":"UU_x"}}}]}"#;
    let body: ChannelListResponse = serde_json::from_str(without_stats).unwrap();
    let resource = &body.items[0];
    assert!(resource.statistics.is_none());
    assert_eq!(
        resource
            .content_details
            .as_ref()
            .unwrap()
            .related_playlists
            .uploads,
        "UU_x"
    );
}

#[test]
fn playlist_items_carry_position_and_page_token() {
    let body: PlaylistItemListResponse = serde_json::from_str(PLAYLIST_ITEMS_RESPONSE).unwrap();

    assert_eq!(body.next_page_token.as_deref(), Some("CBUQAA"));
    assert_eq!(body.items[0].snippet.position, Some(0));
    assert_eq!(body.items[0].video_id(), Some("J1WoNuemKOg"));
    assert_eq!(body.items[0].id, "UEx2QUhSb2dlbi0x");
}

#[test]
fn deleted_playlist_entries_keep_their_id_via_resource_id() {
    // The API blanks contentDetails.videoId for a deleted or private video but
    // leaves the original id in resourceId. Keeping it preserves the
    // membership row; the video then simply never appears in enrichment.
    let body: PlaylistItemListResponse = serde_json::from_str(PLAYLIST_ITEMS_RESPONSE).unwrap();
    assert_eq!(body.items[1].video_id(), Some("del-00000001"));
}

#[test]
fn an_entry_with_no_id_anywhere_is_reported_as_absent() {
    let no_id = r#"{"items":[{"id":"item1","snippet":{"position":0}}]}"#;
    let body: PlaylistItemListResponse = serde_json::from_str(no_id).unwrap();
    assert_eq!(body.items[0].video_id(), None);
}

#[test]
fn camel_case_response_keys_are_not_silently_dropped() {
    // A missing #[serde(rename)] on a camelCase key deserializes to None
    // rather than erroring, because of the #[serde(default)]. That loses data
    // with no warning at all, so each block is asserted explicitly here.
    let channels: ChannelListResponse = serde_json::from_str(CHANNELS_RESPONSE).unwrap();
    assert!(
        channels.items[0].content_details.is_some(),
        "contentDetails did not deserialize"
    );
    assert!(
        channels.items[0].statistics.is_some(),
        "statistics did not deserialize"
    );

    let playlists: PlaylistListResponse = serde_json::from_str(PLAYLISTS_RESPONSE).unwrap();
    assert!(playlists.items[0].content_details.is_some());
    assert!(playlists.items[0].status.is_some());

    let videos: VideoListResponse = serde_json::from_str(VIDEOS_RESPONSE).unwrap();
    assert!(videos.items[0].content_details.is_some());
    assert!(videos.items[0].statistics.is_some());

    let items: PlaylistItemListResponse = serde_json::from_str(PLAYLIST_ITEMS_RESPONSE).unwrap();
    assert!(items.items[0].content_details.is_some());
}

#[test]
fn video_response_parses_statistics_and_duration() {
    let body: VideoListResponse = serde_json::from_str(VIDEOS_RESPONSE).unwrap();
    let video = &body.items[0];

    let stats = video.statistics.clone().unwrap();
    assert_eq!(parse_count(stats.view_count.as_deref()), Some(1_234_567));
    assert_eq!(parse_count(stats.like_count.as_deref()), Some(89_000));
    // Empty string, not zero.
    assert_eq!(parse_count(stats.comment_count.as_deref()), None);

    assert_eq!(
        video.content_details.as_ref().unwrap().duration.as_deref(),
        Some("PT4M13S")
    );
    assert_eq!(video.snippet.default_audio_language.as_deref(), Some("en"));
    assert_eq!(
        video.snippet.live_broadcast_content.as_deref(),
        Some("none")
    );
    assert_eq!(video.snippet.tags.as_ref().unwrap().len(), 2);
}

#[test]
fn playlists_report_their_real_item_count_and_privacy() {
    let body: PlaylistListResponse = serde_json::from_str(PLAYLISTS_RESPONSE).unwrap();

    let public = &body.items[0];
    assert_eq!(
        public.content_details.as_ref().unwrap().item_count,
        Some(42)
    );
    assert_eq!(
        public.status.as_ref().unwrap().privacy_status.as_deref(),
        Some("public")
    );

    let unlisted = &body.items[1];
    assert_eq!(
        unlisted.status.as_ref().unwrap().privacy_status.as_deref(),
        Some("unlisted")
    );
}

#[test]
fn quota_exhaustion_is_distinguished_from_a_rejected_key() {
    // Both arrive as 403. Collapsing them would make "out of quota" look like
    // "your key is wrong", and the fix for each is completely different.
    let quota = error::classify(403, QUOTA_ERROR_BODY.as_bytes());
    assert!(quota.is_quota_exhausted(), "expected quota, got {quota}");
    assert!(quota.should_fall_back());

    let bad_key = error::classify(403, BAD_KEY_ERROR_BODY.as_bytes());
    assert!(!bad_key.is_quota_exhausted(), "got {bad_key}");
    assert!(!bad_key.should_fall_back(), "a bad key must not fall back");
}

#[test]
fn an_invalid_key_arriving_as_bad_request_is_still_a_key_error() {
    // Observed live: an invalid key comes back as 400 with reason keyInvalid,
    // not 403. Classifying by status alone reported it as "not found", which
    // points the operator at the wrong problem entirely.
    let body = br#"{"error":{"code":400,"message":"API key not valid.",
        "errors":[{"reason":"keyInvalid","domain":"usageLimits"}]}}"#;
    let classified = error::classify(400, body);
    assert!(!classified.is_quota_exhausted());
    assert!(
        !classified.should_fall_back(),
        "a bad key must not fall back"
    );
    assert!(
        matches!(classified, error::V3Error::InvalidKey { .. }),
        "expected InvalidKey, got {classified}"
    );
}

#[test]
fn daily_limit_is_treated_as_quota() {
    let body = br#"{"error":{"errors":[{"reason":"dailyLimitExceeded"}]}}"#;
    let classified = error::classify(403, body);
    assert!(classified.is_quota_exhausted(), "got {classified}");
    assert!(classified.should_fall_back());
}

#[test]
fn unparseable_error_body_still_classifies_by_status() {
    let classified = error::classify(500, b"<html>gateway error</html>");
    assert!(matches!(classified, error::V3Error::Malformed { .. }));
}

#[test]
fn rate_limit_status_is_treated_as_quota() {
    // 429 is not officially documented for this API but is what proxies and
    // the frontend return when throttling.
    let classified = error::classify(429, b"");
    assert!(classified.is_quota_exhausted());
    assert!(classified.should_fall_back());
}

#[test]
fn missing_channel_is_not_found_not_a_transport_failure() {
    let classified = error::classify(
        404,
        br#"{"error":{"errors":[{"reason":"channelNotFound"}]}}"#,
    );
    assert!(matches!(classified, error::V3Error::NotFound { .. }));
    assert!(!classified.should_fall_back());
}

#[test]
fn a_response_missing_optional_fields_still_parses() {
    // Every optional block absent at once. If any of these lose a
    // #[serde(default)], a sparse response becomes a hard failure.
    let sparse = r#"{"items":[{"id":"UC_x","snippet":{}}]}"#;
    let body: ChannelListResponse = serde_json::from_str(sparse).unwrap();
    let resource = &body.items[0];
    assert!(resource.snippet.title.is_none());
    assert!(resource.content_details.is_none());
    assert!(resource.statistics.is_none());
}
