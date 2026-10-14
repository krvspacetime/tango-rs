use std::time::Duration;

use anyhow::Context;
use reqwest::Client;

use super::backend::YoutubeV3;
use super::error::{V3Error, classify};
use super::selector::{ChannelSelector, handle_body};
use super::thumbnails::select_thumbnail_url;
use crate::models::youtube_v3::{
    ChannelDetails, ChannelListResponse, MAX_PAGE_SIZE, Page, PlaylistItemListResponse,
    PlaylistItemResource, PlaylistListResponse, PlaylistResource, VideoListResponse, VideoResource,
    parse_count,
};

const BASE_URL: &str = "https://www.googleapis.com/youtube/v3";

/// Parts requested for a channel.
///
/// `snippet` for the display fields, `contentDetails` for the uploads playlist
/// id - the one thing the API can supply that yt-dlp cannot - and
/// `statistics` conditionally, because the counts are the point of a refresh.
const CHANNEL_PARTS_BASE: &str = "snippet,contentDetails";
const CHANNEL_PARTS_WITH_STATS: &str = "snippet,contentDetails,statistics";

const PLAYLIST_ITEM_PARTS: &str = "snippet,contentDetails";
const PLAYLIST_PARTS: &str = "snippet,contentDetails,status";
const VIDEO_PARTS: &str = "snippet,contentDetails,statistics";

/// Client for the YouTube Data API v3.
///
/// Deliberately thin: it builds parameters, calls the API, and turns the
/// response into typed models. Paging is exposed to the caller rather than
/// consumed here, so a run can report how far it got and stop deliberately.
pub struct YoutubeV3Client {
    http: Client,
    api_key: String,
}

impl YoutubeV3Client {
    pub fn new(api_key: impl Into<String>) -> anyhow::Result<Self> {
        let api_key = api_key.into();
        anyhow::ensure!(
            !api_key.trim().is_empty(),
            "YOUTUBE_API_KEY is empty; the v3 backend needs an API key"
        );

        let http = Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .user_agent("tango-rs/0.1 (youtube metadata harvester)")
            .build()
            .context("could not build the HTTP client for the YouTube v3 backend")?;

        Ok(Self { http, api_key })
    }

    /// The key with all but the last few characters masked, for logging.
    pub fn masked_key(&self) -> String {
        let key = &self.api_key;
        if key.len() <= 6 {
            "*".repeat(key.len())
        } else {
            format!("...{}", &key[key.len() - 6..])
        }
    }

    async fn get<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> anyhow::Result<T> {
        let response = self
            .http
            .get(format!("{BASE_URL}{path}"))
            .query(params)
            .send()
            .await
            .map_err(|e| V3Error::Transport {
                message: format!("{e}"),
            })?;

        let status = response.status();
        if !status.is_success() {
            let body = response.bytes().await.unwrap_or_default();
            return Err(classify(status.as_u16(), &body).into());
        }

        let body = response.text().await.map_err(|e| V3Error::Transport {
            message: format!("reading response body: {e}"),
        })?;

        serde_json::from_str(&body).map_err(|e| {
            V3Error::Malformed {
                message: format!("{path}: {e}"),
            }
            .into()
        })
    }

    /// Shared paging parameters. `maxResults` is pinned to the API ceiling
    /// rather than taken from the caller, so a run cannot accidentally ask for
    /// fewer and then treat the result as complete.
    fn page_params<'a>(page_token: Option<&'a str>) -> Vec<(&'a str, String)> {
        let mut params: Vec<(&str, String)> = vec![("maxResults", MAX_PAGE_SIZE.to_string())];
        if let Some(token) = page_token {
            params.push(("pageToken", token.to_string()));
        }
        params
    }
}

