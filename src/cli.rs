use argh::FromArgs;
use tango_harvest::models::events::Event;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum YoutubeBackendType {
    Ytdlp,
    V3,
}

impl argh::FromArgValue for YoutubeBackendType {
    fn from_arg_value(value: &str) -> Result<Self, String> {
        match value.to_lowercase().as_str() {
            "ytdlp" | "yt-dlp" => Ok(Self::Ytdlp),
            "v3" | "youtube-v3" => Ok(Self::V3),
            _ => Err(format!(
                "Invalid backend '{}'. Choose 'ytdlp' or 'v3'.",
                value
            )),
        }
    }
}

#[derive(FromArgs, PartialEq, Debug)]
/// Tango: A lightweight YouTube metadata harvesting tool.
pub struct Args {
    #[argh(option, default = "YoutubeBackendType::Ytdlp")]
    /// backend engine to use: 'ytdlp' or 'v3' (default: ytdlp).
    pub backend: YoutubeBackendType,

    #[argh(option)]
    /// seconds any single yt-dlp invocation may take. default 120, or
    /// YTDL_TIMEOUT. raise it for a very large channel tab, where listing
    /// thousands of entries can outlast the default and fails the whole run.
    pub timeout: Option<u64>,

    #[argh(option)]
    /// database profile, by name. resolves to the DB_URL_<PROFILE> environment
    /// variable, e.g. --profile staging reads DB_URL_STAGING. with no profile,
    /// DB_URL or the individual DB_* settings are used. picks which database a
    /// command talks to; it does not copy data between databases.
    pub profile: Option<String>,

    #[argh(subcommand)]
    pub subcommand: Subcommand,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand)]
pub enum Subcommand {
    Video(VideoCommand),
    Playlist(PlaylistCommand),
    Channel(ChannelCommand),
    Bootstrap(BootstrapCommand),
    Migrate(MigrateCommand),
    Categorize(CategorizeCommand),
    Search(SearchCommand),
    SearchTranscripts(SearchTranscriptsCommand),
    Doctor(DoctorCommand),
    Transcript(TranscriptCommand),
    Chapters(ChaptersCommand),
    Status(StatusCommand),
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "transcript")]
/// Fetch and index transcripts for a channel's harvested videos.
pub struct TranscriptCommand {
    #[argh(positional)]
    /// channel handle, UC... id, or channel URL. optional, so the other
    /// filters can be used on their own - --id needs no channel at all.
    pub channel: Option<String>,

    #[argh(option, default = "5")]
    /// how many videos to attempt. (default: 5)
    pub limit: u64,

    #[argh(option)]
    /// only these videos, by id. repeatable. bypasses the channel, so
    /// `--id` alone is valid.
    pub id: Vec<String>,

    #[argh(option)]
    /// only videos from these channel tabs: videos, shorts, live, playlists.
    /// repeatable. NOTE: only the yt-dlp backend records a tab, so this
    /// matches nothing on a v3-harvested channel - see the README.
    pub tab: Vec<String>,

    #[argh(option)]
    /// keep only videos whose title contains this, case-insensitive. same
    /// phrases as the channel harvest's --include.
    pub include: Vec<String>,

    #[argh(option)]
    /// drop videos whose title contains this. applied after --include.
    pub exclude: Vec<String>,

    #[argh(option)]
    /// only videos at least this many seconds long. skips the short filler
    /// that is rarely worth a transcript fetch.
    pub min_duration: Option<u32>,

    #[argh(option)]
    /// only videos at most this many seconds long.
    pub max_duration: Option<u32>,

    #[argh(option)]
    /// language to fetch, repeatable, in preference order. defaults to en.
    pub lang: Vec<String>,

    #[argh(option, default = "String::from(\"manual_then_auto\")")]
    /// which caption pool to prefer: manual_only, auto_only,
    /// manual_then_auto, or auto_then_manual. (default: manual_then_auto)
    pub source: String,

    #[argh(option, default = "String::from(\"regional\")")]
    /// how closely a track must match: exact or regional. (default: regional)
    pub match_mode: String,

    #[argh(switch)]
    /// skip videos that already have a transcript. use this to resume an
    /// interrupted run; omit it to refresh.
    pub skip_existing: bool,

    #[argh(switch)]
    /// report what would be fetched, using stored availability only. contacts
    /// neither YouTube nor the database for writes.
    pub dry_run: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "chapters")]
