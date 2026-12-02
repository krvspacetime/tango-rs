//! Harvest pipeline for the YouTube Data API v3 backend.
//!
//! Kept separate from [`crate::app`] rather than folded into it. The two
//! backends agree on the database layer and on what an `Event` means, but
//! disagree about everything above it: the API resolves channels by id rather
//! than URL, pages instead of truncating, and has no notion of a tab. Sharing
//! the orchestrator would mean one of them fitting a shape it does not have.

use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc::{Sender, channel};
use tokio::task::JoinHandle;

use crate::filter::VideoFilter;
use crate::models::events::Event;
use crate::models::youtube_v3::{
    ChannelDetails, PlaylistMemberRow, PlaylistResource, PlaylistRow, VideoResource, VideoRow,
    parse_count, parse_timestamp,
};
use crate::services::db::DbService;
use crate::services::youtube::v3::YoutubeV3;
use crate::services::youtube::v3::error::V3Error;
use crate::services::youtube::v3::selector::parse_channel_selector;
use crate::services::youtube::v3::thumbnails::select_thumbnail_url;

/// Actions the v3 pipeline emits. Separate from the yt-dlp `DbAction` because
/// the row shapes differ, but they share the same queue and writer task, so
/// both backends persist through one path.
pub enum V3DbAction {
    SaveChannel(Box<ChannelDetails>),
    SaveVideos(Vec<VideoRow>),
    SavePlaylist(Box<PlaylistRow>),
    SaveMembers(Vec<PlaylistMemberRow>),
    /// Where an interrupted harvest should continue from.
    SetResumeToken {
        channel_id: String,
        token: Option<String>,
    },
    MarkSynced {
        channel_id: String,
        latest_published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
        complete: bool,
        filter_identity: String,
    },
}

/// What a channel run did. Returned so the caller can decide the exit code:
/// a run that stopped early must not look like one that finished.
pub struct ChannelRunReport {
    pub channel_id: String,
    pub videos: u64,
    pub pages: usize,
    pub resumed_from_page: bool,
    /// Stopped with pages left, e.g. by `--limit` or the page safety limit.
    pub truncated: bool,
    /// Stopped by Ctrl+C. The run finished cleanly - the queue is drained -
    /// but it did not finish the channel, so this must not read as success.
    pub cancelled: bool,
    /// Stopped because the API refused, e.g. exhausted quota. Non-None means
    /// the run is resumable and the error should reach the caller.
    pub stopped_by: Option<V3Error>,
}

pub struct V3App<C: YoutubeV3> {
    client: C,
    db: Arc<DbService>,
    tx: Sender<V3DbAction>,
    writer: Option<JoinHandle<()>>,
}

/// Safety valve so a misconfigured channel cannot page forever. A 200k-video
/// channel is 4000 pages, which is legitimate; this is far beyond that.
const MAX_PAGES: usize = 20_000;

impl<C: YoutubeV3> V3App<C> {
    pub fn new(db_conn: sea_orm::DatabaseConnection, client: C) -> Self {
        let db = Arc::new(DbService::new(db_conn));
        let (tx, mut rx) = channel::<V3DbAction>(200);

        let worker = Arc::clone(&db);
        let writer = tokio::spawn(async move {
            while let Some(action) = rx.recv().await {
                let result = match action {
                    V3DbAction::SaveChannel(details) => worker.save_channel_v3(&details).await,
                    V3DbAction::SaveVideos(rows) => worker.save_videos_v3(rows).await,
                    V3DbAction::SavePlaylist(row) => worker.save_playlists_v3(vec![*row]).await,
                    V3DbAction::SaveMembers(members) => {
                        worker.save_playlist_members_v3(members).await
                    }
                    V3DbAction::SetResumeToken { channel_id, token } => {
                        worker
                            .set_harvest_resume_token(&channel_id, token.as_deref())
                            .await
                    }
                    V3DbAction::MarkSynced {
                        channel_id,
                        latest_published_at,
                        complete,
                        filter_identity,
                    } => {
                        worker
                            .mark_channel_synced(
                                &channel_id,
                                latest_published_at,
                                complete,
                                &filter_identity,
                            )
                            .await
                    }
                };
                if let Err(e) = result {
                    eprintln!("[db-queue][error] v3 write failed: {e}");
                }
            }
            eprintln!("[db-queue] queue processed completely. shutting down...");
        });

        Self {
            client,
            db,
            tx,
            writer: Some(writer),
        }
    }

