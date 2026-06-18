use crate::models::youtube::{ChannelEntry, VideoDetail};

pub trait YoutubeBackend {
    async fn extract_video(&self, url: &str) -> anyhow::Result<VideoDetail>;
    async fn extract_channel(
        &self,
        url: &str,
        limit: u64,
        tab: &str,
    ) -> anyhow::Result<Vec<ChannelEntry>>;
}

pub enum YoutubeBackendType {
    V3,
    Ytdlp,
}