/// Fetch chapter lists for a channel's harvested videos, via yt-dlp.
pub struct ChaptersCommand {
    #[argh(positional)]
    /// channel handle, UC... id, or channel URL. optional, so --id and
    /// --from-file can be used on their own.
    pub channel: Option<String>,

    #[argh(option, default = "5")]
    /// how many videos to check. (default: 5)
    pub limit: u64,

    #[argh(option)]
    /// only these videos, by id or watch/youtu.be URL. repeatable. bypasses
    /// the channel, so `--id` alone is valid.
    pub id: Vec<String>,

    #[argh(option)]
    /// read more videos from a file: a JSON array, a
    /// {"video_ids": [...]} object, or a plain newline-delimited list.
    pub from_file: Option<String>,

    #[argh(option)]
    /// only videos from these channel tabs: videos, shorts, live, playlists.
    /// repeatable. NOTE: only the yt-dlp backend records a tab, so this
    /// matches nothing on a v3-harvested channel.
    pub tab: Vec<String>,

    #[argh(option)]
    /// keep only videos whose title contains this, case-insensitive. same
    /// phrases as the transcript command's --include.
    pub include: Vec<String>,

    #[argh(option)]
    /// drop videos whose title contains this. applied after --include.
    pub exclude: Vec<String>,

    #[argh(option)]
    /// only videos at least this many seconds long.
    pub min_duration: Option<u32>,

    #[argh(option)]
    /// only videos at most this many seconds long.
    pub max_duration: Option<u32>,

    #[argh(switch)]
    /// skip videos already checked (chapter list fetched, or confirmed to
    /// have none). use this to resume an interrupted run.
    pub skip_existing: bool,

    #[argh(switch)]
    /// report what would be checked. contacts neither YouTube nor the
    /// database for writes.
    pub dry_run: bool,

    #[argh(switch)]
    /// print the fetched chapter lists as json instead of progress lines.
    pub json: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "status")]
/// What is in the database, and what is still missing.
pub struct StatusCommand {
    #[argh(positional)]
    /// channel handle, UC... id, or channel URL. omit for every channel.
    pub channel: Option<String>,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "doctor")]
/// Check that this install works, layer by layer.
pub struct DoctorCommand {}

// Braces, not `;`: argh's derive rejects `syn::Fields::Unit` outright, so a
// unit struct never gains the `FromArgs`/`SubCommand` impls the enum needs. An
// empty named-field struct is the same thing arities-wise and is accepted.
// Deliberately a plain comment rather than a doc comment, because argh renders
// the doc comment as the command's help text.

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "search")]
/// Search harvested videos and playlists.
pub struct SearchCommand {
    #[argh(positional)]
    /// words to search for. supports "quoted phrases", OR, and -negation.
    pub query: String,

    #[argh(option, default = "20")]
    /// how many results to return (default: 20).
    pub limit: u32,

    #[argh(option, default = "1")]
    /// one-based result page (default: 1).
    pub page: u32,

    #[argh(option, long = "in")]
    /// which text to match, comma separated: title, description, tags,
    /// transcript. omitted, all four are searched. dropping transcript from
    /// the list is how transcripts are excluded, since transcript hits are
    /// real full-text and precise enough to survive --no-fuzzy.
    pub search_in: Option<String>,

    #[argh(switch)]
    /// match the text literally instead of through the full-text index.
    /// applies to whichever fields --in names, and returns nothing from the
    /// fuzzy or transcript tiers. was --exact, which could only ever mean
    /// "the title, literally" - one boolean cannot select both a field and a
    /// way of matching.
    pub substring: bool,

    #[argh(option)]
    /// restrict to one channel, by UC... id.
    pub channel: Option<String>,

    #[argh(switch)]
    /// drop the fuzzy tier and return only full-text matches. the fuzzy tier
    /// matches whole words, so it is typo-tolerant; this asks for the exact
    /// answer instead.
    pub no_fuzzy: bool,

    #[argh(option)]
    /// what to order results by: relevance, published_at, title. default
    /// relevance, which is the tier ordering - a title match above a
    /// description one, a fuzzy title above a transcript hit.
    ///
    /// sorting by anything else discards that, which is what the request means:
    /// the newest of whatever matched, rather than the best match.
    pub sort_by: Option<String>,

    #[argh(switch)]
    /// oldest first, rather than newest. only means anything with --sort-by
    /// published_at; relevance is always best-first.
    pub asc: bool,

    #[argh(option)]
    /// postgres text search configuration (default: english).
    pub lang: Option<String>,

