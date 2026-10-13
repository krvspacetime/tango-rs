use crate::models::youtube::{ChannelAbout, ChannelEntry, PlaylistDetail, VideoDetail};

pub trait YoutubeBackend {
    async fn extract_video(&self, url: &str) -> anyhow::Result<VideoDetail>;
    /// Lists one channel tab. `None` lists it to the end rather than capping
    /// the listing, which is the default a run without `--limit` gets.
    async fn extract_channel(
        &self,
        url: &str,
        limit: Option<u64>,
        tab: &str,
    ) -> anyhow::Result<Vec<ChannelEntry>>;

    /// Extract parent playlist metadata and its internal flat video entries [3.1.2]
    async fn extract_playlist_metadata(&self, url: &str) -> anyhow::Result<PlaylistDetail>;

    /// Queries the channel's playlists tab and returns a flat summary of playlists owned by the channel
    async fn extract_channel_playlists(
        &self,
        url: &str,
        limit: Option<u64>,
    ) -> anyhow::Result<Vec<PlaylistDetail>>;

    /// Fetches channel-level metadata from the channel's `/about` tab.
    ///
    /// This is the only yt-dlp path that yields anything about the channel
    /// itself rather than its videos. It supplies the handle, title,
    /// description, thumbnails, and subscriber count. `video_count`,
    /// lifetime `view_count`, and `hidden_subscriber_count` are not exposed
    /// and are left to the Data API v3 backend.
    async fn extract_channel_about(&self, url: &str) -> anyhow::Result<ChannelAbout>;
}
