//! What is actually in the database, and what is missing.
//!
//! Every other command reports on the run in front of it. This one reports on
//! the *state*, which is the question a backfill, a refresh or an interrupted
//! harvest leaves behind: which channels are fully harvested, which stopped
//! early, and how many transcripts are outstanding.
//!
//! Read-only, and cheap: two aggregate queries, no per-row work.

use std::sync::Arc;
use std::time::Instant;

use crate::services::db::DbService;
use crate::services::youtube::v3::selector::{ChannelSelector, parse_channel_selector};

/// Totals for the whole database, or one channel.
#[derive(Debug, Default)]
pub struct StatusReport {
    pub channels: u64,
    pub channels_fully_synced: u64,
    pub videos: u64,
    pub playlists: u64,
    pub videos_with_transcripts: u64,
    /// Harvested videos with no stored transcript that a transcript run would
    /// pick up. What is left to do.
    pub transcripts_pending: u64,
    /// Videos we have looked at and found no captions for. Zero is normal:
    /// few public videos have neither creator captions nor auto-captions.
    pub videos_no_captions: u64,
    /// Videos where the Data API says the creator published nothing, but we
    /// have not looked. **Not** videos without captions - most have
    /// auto-generated ones. See migration 0015.
    pub videos_unchecked_creator_captions: u64,
}

pub struct StatusReader {
    db: Arc<DbService>,
}

impl StatusReader {
    pub fn new(db: Arc<DbService>) -> Self {
        Self { db }
    }

    /// The whole database, or one channel.
    pub async fn read(&self, channel: Option<&str>) -> anyhow::Result<StatusReport> {
        let start = Instant::now();

        // A `UC...` id or an `@handle`; a URL is reduced by the caller first,
        // as `categorize` does.
        let channel_id = match channel {
            None => None,
            Some(input) => {
                let selector = parse_channel_selector(input).ok_or_else(|| {
                    anyhow::anyhow!(
                        "could not read a channel id or handle from {input:?}. Expected a UC... \
                         id, an @handle, or a channel URL."
                    )
                })?;
                Some(match selector {
                    ChannelSelector::Handle(handle) => self
                        .db
                        .channel_id_for_handle(&handle)
                        .await?
                        .ok_or_else(|| {
                            anyhow::anyhow!("no channel stored for {handle:?}. Harvest it first.")
                        })?,
                    ChannelSelector::Id(id) => id,
                })
            }
        };

        let report = self.db.channel_status(channel_id.as_deref()).await?;
        self.print(&report, channel_id.as_deref(), start.elapsed());
        Ok(report)
    }

    fn print(&self, r: &StatusReport, channel_id: Option<&str>, elapsed: std::time::Duration) {
        let scope = channel_id.unwrap_or("all channels");
        println!("status: {scope} ({elapsed:.1?})");
        println!("  channels                   {}", r.channels);
        println!("    fully harvested           {}", r.channels_fully_synced);
        if channel_id.is_none() {
            println!("  videos                     {}", r.videos);
            println!("  playlists                  {}", r.playlists);
        }
        println!(
            "  transcripts stored          {}",
            r.videos_with_transcripts
        );
        println!("  transcripts outstanding     {}", r.transcripts_pending);
        println!("  looked, no captions at all  {}", r.videos_no_captions);
        println!(
            "  creator captions unchecked  {}",
            r.videos_unchecked_creator_captions
        );

        if r.transcripts_pending > 0 {
            println!();
            println!(
                "  next: tango-rs transcript {}",
                channel_id.unwrap_or("@channel")
            );
        }
        if r.channels_fully_synced < r.channels {
            println!();
            println!(
                "  {} channel(s) stopped before the end; `tango-rs migrate` is not the \
                 problem, but their video list may be partial",
                r.channels - r.channels_fully_synced
            );
        }
    }
}