impl YoutubeV3 for YoutubeV3Client {
    async fn resolve_channel(
        &self,
        selector: &ChannelSelector,
        include_statistics: bool,
    ) -> anyhow::Result<ChannelDetails> {
        // One lookup, keyed by whichever the user supplied. The API has no
        // "resolve this URL" endpoint, so there is nothing to fall back to.
        let (lookup_key, lookup_value) = match selector {
            ChannelSelector::Id(id) => ("id", id.clone()),
            ChannelSelector::Handle(h) => {
                let body = handle_body(h).ok_or_else(|| anyhow::anyhow!("invalid handle: {h}"))?;
                ("forHandle", body)
            }
        };

        let parts = if include_statistics {
            CHANNEL_PARTS_WITH_STATS
        } else {
            CHANNEL_PARTS_BASE
        };

        let params = vec![
            ("part", parts.to_string()),
            (lookup_key, lookup_value),
            ("key", self.api_key.clone()),
        ];
        let body: ChannelListResponse = self.get("/channels", &params).await?;

        let resource = body
            .items
            .into_iter()
            .next()
            .ok_or_else(|| V3Error::NotFound {
                message: format!("no channel matched {selector:?}"),
            })?;

        // customUrl is the closest thing to a handle, but the API does not
        // guarantee it is one, so it is normalized rather than trusted.
        let handle = resource
            .snippet
            .custom_url
            .as_deref()
            .and_then(super::selector::canonical_handle);

        let stats = if include_statistics {
            resource.statistics
        } else {
            None
        };
        let statistics = stats.unwrap_or_default();

        Ok(ChannelDetails {
            id: resource.id.clone(),
            handle,
            uploads_playlist_id: resource
                .content_details
                .map(|c| c.related_playlists.uploads)
                .unwrap_or_default(),
            title: resource.snippet.title.unwrap_or_default(),
            description: resource.snippet.description,
            thumbnail_url: select_thumbnail_url(&resource.snippet.thumbnails),
            thumbnails: resource.snippet.thumbnails,
            subscriber_count: parse_count(statistics.subscriber_count.as_deref()),
            video_count: parse_count(statistics.video_count.as_deref()),
            view_count: parse_count(statistics.view_count.as_deref()),
            hidden_subscriber_count: statistics.hidden_subscriber_count,
            stats_refreshed_at: include_statistics.then(|| {
                chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap())
            }),
        })
    }

    async fn list_playlist_items(
        &self,
        playlist_id: &str,
        page_token: Option<&str>,
    ) -> anyhow::Result<Page<PlaylistItemResource>> {
        let mut params = Self::page_params(page_token);
        params.push(("part", PLAYLIST_ITEM_PARTS.to_string()));
        params.push(("playlistId", playlist_id.to_string()));
        params.push(("key", self.api_key.clone()));

        let body: PlaylistItemListResponse = self.get("/playlistItems", &params).await?;
        Ok(Page::new(body.items, body.next_page_token))
    }

    async fn list_channel_playlists(
        &self,
        channel_id: &str,
        page_token: Option<&str>,
    ) -> anyhow::Result<Page<PlaylistResource>> {
        let mut params = Self::page_params(page_token);
        params.push(("part", PLAYLIST_PARTS.to_string()));
        params.push(("channelId", channel_id.to_string()));
        params.push(("key", self.api_key.clone()));

        let body: PlaylistListResponse = self.get("/playlists", &params).await?;
        Ok(Page::new(body.items, body.next_page_token))
    }

    async fn enrich_videos(&self, ids: &[String]) -> anyhow::Result<Vec<VideoResource>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        anyhow::ensure!(
            ids.len() <= MAX_PAGE_SIZE as usize,
            "videos.list accepts at most {MAX_PAGE_SIZE} ids per call, got {}",
            ids.len()
        );

        let params = vec![
            ("part", VIDEO_PARTS.to_string()),
            ("id", ids.join(",")),
            ("maxResults", MAX_PAGE_SIZE.to_string()),
            ("key", self.api_key.clone()),
        ];
        let body: VideoListResponse = self.get("/videos", &params).await?;
        Ok(body.items)
    }
}

/// Parses a playlist item's publish time, used when deciding the incremental
/// watermark.
#[cfg(test)]
pub fn item_published_at(
    item: &PlaylistItemResource,
) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    item.snippet
        .published_at
        .as_deref()
        .and_then(crate::models::youtube_v3::parse_timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::youtube_v3::{PlaylistItemContentDetails, PlaylistItemSnippet, ResourceId};

    fn item(video_id: &str) -> PlaylistItemResource {
        PlaylistItemResource {
            id: format!("item-{video_id}"),
            snippet: PlaylistItemSnippet {
                position: Some(3),
                ..Default::default()
            },
            content_details: Some(PlaylistItemContentDetails {
                video_id: Some(video_id.to_string()),
            }),
        }
    }

    #[test]
    fn video_id_prefers_content_details() {
        assert_eq!(item("abc").video_id(), Some("abc"));
    }

    #[test]
    fn video_id_falls_back_to_resource_id() {
        let mut i = item("abc");
        i.content_details = None;
        i.snippet.resource_id = Some(ResourceId {
            video_id: Some("fallback".to_string()),
        });
        assert_eq!(i.video_id(), Some("fallback"));
    }

    #[test]
    fn deleted_playlist_entries_have_no_video_id_and_are_skipped() {
        let mut i = item("abc");
        i.content_details = Some(PlaylistItemContentDetails { video_id: None });
        i.snippet.resource_id = None;
        assert_eq!(i.video_id(), None);
    }

    #[test]
    fn empty_video_id_is_treated_as_absent() {
        let i = item("");
        assert_eq!(i.video_id(), None);
    }

    #[test]
    fn published_at_parses_the_zulu_suffix() {
        let mut i = item("abc");
        i.snippet.published_at = Some("2026-09-24T13:00:24Z".to_string());
        let parsed = item_published_at(&i).expect("timestamp should parse");
        assert_eq!(parsed.timestamp(), 1_790_254_824);
    }
}
