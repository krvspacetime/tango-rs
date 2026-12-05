//! Marks videos as Shorts using the one source that knows.
//!
//! The Data API has no Shorts tab: Shorts sit in the uploads playlist
//! indistinguishable from ordinary uploads. Only yt-dlp, by listing the
//! `/shorts` tab, can say which is which.
//!
//! This is a separate command rather than something a harvest triggers. A
//! `--backend v3` run that silently shelled out to yt-dlp would make the
//! backend choice a lie, hide a network cost, and be surprising to anyone
//! running v3 precisely to avoid yt-dlp.
//!
//! The cost is one flat listing - not one call per video - so the whole
//! categorisation pass for a channel is a single subprocess.

use std::sync::Arc;
use std::time::Instant;

use crate::services::db::DbService;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::v3::selector::{ChannelSelector, parse_channel_selector};
use crate::services::youtube::ytdlp::YtdlpBackend;

/// Turns whatever the user typed into a channel URL.
///
/// The tab is appended by `normalize_channel_url`, which only does so for
/// URL-shaped input. A bare `@handle` would otherwise be passed straight
/// through, and yt-dlp would list the *uploads* tab with an unbounded limit
/// instead of the Shorts tab - which is both wrong and very slow.
fn channel_url(input: &str) -> anyhow::Result<String> {
    let selector = parse_channel_selector(input).ok_or_else(|| {
        anyhow::anyhow!(
            "could not read a channel id or handle from {input:?}. Expected a UC... id, an \
             @handle, or a channel URL."
        )
    })?;

    Ok(match selector {
        ChannelSelector::Handle(handle) => format!("https://www.youtube.com/{handle}"),
        ChannelSelector::Id(id) => format!("https://www.youtube.com/channel/{id}"),
    })
}

pub struct Categorizer {
    backend: YtdlpBackend,
    db: Arc<DbService>,
}

#[derive(Debug, Default)]
pub struct CategorizeReport {
    /// Shorts the channel's Shorts tab listed.
    pub listed: u64,
    /// Of those, how many we have a harvested row for.
    pub matched: u64,
    /// Rows whose source_tab actually changed.
    pub marked: u64,
}

impl Categorizer {
    pub fn new(
        db: Arc<DbService>,
        ytdlp_path: std::path::PathBuf,
        timeout: Option<std::time::Duration>,
    ) -> Self {
        Self {
            backend: YtdlpBackend::with_timeout(ytdlp_path, timeout),
            db,
        }
    }

    /// Lists the channel's Shorts tab and records which of its videos are
    /// Shorts.
    ///
    /// Videos in the tab that have never been harvested are skipped: there is
    /// no row to mark, and inventing one without metadata would be worse than
    /// the gap.
    pub async fn mark_shorts(&self, channel: &str) -> anyhow::Result<CategorizeReport> {
        let start = Instant::now();
        let url = channel_url(channel)?;
        eprintln!("[categorize] listing the Shorts tab for {url}");

        let entries = match self.backend.extract_channel(&url, None, "shorts").await {
            Ok(entries) => entries,
            // yt-dlp exits non-zero for a channel that has no Shorts tab at all.
            // That is the answer, not a failure: the channel has no Shorts to
            // mark, exactly like a channel whose Shorts tab is empty. Without
            // this the admin's categorize action would report a failed run for
            // every channel that has never posted a Short.
            Err(e) => {
                let message = format!("{e:#}");
                if crate::app::is_missing_tab(&message) {
                    eprintln!("[summary] {url}: no Shorts tab ({:.1?})", start.elapsed());
                    return Ok(CategorizeReport::default());
                }
                return Err(anyhow::anyhow!("could not list the Shorts tab: {message}"));
            }
        };

        let ids: Vec<String> = entries.iter().map(|entry| entry.id.clone()).collect();
        let listed = ids.len() as u64;
        if ids.is_empty() {
            eprintln!(
                "[summary] {url}: the Shorts tab listed nothing ({:.1?})",
                start.elapsed()
            );
            return Ok(CategorizeReport::default());
        }

        // Only ids we have actually harvested can be marked. Asking the
        // database avoids reporting a Short as categorised when the row does
        // not exist yet.
        let known = self.db.existing_video_ids().await?;
        let candidates: Vec<String> = ids
            .iter()
            .filter(|id| known.contains(*id))
            .cloned()
            .collect();
        let matched = candidates.len() as u64;

        let marked = self.db.mark_videos_as_shorts(&candidates).await?;

        eprintln!(
            "[summary] {channel}: {listed} Shorts listed, {matched} already harvested, \
             {marked} newly marked as shorts ({:.1?})",
            start.elapsed()
        );
        if matched < listed {
            eprintln!(
                "[categorize][note] {} Short(s) are not in the database yet. Harvest the channel \
                 first, then run this again.",
                listed - matched
            );
        }

        Ok(CategorizeReport {
            listed,
            matched,
            marked,
        })
    }
}