    #[argh(switch)]
    /// print raw json instead of a readable summary.
    pub json: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "search-transcripts")]
/// Search what was said, and where: one hit per utterance, with a position.
pub struct SearchTranscriptsCommand {
    #[argh(positional)]
    /// words to search for. supports "quoted phrases", OR, and -negation.
    pub query: String,

    #[argh(option, default = "24")]
    /// how many results to return (default: 24).
    pub limit: u32,

    #[argh(option, default = "1")]
    /// one-based result page (default: 1).
    pub page: u32,

    #[argh(option)]
    /// restrict to one video, by id.
    pub video: Option<String>,

    #[argh(option)]
    /// only transcripts in this language, e.g. en. omitted, every language is
    /// searched. unlike `search`, honouring it is possible here: the
    /// transcript is the subject rather than one of several fields.
    pub lang: Option<String>,

    #[argh(option)]
    /// which caption pool: manual or auto. omitted, both.
    pub source: Option<String>,

    #[argh(option)]
    /// what to order by: rank, published_at, view_count, start_ms. default
    /// rank, the relevance order - matched terms first, then how densely the
    /// passage is discussed, then full-text rank, then playback order.
    pub sort_by: Option<String>,

    #[argh(switch)]
    /// ascending, rather than the default descending: oldest rather than
    /// newest with published_at, first mention rather than densest with
    /// start_ms.
    pub asc: bool,

    #[argh(switch)]
    /// require every term to appear in the video's transcript - the whole
    /// body, not the one utterance. off by default: a cue containing any term
    /// is a hit, ranked by how many it carries.
    pub require_all: bool,

    #[argh(switch)]
    /// match literally and adjacently: "dark root basin" as that phrase, not
    /// as any of its words.
    pub exact: bool,

    #[argh(switch)]
    /// print raw json instead of a readable summary.
    pub json: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "categorize")]
/// Mark a channel's Shorts, which only yt-dlp can identify.
pub struct CategorizeCommand {
    #[argh(positional)]
    /// channel handle, UC... id, or channel URL.
    pub channel: String,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "bootstrap")]
/// Get from nothing to a working database.
pub struct BootstrapCommand {}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "migrate")]
/// Apply, inspect, or revert database schema migrations.
pub struct MigrateCommand {
    #[argh(switch)]
    /// list every migration this build knows about, and which are applied.
    /// touches the database read-only, so it is safe to run first.
    pub status: bool,

    #[argh(option, default = "0")]
    /// revert this many of the most recent migrations, in reverse order.
    /// only meaningful on a database you are willing to change.
    pub down: u32,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "video")]
/// Extract metadata for a single video.
pub struct VideoCommand {
    #[argh(positional)]
    pub url: String,

    #[argh(option)]
    /// write a JSON snapshot of the harvested records to this path. a bare
    /// filename is placed in ./out. omitted by default - the database is the
    /// store and a per-run snapshot is not needed for it to be useful.
    pub output: Option<String>,

    #[argh(switch)]
    /// also store the video's chapters. the yt-dlp payload already carries
    /// them, so this costs no extra request, only the writes. off by default;
    /// `tango-rs chapters` can backfill later.
    pub with_chapters: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "playlist")]
/// Extract metadata for a specific playlist.
pub struct PlaylistCommand {
    #[argh(positional)]
    pub url: String,

    #[argh(switch)]
    /// whether to also extract the videos associated with this playlist.
    pub collect_videos: bool,

    #[argh(option)]
    /// limit on how many videos to collect inside this playlist. omitted by
    /// default, which collects every member.
    pub video_limit: Option<u64>,

    #[argh(option)]
    /// write a JSON snapshot of the harvested video records to this path. a
    /// bare filename is placed in ./out. omitted by default.
    pub output: Option<String>,

    #[argh(switch)]
    /// also store chapters for the videos this run collects. the yt-dlp
    /// payload already carries them, so this costs no extra request. off by
    /// default.
    pub with_chapters: bool,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "channel")]
/// Extract metadata for a channel.
pub struct ChannelCommand {
    #[argh(positional)]
    pub url: String,

    #[argh(option)]
    /// limit the number of channel entries (standard videos) to harvest.
    /// omitted by default, which harvests the tab to the end. pass a number
    /// for a cheap trial run or a partial refresh.
    pub limit: Option<u64>,

    #[argh(option)]
    /// channel tab to collect: 'videos', 'shorts', 'live', or 'playlists'.
    /// repeat the flag to harvest several tabs; --limit applies per tab.
    /// ignored when --all-tabs is given. (default: videos)
    pub tab: Vec<String>,