    /// Runs one event to completion, then decides the exit code.
    ///
    /// Takes `self` so the writer can be drained before the result is known.
    /// A run that stopped on an API error is a failure even though most of it
    /// succeeded: reporting success there is how a quota-limited harvest gets
    /// mistaken for a finished one.
    pub async fn run(mut self, event: Event) -> anyhow::Result<()> {
        let report = self.dispatch(event).await?;

        drop(self.tx);
        if let Some(handle) = self.writer.take() {
            let _ = handle.await;
        }

        if let Some(error) = report.stopped_by {
            anyhow::bail!(
                "{error}\n[summary] stopped after {} page(s), {} video(s) written to channel {}. \
                 Re-run the same command to continue from where it stopped.",
                report.pages,
                report.videos,
                report.channel_id
            );
        }

        // Reached the end. Say which kind of end, because "the command
        // finished" and "the channel is fully harvested" are different claims.
        if report.resumed_from_page {
            eprintln!("[summary] this run continued an earlier interrupted harvest");
        }
        if report.truncated {
            eprintln!(
                "[summary] stopped at the --limit with the channel still having more to give; \
                 the resume token is stored, so re-running continues where this stopped"
            );
        }
        if report.cancelled {
            // Everything the run queued is written by now - the writer is
            // drained above - so the only thing missing is the rest of the
            // channel. That is a non-zero exit, not an error message.
            eprintln!(
                "[summary] stopped by Ctrl+C after {} page(s), {} video(s). The resume token is \
                 stored, so re-running continues where this stopped.",
                report.pages, report.videos
            );
            std::process::exit(crate::cancel::EXIT_CODE_INTERRUPTED);
        }
        Ok(())
    }

    async fn dispatch(&self, event: Event) -> anyhow::Result<ChannelRunReport> {
        match event {
            Event::HarvestChannel {
                url,
                limit,
                tab,
                all_tabs,
                collect_playlists,
                playlist_limit,
                collect_videos,
                include,
                exclude,
                skip_existing,
                skip_channel_refresh,
                full,
                with_chapters,
                ..
            } => {
                // Incremental is the default for a re-harvest: the uploads
                // playlist is ordered newest first, so a page that is entirely
                // below the channel's waterline means everything after it is
                // already stored. `--full` walks the lot.
                let incremental = !full;
                let filter = VideoFilter::new(&include, &exclude);
                if !filter.is_empty() {
                    eprintln!("[filter] {filter}");
                }
                // The Data API has no notion of a channel tab, and several
                // yt-dlp flags have no v3 equivalent. Saying nothing would let
                // a run look complete while quietly doing a fraction of what
                // was asked.
                if all_tabs || !tab.is_empty() {
                    eprintln!(
                        "[v3][warn] --tab and --all-tabs are ignored: the Data API has no \
                         channel tabs. This run covers the uploads playlist only. Use \
                         --backend ytdlp to harvest shorts and live."
                    );
                }
                if collect_videos {
                    eprintln!(
                        "[v3][warn] --collect-videos is ignored: discovered playlists are saved \
                         as rows, but their member videos are not harvested yet. The uploads \
                         playlist is unaffected - its members are always linked, which is where \
                         every playlist_videos row on this path comes from."
                    );
                }
                if skip_existing {
                    eprintln!(
                        "[v3][warn] --skip-existing is ignored: this path resumes from the \
                         stored page token instead, which is exact rather than set-based."
                    );
                }
                if skip_channel_refresh {
                    eprintln!(
                        "[v3][warn] --skip-channel-refresh is ignored: the channel lookup is what \
                         supplies uploads_playlist_id, so it is not optional here."
                    );
                }
                if with_chapters {
                    eprintln!(
                        "[v3][warn] --with-chapters is ignored: the Data API has no chapters. \
                         Use --backend ytdlp, or run `tango-rs chapters` against the harvested \
                         channel afterwards."
                    );
                }

                let report = self
                    .harvest_channel(
                        &url,
                        limit,
                        collect_playlists,
                        playlist_limit,
                        incremental,
                        &filter,
                    )
                    .await?;
                Ok(report)
            }
            Event::HarvestVideo { .. } | Event::HarvestPlaylist { .. } => {
                anyhow::bail!(
                    "the v3 backend currently harvests channels only; use --backend ytdlp for \
                     a single video or playlist"
                )
            }
        }
    }

