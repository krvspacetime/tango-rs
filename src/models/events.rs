use crate::models::youtube::{PlaylistDetail, VideoRecord};

pub enum Event {
    HarvestVideo {
        url: String,
        output: Option<String>,
    },
    HarvestPlaylist {
        url: String,
        collect_videos: bool,
        video_limit: u64,
        output: Option<String>,
    },
    HarvestChannel {
        url: String,
        limit: u64,
        tab: String,
        collect_playlists: bool,
        playlist_limit: u64,
        collect_videos: bool,
        video_limit: u64,
        output: Option<String>,
    },
    SaveToDatabase {
        records: Vec<VideoRecord>,
    },
}

#[derive(Clone)]
pub enum DbAction {
    SaveVideo(VideoRecord),
    SavePlaylist(PlaylistDetail),
    SavePlaylistVideoRelation {
        playlist_id: String,
        video_id: String,
        position: i32,
    },
}