    #[argh(switch)]
    /// harvest every supported tab: videos, shorts, live, and playlists.
    /// --limit applies per tab, so '--all-tabs --limit 10' collects 10 from
    /// each. member videos of discovered playlists still require
    /// --collect-videos.
    pub all_tabs: bool,

    #[argh(switch)]
    /// whether to also discover and collect playlists owned by this channel.
    pub collect_playlists: bool,

    #[argh(option)]
    /// limit on how many playlists to collect. omitted by default, which
    /// collects them all.
    pub playlist_limit: Option<u64>,

    #[argh(switch)]
    /// whether to also extract the videos belonging to discovered playlists (requires --collect-playlists).
    pub collect_videos: bool,

    #[argh(option)]
    /// limit on how many videos to collect per playlist. omitted by default,
    /// which collects every member.
    pub video_limit: Option<u64>,

    #[argh(option)]
    /// keep only videos whose title contains this phrase, case-insensitive.
    /// repeatable, and matched as "any of these". combined with --exclude.
    pub include: Vec<String>,

    #[argh(option)]
    /// drop videos whose title contains this phrase, case-insensitive.
    /// repeatable. applies after --include, so --include "game of thrones"
    /// --exclude "trailer" keeps the episodes and drops the trailers.
    pub exclude: Vec<String>,

    #[argh(switch)]
    /// skip videos already present in the database. use this to resume an
    /// interrupted harvest; omit it for incremental refreshes, which need to
    /// re-fetch to pick up changed view counts.
    pub skip_existing: bool,

    #[argh(switch)]
    /// walk the whole channel instead of stopping at the incremental
    /// boundary. harvests are incremental by default: the uploads playlist is
    /// ordered newest first, so a run stops once a page is entirely older than
    /// what is already stored. a yt-dlp run likewise skips videos it has, so
    /// a refresh is cheap by default. use this to re-fetch everything, which is
    /// what you want after a long gap or when suspecting drift.
    pub full: bool,

    #[argh(switch)]
    /// skip the channel metadata fetch. it costs one extra request but is what
    /// fills in the handle, subscriber count, and thumbnails.
    pub skip_channel_refresh: bool,

    #[argh(option)]
    /// write a JSON snapshot of the channel-tab video records to this path. a
    /// bare filename is placed in ./out. videos harvested from discovered
    /// playlists are not included. omitted by default.
    pub output: Option<String>,

    #[argh(switch)]
    /// also store chapters for the videos this run harvests. the yt-dlp
    /// payload already carries them, so this costs no extra request, only the
    /// writes. off by default; `tango-rs chapters` can backfill later.
    pub with_chapters: bool,
}

impl From<Subcommand> for Event {
    fn from(sub: Subcommand) -> Self {
        match sub {
            // Migration, bootstrap and categorize are not harvest events; all
            // are dispatched directly.
            Subcommand::Bootstrap(_)
            | Subcommand::Migrate(_)
            | Subcommand::Categorize(_)
            | Subcommand::Search(_)
            | Subcommand::SearchTranscripts(_)
            | Subcommand::Doctor(_)
            | Subcommand::Transcript(_)
            | Subcommand::Chapters(_)
            | Subcommand::Status(_) => unreachable!("handled before dispatch"),
            Subcommand::Video(cmd) => Event::HarvestVideo {
                url: cmd.url,
                output: cmd.output,
                with_chapters: cmd.with_chapters,
            },
            Subcommand::Playlist(cmd) => Event::HarvestPlaylist {
                url: cmd.url,
                collect_videos: cmd.collect_videos,
                video_limit: cmd.video_limit,
                output: cmd.output,
                with_chapters: cmd.with_chapters,
            },
            Subcommand::Channel(cmd) => Event::HarvestChannel {
                url: cmd.url,
                limit: cmd.limit,
                tab: cmd.tab,
                all_tabs: cmd.all_tabs,
                include: cmd.include,
                exclude: cmd.exclude,
                skip_existing: cmd.skip_existing,
                skip_channel_refresh: cmd.skip_channel_refresh,
                full: cmd.full,
                collect_playlists: cmd.collect_playlists,
                playlist_limit: cmd.playlist_limit,
                collect_videos: cmd.collect_videos,
                video_limit: cmd.video_limit,
                with_chapters: cmd.with_chapters,
                output: cmd.output,
            },
        }
    }
}