    async fn harvest_channel(
        &self,
        input: &str,
        limit: Option<u64>,
        collect_playlists: bool,
        playlist_limit: Option<u64>,
        incremental: bool,
        filter: &VideoFilter,
    ) -> anyhow::Result<ChannelRunReport> {
        let selector = parse_channel_selector(input).ok_or_else(|| {
            anyhow::anyhow!(
                "could not read a channel id or handle from {input:?}. Expected a UC... id, an \
                 @handle, or a channel URL."
            )
        })?;

        let start = Instant::now();
        // Statistics are always requested here: this is the only backend that
        // can supply them, and skipping costs a later migration to backfill.
        let channel = self.client.resolve_channel(&selector, true).await?;

        eprintln!(
            "[v3] channel {} ({}) - {} videos, {} subscribers",
            channel.id,
            channel.handle.as_deref().unwrap_or("no handle"),
            channel
                .video_count
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into()),
            channel
                .subscriber_count
                .map(|c| c.to_string())
                .unwrap_or_else(|| "?".into()),
        );
        eprintln!(
            "[v3] uploads playlist {} resolved in {:.1?}",
            channel.uploads_playlist_id,
            start.elapsed()
        );

        let _ = self
            .tx
            .send(V3DbAction::SaveChannel(Box::new(channel.clone())))
            .await;

        // The uploads playlist row does not exist yet; playlist_videos has a
        // foreign key onto it, so register it before linking anything.
        let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
        let uploads = PlaylistRow {
            id: channel.uploads_playlist_id.clone(),
            channel_id: channel.id.clone(),
            title: format!("{} - Uploads", channel.title),
            description: String::new(),
            published_at: now,
            thumbnail_url: channel.thumbnail_url.clone(),
            thumbnails: serde_json::to_value(&channel.thumbnails).ok(),
            item_count: channel.video_count,
            privacy_status: Some("public".to_string()),
        };
        let _ = self
            .tx
            .send(V3DbAction::SavePlaylist(Box::new(uploads)))
            .await;

        // --- resume ---
        // A page token left by an interrupted run is exact: it continues from
        // the first page that was never written, rather than re-fetching
        // everything. This is what makes a quota-limited full harvest
        // finishable, which a watermark could not.
        let resume = self.resume_token(&channel.id).await?;
        let mut page_token = resume.clone();
        let resumed_from_page = resume.is_some();
        if let Some(token) = &resume {
            eprintln!("[v3] resuming an interrupted harvest from a stored page token");
            eprintln!("[v3]   token: {}...", &token[..token.len().min(24)]);
        }

        // --- incremental boundary ---
        //
        // The uploads playlist is ordered newest first, so once a page is
        // entirely at or below the waterline, everything after it is already
        // stored. Stopping there is what makes a re-harvest cost O(new videos)
        // rather than O(channel size) - and it is placed *before* the
        // enrichment call, which is the part that costs quota.
        //
        // Armed only when the previous run reached the end of the channel. A
        // truncated run records a watermark at the top of the gap it left, and
        // trusting that would walk straight over the missing videos.
        let (watermark, boundary_armed) = if incremental {
            self.db
                .channel_harvest_watermark(&channel.id, &filter.identity())
                .await?
        } else {
            (None, false)
        };
        if !incremental {
            eprintln!("[v3] --full: walking the whole uploads playlist");
        } else if !filter.is_empty() {
            // Said plainly, because the two guards are not the same and
            // confusing them is how a filtered run skips a gap.
            if boundary_armed {
                eprintln!(
                    "[v3] incremental: the stored waterline was written by a run with this same \
                     filter, so it applies"
                );
            } else {
                eprintln!(
                    "[v3] no waterline for this filter; walking the whole playlist. A previous \
                     run used a different filter or stopped early, so its boundary does not apply \
                     here."
                );
            }
        } else if let Some(mark) = watermark {
            eprintln!(
                "[v3] incremental: will stop at a page published on or before {}",
                mark.date_naive()
            );
        } else {
            eprintln!("[v3] no usable waterline yet; walking the whole playlist this once");
        }
        let mut stopped_at_boundary = false;

