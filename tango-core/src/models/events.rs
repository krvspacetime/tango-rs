use crate::models::youtube::{ChannelAbout, PlaylistDetail, VideoRecord};

pub enum Event {
    HarvestVideo {
        url: String,
        output: Option<String>,
    },
    HarvestPlaylist {
        url: String,
        collect_videos: bool,
        video_limit: Option<u64>,
        output: Option<String>,
    },
    HarvestChannel {
        url: String,
        limit: Option<u64>,
        /// Requested tabs, empty when the default should apply.
        tab: Vec<String>,
        all_tabs: bool,
        /// Title phrases a video must contain. Empty means no opinion.
        include: Vec<String>,
        /// Title phrases that disqualify a video.
        exclude: Vec<String>,
        /// Skip videos already stored, to resume an interrupted run.
        skip_existing: bool,
        /// Ignore what is already stored and re-fetch everything. Harvests are
        /// incremental by default.
        full: bool,
        skip_channel_refresh: bool,
        collect_playlists: bool,
        playlist_limit: Option<u64>,
        collect_videos: bool,
        video_limit: Option<u64>,
        output: Option<String>,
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
    /// Real channel metadata, upserted over the FK stub.
    SaveChannel(Box<ChannelAbout>),
    /// Registers a channel's uploads playlist so membership can be linked.
    SaveUploadsPlaylist {
        playlist_id: String,
        playlist_title: String,
        channel_id: String,
    },
    /// Stamps sync state. `complete` is false when a run was cut short, so
    /// `last_full_sync_at` is not advanced.
    MarkChannelSynced {
        channel_id: String,
        latest_published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
        complete: bool,
    },
}
