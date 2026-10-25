use crate::models::youtube_v3::{
    ChannelDetails, Page, PlaylistItemResource, PlaylistResource, VideoResource,
};
use crate::services::youtube::v3::selector::ChannelSelector;

/// The Data API v3 port, deliberately shaped differently from
/// [`crate::services::youtube::backend::YoutubeBackend`].
///
/// The yt-dlp trait is URL-first and truncating: each method answers "give me
/// the first N of this URL". The Data API is neither. It is id-first - there
/// is no URL to resolve - and it is paged, where following `nextPageToken` is
/// mandatory rather than optional. Anything past the first 50 items is simply
/// absent unless the caller asks for it.
///
/// Forcing v3 into the yt-dlp shape would have meant dropping paging, which is
/// silently wrong rather than loudly wrong, and dropping the 50-id batching
/// that makes the API worth using at all.
///
/// Note the tradeoff: native `async fn` in traits means these are not
/// automatically `Send`, so they cannot be handed straight to `tokio::spawn`.
/// That is acceptable while the client is sequential per call, and the batching
/// does the throughput work instead.
pub trait YoutubeV3 {
    /// Resolves a handle or id to a channel, including its uploads playlist id.
    ///
    /// `include_statistics` is worth being deliberate about: every call costs
    /// a unit whether or not `statistics` is requested, but the counts are the
    /// only source of `video_count`, `view_count`, and
    /// `hidden_subscriber_count`, so skipping them means those columns stay null
    /// forever.
    async fn resolve_channel(
        &self,
        selector: &ChannelSelector,
        include_statistics: bool,
    ) -> anyhow::Result<ChannelDetails>;

    /// One page of a playlist's items.
    ///
    /// For the uploads playlist this is the channel's videos, newest first.
    /// The same endpoint serves arbitrary playlists.
    async fn list_playlist_items(
        &self,
        playlist_id: &str,
        page_token: Option<&str>,
    ) -> anyhow::Result<Page<PlaylistItemResource>>;

    /// One page of a channel's playlists.
    async fn list_channel_playlists(
        &self,
        channel_id: &str,
        page_token: Option<&str>,
    ) -> anyhow::Result<Page<PlaylistResource>>;

    /// Detail for up to 50 videos in a single call.
    ///
    /// `videos.list` costs one unit regardless of how many ids are passed, so
    /// this is the difference between one request per fifty videos and one per
    /// video. Ids beyond 50 are ignored rather than silently truncated, so a
    /// caller passing more has a bug worth surfacing.
    async fn enrich_videos(&self, ids: &[String]) -> anyhow::Result<Vec<VideoResource>>;
}