        // --- page the uploads playlist, committing each page ---
        let mut pages = 0usize;
        let mut videos_written = 0u64;
        let mut filtered_out = 0u64;
        let mut latest_published: Option<chrono::DateTime<chrono::FixedOffset>> = None;
        let mut complete = false;
        let mut truncated = false;
        let mut cancelled = false;
        let mut stopped_by: Option<V3Error> = None;

        loop {
            // Between pages, which is the only point that costs nothing: a page
            // is written as a unit, so stopping here cannot lose half of one.
            if crate::cancel::is_cancelled() {
                cancelled = true;
                eprintln!("[cancel] stopping before page {} of the harvest", pages + 1);
                break;
            }

            let page = match self
                .client
                .list_playlist_items(&channel.uploads_playlist_id, page_token.as_deref())
                .await
            {
                Ok(page) => page,
                Err(e) => {
                    stopped_by = Some(to_v3_error(&e));
                    break;
                }
            };

            pages += 1;
            if page.items.is_empty() {
                complete = true;
                break;
            }

            // The boundary test, before anything is written or enriched.
            //
            // Every item must be at or below the waterline. An item with no
            // publish date cannot be shown to be old, and is treated as new:
            // a false stop is unrecoverable, a missed stop costs one page.
            if let Some(mark) = watermark {
                if boundary_armed
                    && page.items.iter().all(|item| {
                        item.snippet
                            .published_at
                            .as_deref()
                            .and_then(parse_timestamp)
                            .is_some_and(|published| published <= mark)
                    })
                {
                    eprintln!(
                        "[v3] page {pages}: entirely at or before the waterline, stopping ({})",
                        page.items.len()
                    );
                    stopped_at_boundary = true;
                    // The channel *is* up to date; nothing above the waterline
                    // was missed. Recorded as a complete run, because from here
                    // on the next incremental harvest has the same waterline to
                    // stop at.
                    complete = true;
                    break;
                }
            }

            let mut rows: Vec<VideoRow> = Vec::new();
            let mut members: Vec<PlaylistMemberRow> = Vec::new();

            for item in &page.items {
                // Deleted or private entries have no video id. They are common
                // in old channels and must not abort the page.
                let Some(video_id) = item.video_id() else {
                    continue;
                };

                // Filtered before anything is written or enriched, which is
                // where the saving is: an excluded video otherwise costs an
                // enrichment call and a queue round trip, for nothing.
                if !filter.is_empty() {
                    let title = item.snippet.title.as_deref().unwrap_or("");
                    if !filter.matches(title) {
                        filtered_out += 1;
                        continue;
                    }
                }

                // A run without `--limit` keeps every match, so the test is
                // skipped rather than compared against a stand-in ceiling.
                if let Some(limit) = limit
                    && videos_written + rows.len() as u64 >= limit
                {
                    truncated = true;
                    break;
                }

                let published = item
                    .snippet
                    .published_at
                    .as_deref()
                    .and_then(parse_timestamp)
                    .unwrap_or(now);
                if latest_published
                    .map(|current| published > current)
                    .unwrap_or(true)
                {
                    latest_published = Some(published);
                }

                let thumbnail_url = select_thumbnail_url(&item.snippet.thumbnails);
                rows.push(VideoRow {
                    id: video_id.to_string(),
                    channel_id: item
                        .snippet
                        .channel_id
                        .clone()
                        .unwrap_or_else(|| channel.id.clone()),
                    title: item.snippet.title.clone().unwrap_or_default(),
                    description: item.snippet.description.clone().unwrap_or_default(),
                    published_at: published,
                    thumbnail_url,
                    thumbnails: serde_json::to_value(&item.snippet.thumbnails).ok(),
                    // Filled in by the enrichment pass below.
                    duration_seconds: None,
                    tags: None,
                    category_id: None,
                    view_count: None,
                    like_count: None,
                    comment_count: None,
                    default_language: None,
                    live_broadcast_content: None,
                    // Filled in by the enrichment pass, which is where
                    // contentDetails arrives.
                    captions_available: None,
                });

                if let Some(position) = item.snippet.position {
                    members.push(PlaylistMemberRow {
                        playlist_id: channel.uploads_playlist_id.clone(),
                        video_id: video_id.to_string(),
                        position: position as i32,
                        // The API's own item id, which the yt-dlp path cannot
                        // supply.
                        playlist_item_id: Some(item.id.clone()),
                        added_at: item
                            .snippet
                            .published_at
                            .as_deref()
                            .and_then(parse_timestamp),
                    });
                }
            }

            // Enrich this page only. One call covers it, because a page is at
            // most 50 videos - which is the entire reason batching matters.
            let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
            let mut enriched: std::collections::HashMap<String, VideoResource> =
                std::collections::HashMap::new();
            if !ids.is_empty() {
                match self.client.enrich_videos(&ids).await {
                    Ok(list) => {
                        for video in list {
                            enriched.insert(video.id.clone(), video);
                        }
                    }
                    Err(e) => {
                        // Nothing from this page has been written yet, so
                        // stopping here loses nothing.
                        stopped_by = Some(to_v3_error(&e));
                        break;
                    }
                }
            }
            for row in &mut rows {
                if let Some(video) = enriched.get(&row.id) {
                    apply_enrichment(row, video);
                }
            }

            eprintln!(
                "[v3] page {pages}: {} items, {} enriched, {filtered_out} filtered{}",
                page.items.len(),
                rows.len(),
                if truncated { " (limit reached)" } else { "" }
            );

            // Commit the page before moving on. Ordering matters: the
            // membership rows reference videos, and the queue is consumed in
            // order, so videos go first.
            if !rows.is_empty() {
                videos_written += rows.len() as u64;
                let _ = self.tx.send(V3DbAction::SaveVideos(rows)).await;
            }
            if !members.is_empty() {
                let _ = self.tx.send(V3DbAction::SaveMembers(members)).await;
            }

            if truncated {
                break;
            }

            match page.next_page_token {
                Some(next) if pages < MAX_PAGES => {
                    // Recorded only after the page is written, so the token
                    // never points past data that was not committed.
                    let _ = self
                        .tx
                        .send(V3DbAction::SetResumeToken {
                            channel_id: channel.id.clone(),
                            token: Some(next.clone()),
                        })
                        .await;
                    page_token = Some(next);
                }
                Some(_) => {
                    eprintln!("[v3] stopped at the {MAX_PAGES}-page safety limit");
                    truncated = true;
                    break;
                }
                None => {
                    complete = true;
                    break;
                }
            }
        }

