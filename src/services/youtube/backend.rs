use crate::models::youtube::{ChannelEntry, PlaylistDetail, VideoDetail};

pub trait YoutubeBackend {
    async fn extract_video(&self, url: &str) -> anyhow::Result<VideoDetail>;
    async fn extract_channel(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
    ) -> anyhow::Result<Vec<ChannelEntry>>;

    /// Extract parent playlist metadata and its internal flat video entries [3.1.2]
    async fn extract_playlist_metadata(&self, url: &str) -> anyhow::Result<PlaylistDetail>;

    /// Queries the channel's playlists tab and returns a flat summary of playlists owned by the channel
    async fn extract_channel_playlists(
        &self,
        url: &str,
        limit: u64,
    ) -> anyhow::Result<Vec<PlaylistDetail>>;
}
