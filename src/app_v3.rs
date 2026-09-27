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

use crate::models::events::Event;
use crate::models::youtube_v3::{
    ChannelDetails, MAX_PAGE_SIZE, PlaylistMemberRow, PlaylistResource, PlaylistRow, VideoResource,
    VideoRow, parse_count, parse_timestamp,
};
use crate::services::db::DbService;
use crate::services::youtube::v3::YoutubeV3;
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
    MarkSynced {
        channel_id: String,
        latest_published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
        complete: bool,
    },
}

pub struct V3App<C: YoutubeV3> {
    client: C,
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
                    V3DbAction::MarkSynced {
                        channel_id,
                        latest_published_at,
                        complete,
                    } => {
                        worker
                            .mark_channel_synced(&channel_id, latest_published_at, complete)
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
            tx,
            writer: Some(writer),
        }
    }

    pub async fn dispatch(&self, event: Event) -> anyhow::Result<()> {
        match event {
            Event::HarvestChannel {
                url,
                limit,
                tab,
                all_tabs,
                collect_playlists,
                playlist_limit,
                collect_videos,
                skip_existing,
                skip_channel_refresh,
                ..
            } => {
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
                        "[v3][warn] --skip-existing is ignored: the v3 path always re-fetches. \
                         Re-running is cheap, so resume is not needed on this path."
                    );
                }
                if skip_channel_refresh {
                    eprintln!(
                        "[v3][warn] --skip-channel-refresh is ignored: the channel lookup is what \
                         supplies uploads_playlist_id, so it is not optional here."
                    );
                }

                self.harvest_channel(&url, limit, collect_playlists, playlist_limit)
                    .await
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
        limit: u64,
        collect_playlists: bool,
        playlist_limit: u64,
    ) -> anyhow::Result<()> {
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
        let uploads = crate::models::youtube_v3::PlaylistRow {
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

        // --- page the uploads playlist ---
        let mut page_token: Option<String> = None;
        let mut members: Vec<PlaylistMemberRow> = Vec::new();
        // Base metadata from playlistItems, keyed by video id, awaiting
        // enrichment. Kept separate because videos.list returns whatever
        // subset of the requested ids it recognises.
        let mut pending: Vec<VideoRow> = Vec::new();
        let mut latest_published: Option<chrono::DateTime<chrono::FixedOffset>> = None;
        let mut pages = 0usize;
        let mut truncated = false;

        loop {
            let page = self
                .client
                .list_playlist_items(&channel.uploads_playlist_id, page_token.as_deref())
                .await?;

            pages += 1;
            if page.items.is_empty() {
                break;
            }

            for item in &page.items {
                // Deleted or private entries have no video id. They are
                // common in old channels and must not abort the page.
                let Some(video_id) = item.video_id() else {
                    continue;
                };

                if pending.len() as u64 >= limit {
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
                pending.push(VideoRow {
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

            eprintln!(
                "[v3] page {pages}: {} items, {} collected{}",
                page.items.len(),
                pending.len(),
                if truncated { " (limit reached)" } else { "" }
            );

            if truncated {
                break;
            }
            match page.next_page_token {
                Some(next) if pages < MAX_PAGES => page_token = Some(next),
                Some(_) => {
                    eprintln!("[v3] stopped at the {MAX_PAGES}-page safety limit");
                    truncated = true;
                    break;
                }
                None => break,
            }
        }

        // --- enrich: one call per 50 videos ---
        let ids: Vec<String> = pending.iter().map(|row| row.id.clone()).collect();
        let mut enriched: std::collections::HashMap<String, VideoResource> =
            std::collections::HashMap::new();
        for chunk in ids.chunks(MAX_PAGE_SIZE as usize) {
            if chunk.is_empty() {
                continue;
            }
            for video in self.client.enrich_videos(chunk).await? {
                enriched.insert(video.id.clone(), video);
            }
        }

        let mut enriched_count = 0usize;
        for row in &mut pending {
            if let Some(video) = enriched.get(&row.id) {
                apply_enrichment(row, video);
                enriched_count += 1;
            }
        }

        // Videos before members: playlist_videos references videos, and the
        // queue is consumed in order.
        if !pending.is_empty() {
            let _ = self.tx.send(V3DbAction::SaveVideos(pending)).await;
        }
        if !members.is_empty() {
            let _ = self.tx.send(V3DbAction::SaveMembers(members)).await;
        }

        if collect_playlists {
            self.harvest_channel_playlists(&channel.id, playlist_limit)
                .await?;
        }

        // Paging is exhaustive by construction, so completeness is known
        // rather than inferred from a count, as it is for yt-dlp.
        let complete = !truncated;
        let _ = self
            .tx
            .send(V3DbAction::MarkSynced {
                channel_id: channel.id.clone(),
                latest_published_at: latest_published,
                complete,
            })
            .await;

        eprintln!(
            "[summary] v3 channel {}: {enriched_count} videos enriched, {} playlist links, \
             {} pages{}",
            channel.id,
            enriched_count,
            pages,
            if complete {
                " - complete"
            } else {
                " - truncated, last_full_sync_at not updated"
            }
        );

        Ok(())
    }

    async fn harvest_channel_playlists(&self, channel_id: &str, limit: u64) -> anyhow::Result<()> {
        let mut page_token: Option<String> = None;
        let mut pages = 0usize;
        let mut count = 0u64;

        loop {
            let page = self
                .client
                .list_channel_playlists(channel_id, page_token.as_deref())
                .await?;
            pages += 1;

            for resource in &page.items {
                if count >= limit {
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

    pub async fn shutdown(mut self) {
        drop(self.tx);
        if let Some(handle) = self.writer.take() {
            let _ = handle.await;
        }
    }
}

/// Copies enrichment fields onto a row.
///
/// The API returns `defaultLanguage` and `defaultAudioLanguage`; the schema has
/// one column. Audio is the better fit because a video with spoken content
/// and auto-captions still has no manual default language.
fn apply_enrichment(row: &mut crate::models::youtube_v3::VideoRow, video: &VideoResource) {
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