        // A finished harvest has nothing to resume. Anything else keeps the
        // token so the next run continues from it.
        if complete {
            let _ = self
                .tx
                .send(V3DbAction::SetResumeToken {
                    channel_id: channel.id.clone(),
                    token: None,
                })
                .await;
        }

        // The resume token and the waterline are different things, and this is
        // where they meet. A boundary stop leaves no token because there is
        // nothing to resume - the run reached the edge of what is missing. The
        // waterline is left where it is, so the next run stops at the same
        // place unless something newer has appeared above it.
        if stopped_at_boundary {
            eprintln!(
                "[v3] caught up: stopped at the incremental boundary after {pages} page(s), \
                 {videos_written} video(s) written"
            );
        }

        if collect_playlists && complete {
            self.harvest_channel_playlists(&channel.id, playlist_limit)
                .await?;
        }

        // Paging is exhaustive by construction, so completeness is known
        // rather than inferred from a count, as it is for yt-dlp.
        let _ = self
            .tx
            .send(V3DbAction::MarkSynced {
                channel_id: channel.id.clone(),
                latest_published_at: latest_published,
                // A cancelled run never marks a channel complete, however far
                // along the playlist it got.
                complete: complete && !cancelled,
                filter_identity: filter.identity(),
            })
            .await;

        eprintln!(
            "[summary] v3 channel {}: {videos_written} videos, {pages} pages{}",
            channel.id,
            if complete && !cancelled {
                " - complete"
            } else if cancelled {
                " - stopped by Ctrl+C, last_full_sync_at not updated"
            } else {
                " - incomplete, last_full_sync_at not updated"
            }
        );

