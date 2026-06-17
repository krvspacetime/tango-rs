use crate::models::events::Event;
use argh::FromArgs;

#[derive(FromArgs, PartialEq, Debug)]
/// Tango: A lightweight YouTube metadata harvesting tool.
pub struct Args {
    #[argh(option, default = "String::from(\"ytdlp\")")]
    /// backend engine to use: 'ytdlp' or 'v3' (default: ytdlp).
    pub backend: String,

    #[argh(subcommand)]
    pub subcommand: Subcommand,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand)]
pub enum Subcommand {
    Video(VideoCommand),
    Channel(ChannelCommand),
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "video")]
/// Extract metadata for a single video.
pub struct VideoCommand {
    #[argh(positional)]
    pub url: String,

    #[argh(option, default = "String::from(\"output.json\")")]
    /// path to save the output JSON (default: output.json).
    pub output: String,
}

#[derive(FromArgs, PartialEq, Debug)]
#[argh(subcommand, name = "channel")]
/// Extract metadata for all videos in a channel.
pub struct ChannelCommand {
    #[argh(positional)]
    pub url: String,

    #[argh(option, default = "5")]
    /// limit the number of channel entries to harvest (default: 5).
    pub limit: u64,

    #[argh(option, default = "String::from(\"videos\")")]
    /// channel tab to collect: 'videos', 'shorts', or 'live' (default: videos).
    pub tab: String,

    #[argh(option, default = "String::from(\"output.json\")")]
    /// path to save the output JSON (default: output.json).
    pub output: String,
}

// Maps command structures cleanly to core Application Events
impl From<Subcommand> for Event {
    fn from(sub: Subcommand) -> Self {
        match sub {
            Subcommand::Video(cmd) => Event::HarvestVideo {
                url: cmd.url,
                output: cmd.output,
            },
            Subcommand::Channel(cmd) => Event::HarvestChannel {
                url: cmd.url,
                limit: cmd.limit,
                tab: cmd.tab,
                output: cmd.output,
            },
        }
    }
}
