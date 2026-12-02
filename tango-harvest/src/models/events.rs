use crate::models::youtube::{ChannelAbout, Chapter, PlaylistDetail, VideoRecord};

pub enum Event {
    HarvestVideo {
        url: String,
        output: Option<String>,
        /// Also store the chapters the same yt-dlp payload carries. Off by
        /// default: the fetch is free, but the extra writes are opt-in.
        with_chapters: bool,
    },
    HarvestPlaylist {
        url: String,
        collect_videos: bool,
        video_limit: Option<u64>,
        output: Option<String>,
        with_chapters: bool,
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
        /// Also store chapters from the payloads the harvest already fetched.
        with_chapters: bool,
        output: Option<String>,
    },
}

#[derive(Clone)]
pub enum DbAction {
    SaveVideo(VideoRecord),
    /// Chapters the same yt-dlp payload already carried, normalized. Sent right
    /// after the `SaveVideo` for the same video, so the row the FK points at
    /// exists when this is processed - the queue is consumed in order.
    SaveChapters {
        video_id: String,
        chapters: Vec<Chapter>,
    },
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