        Ok(ChannelRunReport {
            channel_id: channel.id,
            videos: videos_written,
            pages,
            resumed_from_page,
            truncated,
            cancelled,
            stopped_by,
        })
    }

    async fn resume_token(&self, channel_id: &str) -> anyhow::Result<Option<String>> {
        // Read straight from the connection rather than through the queue: this
        // token was written by a *previous* run, so it is already committed,
        // and waiting on our own queue here would be circular.
        self.db.harvest_resume_token(channel_id).await
    }

    async fn harvest_channel_playlists(
        &self,
        channel_id: &str,
        limit: Option<u64>,
    ) -> anyhow::Result<()> {
        let mut page_token: Option<String> = None;
        let mut pages = 0usize;
        let mut count = 0u64;

        loop {
            if crate::cancel::is_cancelled() {
                eprintln!("[cancel] stopped playlist discovery after {count} playlist(s)");
                return Ok(());
            }

            let page = self
                .client
                .list_channel_playlists(channel_id, page_token.as_deref())
                .await?;
            pages += 1;

            for resource in &page.items {
                if let Some(limit) = limit
                    && count >= limit
                {
                    eprintln!("[v3] playlist limit of {limit} reached");
                    return Ok(());
                }
                if let Some(row) = playlist_row(resource, channel_id) {
                    let _ = self.tx.send(V3DbAction::SavePlaylist(Box::new(row))).await;
                    count += 1;
                }
            }

            match page.next_page_token {
                Some(next) if pages < MAX_PAGES => page_token = Some(next),
                _ => break,
            }
        }

        eprintln!("[summary] v3 playlists: {count} saved");
        Ok(())
    }
}

/// Recovers the typed API error from an anyhow-wrapped one.
///
/// The client is generic over `YoutubeV3`, so its errors arrive as anyhow and
/// the quota signal has to be dug back out to decide the exit code.
fn to_v3_error(error: &anyhow::Error) -> V3Error {
    error
        .downcast_ref::<V3Error>()
        .cloned()
        .unwrap_or_else(|| V3Error::Transport {
            message: format!("{error:#}"),
        })
}

fn apply_enrichment(row: &mut VideoRow, video: &VideoResource) {
    let stats = video.statistics.clone().unwrap_or_default();
    row.duration_seconds = video
        .content_details
        .as_ref()
        .and_then(|c| c.duration.as_deref())
        .and_then(crate::duration::parse_iso8601_duration)
        .map(|s| s as i32);
    row.tags = serde_json::to_value(video.snippet.tags.clone()).ok();
    row.category_id = video.snippet.category_id.clone();
    row.view_count = parse_count(stats.view_count.as_deref());
    row.like_count = parse_count(stats.like_count.as_deref());
    row.comment_count = parse_count(stats.comment_count.as_deref());
    row.default_language = video
        .snippet
        .default_audio_language
        .clone()
        .or_else(|| video.snippet.default_language.clone());
    row.live_broadcast_content = video
        .snippet
        .live_broadcast_content
        .clone()
        .or(Some("none".to_string()));
    // Already in this response, so it costs no extra quota. Distinct from
    // subtitle_availability, which the API cannot fill: this is the yes/no,
    // not the track list.
    row.captions_available = video.content_details.as_ref().and_then(|c| c.caption);
}

fn playlist_row(resource: &PlaylistResource, fallback_channel_id: &str) -> Option<PlaylistRow> {
    // The project stores public data only.
    match resource
        .status
        .as_ref()
        .and_then(|s| s.privacy_status.as_deref())
    {
        Some("public") | None => {}
        Some(_) => return None,
    }

    let now = chrono::Utc::now().with_timezone(&chrono::FixedOffset::east_opt(0).unwrap());
    Some(PlaylistRow {
        id: resource.id.clone(),
        channel_id: resource
            .snippet
            .channel_id
            .clone()
            .unwrap_or_else(|| fallback_channel_id.to_string()),
        title: resource.snippet.title.clone().unwrap_or_default(),
        description: resource.snippet.description.clone().unwrap_or_default(),
        published_at: resource
            .snippet
            .published_at
            .as_deref()
            .and_then(parse_timestamp)
            .unwrap_or(now),
        thumbnail_url: select_thumbnail_url(&resource.snippet.thumbnails),
        thumbnails: serde_json::to_value(&resource.snippet.thumbnails).ok(),
        item_count: resource
            .content_details
            .as_ref()
            .and_then(|c| c.item_count)
            .map(|c| c as i64),
        privacy_status: resource
            .status
            .as_ref()
            .and_then(|s| s.privacy_status.clone()),
    })
}
