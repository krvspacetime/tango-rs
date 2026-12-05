use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::mpsc::{Sender, channel};
use tokio::task::JoinHandle;

use crate::config::AppConfig;
use crate::constants::DEFAULT_OUTPUT_DIR;
use crate::filter::VideoFilter;
use crate::models::events::{DbAction, Event};
use crate::models::youtube::VideoRecord;
use crate::services::db::DbService;
use crate::services::youtube::backend::YoutubeBackend;
use crate::services::youtube::subtitle::inspect_subtitles;
use std::collections::HashSet;

/// Every tab a channel run can harvest. `playlists` is the odd one out: it
/// yields playlists rather than videos.
const ALL_TABS: [&str; 4] = ["videos", "shorts", "live", "playlists"];

#[derive(Clone)]
struct HarvestChannelArgs<'a> {
    url: &'a str,
    /// `None` harvests the tab to the end, which is the default now.
    limit: Option<u64>,
    tab: &'a [String],
    all_tabs: bool,
    /// Applied to the flat listing, before extraction, so an excluded video
    /// costs nothing beyond the entry that was already listed.
    filter: VideoFilter,
    skip_existing: bool,
    skip_channel_refresh: bool,
    collect_playlists: bool,
    playlist_limit: Option<u64>,
    collect_videos: bool,
    video_limit: Option<u64>,
    /// Also store chapters from the payloads this run fetches. Opt-in.
    with_chapters: bool,
    output: Option<&'a str>,
}

/// Outcome of one channel tab pass.
struct TabResult {
    /// The tab listing came back shorter than the limit, so the tab is fully
    /// harvested. False means yt-dlp stopped at the limit and more remain.
    complete: bool,
    channel_id: Option<String>,
    latest_published_at: Option<chrono::DateTime<chrono::FixedOffset>>,
    /// The pass stopped on Ctrl+C, which is not the same as running out of
    /// videos and must not be recorded as a complete sync.
    cancelled: bool,
}

/// How a limit reads in a log line. An unbounded run is the default now, so a
/// capped run and an uncapped one must not look alike in the output.
fn describe_limit(limit: Option<u64>) -> String {
    match limit {
        Some(limit) => format!("limit {limit} per tab"),
        None => "no limit - every tab to the end".to_string(),
    }
}

/// Error text from yt-dlp meaning the channel simply has no such tab.
///
/// Most channels have no Shorts tab and are not currently live, so yt-dlp
/// exits non-zero for both. Treating that as a fatal error would abandon the
/// rest of a multi-tab harvest over a tab that was never going to exist.
const MISSING_TAB_MARKERS: [&str; 3] =
    ["does not have a", "not currently live", "does not have an"];

pub(crate) fn is_missing_tab(message: &str) -> bool {
    let lowered = message.to_lowercase();
    MISSING_TAB_MARKERS.iter().any(|m| lowered.contains(m))
}

/// Extracts a video's publish time, preferring the exact timestamp over the
/// day-precision `upload_date` the extractor also reports.
fn published_at(record: &VideoRecord) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    record
        .detail
        .timestamp
        .and_then(|ts| chrono::DateTime::from_timestamp(ts, 0))
        .map(|dt| dt.with_timezone(&chrono::FixedOffset::east_opt(0).unwrap()))
}

/// Works out which tabs a channel run should cover.
///
/// An explicit `--tab` wins over `--all-tabs`, and `--collect-playlists` is the
/// legacy way of adding the playlists tab. `--limit` applies per tab, so
/// `--all-tabs --limit 10` collects ten from each rather than ten in total.
fn resolve_tabs(requested: &[String], all_tabs: bool, collect_playlists: bool) -> Vec<String> {
    let mut tabs: Vec<String> = if !requested.is_empty() {
        if all_tabs {
            eprintln!("[channel][warn] --tab given, ignoring --all-tabs");
        }
        requested.to_vec()
    } else if all_tabs {
        ALL_TABS.iter().map(|t| t.to_string()).collect()
    } else {
        vec!["videos".to_string()]
    };

    if collect_playlists && !tabs.iter().any(|t| t == "playlists") {
        tabs.push("playlists".to_string());
    }

    // Drop unrecognised tabs rather than concatenating them onto the channel
    // URL, which is how a stray comma turns into a malformed request.
    let unknown: Vec<&str> = tabs
        .iter()
        .map(String::as_str)
        .filter(|t| !ALL_TABS.contains(t))
        .collect();
    if !unknown.is_empty() {
        eprintln!(
            "[channel][warn] ignoring unrecognised tab(s): {} - expected one of {}",
            unknown.join(", "),
            ALL_TABS.join(", ")
        );
    }
    tabs.retain(|t| ALL_TABS.contains(&t.as_str()));

    tabs
}

/// Gives each tab its own snapshot file when a run covers more than one.
///
/// A single-tab run uses the path exactly as given, so existing scripts are
/// unaffected. `out/foo.json` across three tabs becomes `out/foo-videos.json`,
/// `out/foo-shorts.json`, and so on, so a tab never silently overwrites another.
fn tab_scoped_output(output: &str, tab: &str, multi: bool) -> anyhow::Result<String> {
    if !multi {
        return Ok(output.to_string());
    }

    let path = Path::new(output);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "harvest".to_string());
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();

    Ok(match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent
            .join(format!("{stem}-{tab}{ext}"))
            .to_string_lossy()
            .to_string(),
        _ => format!("{stem}-{tab}{ext}"),
    })
}

pub struct App<B: YoutubeBackend> {
    backend: B,
    tx: Sender<DbAction>,
    db: Arc<DbService>,
    db_handle: Option<JoinHandle<()>>,
}

impl<B: YoutubeBackend> App<B> {
    pub async fn new(config: &AppConfig, backend: B) -> anyhow::Result<Self> {
        let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
        let db_service = Arc::new(DbService::new(db_conn));

        // Create universal Database Action Queue
        let (tx, mut rx) = channel::<DbAction>(200);

        // Spawn a single background Database Writer Task
        let db_worker_service = Arc::clone(&db_service);
        let db_handle = tokio::spawn(async move {
            while let Some(action) = rx.recv().await {
                let res = match action {
                    DbAction::SaveVideo(record) => {
                        db_worker_service.save_records(vec![record]).await
                    }
                    DbAction::SaveChapters { video_id, chapters } => db_worker_service
                        .save_chapters(&video_id, &chapters)
                        .await
                        .map(|_| ()),
                    DbAction::SavePlaylist(playlist) => {
                        db_worker_service.save_playlist(playlist).await
                    }
                    DbAction::SavePlaylistVideoRelation {
                        playlist_id,
                        video_id,
                        position,
                    } => {
                        db_worker_service
                            .save_playlist_video_relation(playlist_id, video_id, position)
                            .await
                    }
                    DbAction::SaveChannel(about) => {
                        db_worker_service.save_channel_metadata(&about).await
                    }
                    DbAction::SaveUploadsPlaylist {
                        playlist_id,
                        playlist_title,
                        channel_id,
                    } => {
                        db_worker_service
                            .save_uploads_playlist(&playlist_id, &playlist_title, &channel_id)
                            .await
                    }
                    DbAction::MarkChannelSynced {
                        channel_id,
                        latest_published_at,
                        complete,
                    } => {
                        db_worker_service
                            .mark_channel_synced(&channel_id, latest_published_at, complete, "all")
                            .await
                    }
                };
                if let Err(e) = res {
                    eprintln!("[db-queue][error] failed to process write: {}", e);
                }
            }
            eprintln!("[db-queue] queue processed completely. shutting down...");
        });

        Ok(Self {
            backend,
            tx,
            db: db_service,
            db_handle: Some(db_handle),
        })
    }

    pub async fn dispatch(&self, event: Event) -> anyhow::Result<()> {
        match event {
            Event::HarvestVideo {
                url,
                output,
                with_chapters,
            } => {
                self.handle_harvest_video(&url, output.as_deref(), with_chapters)
                    .await?;
            }
            Event::HarvestPlaylist {
                url,
                collect_videos,
                video_limit,
                output,
                with_chapters,
            } => {
                self.handle_harvest_playlist(
                    &url,
                    collect_videos,
                    video_limit,
                    output.as_deref(),
                    with_chapters,
                )
                .await?;
            }
            Event::HarvestChannel {
                url,
                limit,
                tab,
                all_tabs,
                include,
                exclude,
                skip_existing,
                skip_channel_refresh,
                full,
                collect_playlists,
                playlist_limit,
                collect_videos,
                video_limit,
                with_chapters,
                output,
            } => {
                self.handle_harvest_channel(HarvestChannelArgs {
                    url: &url,
                    limit,
                    tab: &tab,
                    all_tabs,
                    filter: VideoFilter::new(&include, &exclude),
                    // Incremental is the default, so a refresh re-fetches only
                    // what is new. `--full` and `--skip-existing` are the two
                    // ways to change that, and the first is the newer,
                    // clearer spelling.
                    skip_existing: skip_existing || !full,
                    skip_channel_refresh,
                    collect_playlists,
                    playlist_limit,
                    collect_videos,
                    video_limit,
                    with_chapters,
                    output: output.as_deref(),
                })
                .await?;
            }
        }
        Ok(())
    }

    async fn handle_harvest_video(
        &self,
        url: &str,
        output: Option<&str>,
        with_chapters: bool,
    ) -> anyhow::Result<()> {
        eprintln!("[event] handling HarvestVideo for: {}", url);
        let video_start = Instant::now();
        let mut records = Vec::new();

        match self.backend.extract_video(url).await {
            Ok(detail) => {
                let subtitle_availability = inspect_subtitles(&detail);
                // Chapters ride along in the same payload, so this is opt-in rather than
                // a second request: `--with-chapters` asks for the extra writes.
                let chapters = with_chapters.then(|| {
                    crate::chapters::normalize_chapters(
                        detail.chapters.as_deref().unwrap_or(&[]),
                        detail.duration,
                    )
                });
                let video_id = detail.id.clone();
                let record = VideoRecord {
                    playlist_id: None,
                    playlist_title: None,
                    playlist_index: None,
                    // A direct URL identifies no single tab, so this stays
                    // NULL and is not inferred from the duration.
                    source_tab: None,
                    detail,
                    subtitle_availability,
                };
                eprintln!(
                    "[1/1] {} ({:.1?})",
                    record.detail.title,
                    video_start.elapsed()
                );

                if output.is_some() {
                    records.push(record.clone());
                }
                let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                if let Some(chapters) = chapters {
                    let _ = self
                        .tx
                        .send(DbAction::SaveChapters { video_id, chapters })
                        .await;
                }
            }
            Err(e) => eprintln!("[error] failed to extract {url}: {e:#}"),
        }

        if let Some(path) = output {
            self.save_json_file(path, &records)?;
        }
        Ok(())
    }

    /// Handles single-playlist harvesting.
    async fn handle_harvest_playlist(
        &self,
        url: &str,
        collect_videos: bool,
        video_limit: Option<u64>,
        output: Option<&str>,
        with_chapters: bool,
    ) -> anyhow::Result<()> {
        eprintln!(
            "[event] handling HarvestPlaylist for: {} (collect_videos: {})",
            url, collect_videos
        );

        let playlist = self.backend.extract_playlist_metadata(url).await?;

        // 1. Dispatch parent playlist details into background DB task
        let _ = self.tx.send(DbAction::SavePlaylist(playlist.clone())).await;

        let mut records = Vec::new();
        let mut harvested = 0usize;
        let mut failed = 0usize;

        // 2. Opt-in: Fetch individual video details sequentially up to limit
        if collect_videos {
            if let Some(mut entries) = playlist.entries {
                // Only a run that asked for a cap truncates; otherwise every
                // member is harvested.
                if let Some(limit) = video_limit {
                    entries.truncate(limit as usize);
                }
                let total = entries.len();
                eprintln!("[playlist] processing {total} videos inside playlist...");

                // --flat-playlist does not emit per-entry `playlist_index`, so
                // ordering comes from the listing order itself.
                for (position, entry) in entries.into_iter().enumerate() {
                    if crate::cancel::is_cancelled() {
                        eprintln!(
                            "[cancel] playlist run stopped after {harvested} of {total} video(s)"
                        );
                        break;
                    }
                    let video_url = format!("https://www.youtube.com/watch?v={}", entry.id);
                    let video_start = Instant::now();

                    match self.backend.extract_video(&video_url).await {
                        Ok(detail) => {
                            let subtitle_availability = inspect_subtitles(&detail);
                            let chapters = with_chapters.then(|| {
                                crate::chapters::normalize_chapters(
                                    detail.chapters.as_deref().unwrap_or(&[]),
                                    detail.duration,
                                )
                            });
                            let record = VideoRecord {
                                playlist_id: Some(playlist.id.clone()),
                                playlist_title: Some(playlist.title.clone()),
                                playlist_index: Some(position as u64),
                                // Playlist membership is not a channel tab.
                                source_tab: None,
                                detail,
                                subtitle_availability,
                            };
                            eprintln!(
                                "[{}/{}] {} ({:.1?})",
                                position + 1,
                                total,
                                record.detail.title,
                                video_start.elapsed()
                            );

                            harvested += 1;
                            if output.is_some() {
                                records.push(record.clone());
                            }
                            let _ = self.tx.send(DbAction::SaveVideo(record)).await;
                            if let Some(chapters) = chapters {
                                let _ = self
                                    .tx
                                    .send(DbAction::SaveChapters {
                                        video_id: entry.id.clone(),
                                        chapters,
                                    })
                                    .await;
                            }
                            let _ = self
                                .tx
                                .send(DbAction::SavePlaylistVideoRelation {
                                    playlist_id: playlist.id.clone(),
                                    video_id: entry.id,
                                    position: position as i32,
                                })
                                .await;
                        }
                        Err(e) => {
                            failed += 1;
                            eprintln!("[playlist][warn] failed {}: {e:#}", entry.id);
                        }
                    }
                }
            }
        }

        if let Some(path) = output {
            if !records.is_empty() {
                self.save_json_file(path, &records)?;
            }
        }

        if failed > 0 || harvested > 0 {
            eprintln!("[summary] playlist: {harvested} harvested, {failed} failed");
        }
        Ok(())
    }

    async fn handle_harvest_channel(&self, args: HarvestChannelArgs<'_>) -> anyhow::Result<()> {
        let tabs = resolve_tabs(args.tab, args.all_tabs, args.collect_playlists);

        eprintln!(
            "[event] handling HarvestChannel for: {} (tabs: {}, {})",
            args.url,
            tabs.join(", "),
            describe_limit(args.limit)
        );

        // Loaded once for the whole run. A resumed or incremental harvest
        // should not re-spend 10-17s per video on rows that are already there,
        // and the check is before the extraction rather than after the write -
        // skipping the write would still cost the call that produced it.
        let skip: HashSet<String> = if args.skip_existing {
            let existing = self.db.existing_video_ids().await?;
            eprintln!(
                "[resume] {} videos already stored, will skip",
                existing.len()
            );
            existing
        } else {
            HashSet::new()
        };

        // Falls back to the about fetch when a run yields no videos at all,
        // so an empty or fully-skipped channel can still be marked complete.
        let mut channel_id: Option<String> = None;
        if !args.skip_channel_refresh {
            channel_id = self.refresh_channel_metadata(args.url).await;
        }

        let multi = tabs.len() > 1;
        // A tab is only complete if the listing came back short of the limit,
        // meaning yt-dlp ran out of entries rather than being cut off.
        let mut complete = true;
        let mut cancelled = false;
        let mut latest_published: Option<chrono::DateTime<chrono::FixedOffset>> = None;

        for tab in &tabs {
            // Checked before the tab rather than after: a cancelled run should
            // not start a listing that costs minutes.
            if crate::cancel::is_cancelled() {
                cancelled = true;
                complete = false;
                eprintln!(
                    "[cancel] skipping the remaining tab(s) after {}",
                    tabs.join(", ")
                );
                break;
            }
            if tab == "playlists" {
                self.harvest_channel_playlists(&args).await?;
            } else {
                let tab_output = args
                    .output
                    .map(|o| tab_scoped_output(o, tab, multi))
                    .transpose()?;
                let result = self
                    .harvest_channel_tab(
                        args.url,
                        args.limit,
                        tab,
                        tab_output.as_deref(),
                        &skip,
                        &args.filter,
                        args.with_chapters,
                    )
                    .await?;
                if !result.complete {
                    complete = false;
                }
                cancelled |= result.cancelled;
                if channel_id.is_none() {
                    channel_id = result.channel_id;
                }
                if let Some(latest) = result.latest_published_at {
                    latest_published = match latest_published {
                        Some(current) if current > latest => Some(current),
                        _ => Some(latest),
                    };
                }
            }
        }

        // The playlists tab bounds playlist coverage, not video coverage, so it
        // does not affect whether the channel's videos are fully harvested.
        if let Some(id) = channel_id {
            let _ = self
                .tx
                .send(DbAction::MarkChannelSynced {
                    channel_id: id,
                    latest_published_at: latest_published,
                    // A cancelled run is never a complete one, whatever the
                    // tabs it did finish reported.
                    complete: complete && !cancelled,
                })
                .await;
            eprintln!(
                "[summary] channel sync: {}",
                if complete && !cancelled {
                    "complete - last_full_sync_at updated"
                } else if cancelled {
                    "interrupted by Ctrl+C - last_full_sync_at not updated, re-run to continue"
                } else {
                    "incomplete - a tab hit the limit, last_full_sync_at not updated"
                }
            );
        }

        Ok(())
    }

    /// Fetches the channel's own metadata and queues it.
    ///
    /// Best effort by design: a channel's videos are still worth harvesting if
    /// the about tab fails, so this warns rather than aborting the run. Returns
    /// the channel id when it succeeded, so the caller can still stamp sync
    /// state on a run that harvested no videos.
    async fn refresh_channel_metadata(&self, url: &str) -> Option<String> {
        match self.backend.extract_channel_about(url).await {
            Ok(about) => {
                let handle = about.handle.clone().unwrap_or_default();
                let subscribers = about.channel_follower_count;
                eprintln!(
                    "[channel] {} ({handle}) - {} subscribers",
                    about.channel_id,
                    subscribers.unwrap_or(0)
                );
                let channel_id = about.channel_id.clone();
                let _ = self.tx.send(DbAction::SaveChannel(Box::new(about))).await;
                Some(channel_id)
            }
            Err(e) => {
                eprintln!("[channel][warn] could not fetch channel metadata: {e:#}");
                None
            }
        }
    }

    /// Harvests one video-bearing channel tab: videos, shorts, or live.
    async fn harvest_channel_tab(
        &self,
        url: &str,
        limit: Option<u64>,
        tab: &str,
        output: Option<&str>,
        skip: &HashSet<String>,
        filter: &VideoFilter,
        with_chapters: bool,
    ) -> anyhow::Result<TabResult> {
        let mut records = Vec::new();
        // Tracked separately from `records`, which only grows when a snapshot
        // was requested.
        let mut harvested = 0usize;
        let mut failed = 0usize;
        let mut skipped = 0usize;
        let mut filtered = 0usize;
        let mut channel_id: Option<String> = None;
        let mut latest_published: Option<chrono::DateTime<chrono::FixedOffset>> = None;
        let mut uploads_linked = 0usize;

        let mut entries = match self.backend.extract_channel(url, limit, tab).await {
            Ok(entries) => entries,
            Err(e) => {
                let message = format!("{e:#}");
                // A cancelled listing is not a failed channel: it is the
                // Ctrl+C path, and the run must report that rather than blame
                // the tab.
                if crate::cancel::is_cancelled() {
                    return Ok(TabResult {
                        complete: false,
                        channel_id: None,
                        latest_published_at: None,
                        cancelled: true,
                    });
                }
                if is_missing_tab(&message) {
                    // An absent tab is an empty tab, not a failure.
                    eprintln!("[channel] this channel has no {tab} tab, skipping");
                    return Ok(TabResult {
                        complete: true,
                        channel_id: None,
                        latest_published_at: None,
                        cancelled: false,
                    });
                }
                // Anything else is a real listing failure. Keep the other tabs
                // running, but do not claim the channel is fully harvested.
                eprintln!("[channel][warn] could not list the {tab} tab: {message}");
                return Ok(TabResult {
                    complete: false,
                    channel_id: None,
                    latest_published_at: None,
                    cancelled: false,
                });
            }
        };
        // Only a capped run truncates; an uncapped listing is whatever yt-dlp
        // enumerated, which is already the whole tab.
        if let Some(limit) = limit {
            entries.truncate(limit as usize);
        }
        let total = entries.len();
        // Fewer entries than the limit means the channel tab is exhausted. With
        // no limit there is nothing short of the end to come back against, so
        // an uncapped listing is complete by construction.
        let mut complete = match limit {
            Some(limit) => total < limit as usize,
            None => true,
        };
        let mut cancelled = false;

        for entry in entries.iter() {
            // Before anything else, including the cheap filter and skip tests:
            // the point is to stop, and the rest of this body is bookkeeping.
            if crate::cancel::is_cancelled() {
                cancelled = true;
                break;
            }
            // Before the extraction, which is the point: 10-17s per video.
            if !filter.is_empty() && !filter.matches(&entry.title) {
                filtered += 1;
                continue;
            }

            if skip.contains(&entry.id) {
                skipped += 1;
                continue;
            }

            let watch_url = match entry.webpage_url.as_deref().or(entry.url.as_deref()) {
                Some(u) => u.to_string(),
                None => continue,
            };

            let video_start = Instant::now();
            match self.backend.extract_video(&watch_url).await {
                Ok(detail) => {
                    let subtitle_availability = inspect_subtitles(&detail);
                    let chapters = with_chapters.then(|| {
                        crate::chapters::normalize_chapters(
                            detail.chapters.as_deref().unwrap_or(&[]),
                            detail.duration,
                        )
                    });
                    let record = VideoRecord {
                        playlist_id: entry.playlist_id.clone(),
                        playlist_title: entry.playlist_title.clone(),
                        playlist_index: entry.playlist_index,
                        source_tab: Some(tab.to_string()),
                        detail,
                        subtitle_availability,
                    };

                    if channel_id.is_none() {
                        channel_id = record.detail.channel_id.clone();
                    }
                    if let Some(published) = published_at(&record) {
                        latest_published = match latest_published {
                            Some(current) if current > published => Some(current),
                            _ => Some(published),
                        };
                    }

                    eprintln!(
                        "[{}/{}] {} ({:.1?})",
                        harvested + skipped + 1,
                        total,
                        record.detail.title,
                        video_start.elapsed()
                    );

                    harvested += 1;
                    if output.is_some() {
                        records.push(record.clone());
                    }

                    // The video row must exist before the membership row that
                    // references it, and the queue is consumed in order.
                    let _ = self.tx.send(DbAction::SaveVideo(record.clone())).await;
                    if let Some(chapters) = chapters {
                        let _ = self
                            .tx
                            .send(DbAction::SaveChapters {
                                video_id: record.detail.id.clone(),
                                chapters,
                            })
                            .await;
                    }

                    // The flat listing already knows which uploads playlist
                    // this video belongs to and at what index, so membership
                    // costs no extra requests.
                    //
                    // Restricted to the uploads tab on purpose. yt-dlp reports
                    // the *same* playlist_id for the shorts and live tabs, but
                    // restarts playlist_index at 1 for each: a Short comes back
                    // as "position 1 of the uploads playlist", which is simply
                    // wrong and would overwrite real ordering. `source_tab`
                    // still records where the video came from.
                    if tab == "videos" {
                        if let (Some(pl_id), Some(idx), Some(cid)) = (
                            record.playlist_id.clone(),
                            record.playlist_index,
                            channel_id.clone(),
                        ) {
                            let pl_title = record.playlist_title.clone().unwrap_or_default();
                            let _ = self
                                .tx
                                .send(DbAction::SaveUploadsPlaylist {
                                    playlist_id: pl_id.clone(),
                                    playlist_title: pl_title,
                                    channel_id: cid,
                                })
                                .await;
                            let _ = self
                                .tx
                                .send(DbAction::SavePlaylistVideoRelation {
                                    playlist_id: pl_id,
                                    video_id: record.detail.id.clone(),
                                    position: idx as i32,
                                })
                                .await;
                            uploads_linked += 1;
                        }
                    }
                }
                Err(e) => {
                    // A cancelled extraction is not a failed video. Counting
                    // it as one points the reader at a YouTube problem that
                    // is not what happened.
                    if crate::cancel::is_cancelled() {
                        cancelled = true;
                        break;
                    }
                    failed += 1;
                    eprintln!("[channel][warn] failed {}: {e:#}", entry.id);
                }
            }
        }

        // Every exit from the loop that was a cancellation lands here, so the
        // flag's effect on completeness and the message about it are stated
        // once. `complete` starts true on an uncapped run, so a break has to
        // clear it explicitly or the tab would be recorded as harvested to the
        // end.
        if cancelled {
            complete = false;
            eprintln!(
                "[cancel] stopped the {tab} tab after {} of {total} entries",
                harvested + skipped + filtered
            );
        }

        eprintln!(
            "[summary] tab {tab}: {harvested} harvested, {failed} failed, {skipped} skipped, \
             {filtered} filtered out, {uploads_linked} linked to uploads playlist{}",
            match (complete, cancelled) {
                (true, _) => "",
                (false, true) => " (stopped by Ctrl+C - tab not complete)",
                (false, false) => " (hit the limit - tab not complete)",
            }
        );

        if let Some(path) = output {
            self.save_json_file(path, &records)?;
        }

        Ok(TabResult {
            complete,
            channel_id,
            latest_published_at: latest_published,
            cancelled,
        })
    }

    /// Discovers the channel's playlists and optionally their member videos.
    async fn harvest_channel_playlists(&self, args: &HarvestChannelArgs<'_>) -> anyhow::Result<()> {
        let playlists = match self
            .backend
            .extract_channel_playlists(args.url, args.playlist_limit)
            .await
        {
            Ok(mut playlists) => {
                if let Some(limit) = args.playlist_limit {
                    playlists.truncate(limit as usize);
                }
                playlists
            }
            Err(e) => {
                if crate::cancel::is_cancelled() {
                    eprintln!("[cancel] playlist discovery stopped");
                    return Ok(());
                }
                eprintln!("[channel-playlists][error] failed to list playlists: {e:#}");
                return Ok(());
            }
        };

        let mut skipped = 0usize;
        for playlist in playlists {
            if crate::cancel::is_cancelled() {
                eprintln!("[cancel] playlist run stopped before {}", playlist.id);
                break;
            }
            // A single unresolvable playlist must not abort the whole
            // harvest. Losing everything after one bad id is far worse than
            // skipping it.
            if let Err(e) = self
                .handle_harvest_playlist(
                    &format!("https://www.youtube.com/playlist?list={}", playlist.id),
                    args.collect_videos,
                    args.video_limit,
                    // Nested playlist videos are persisted but not
                    // snapshotted; they previously shared a single hardcoded
                    // temp file that each playlist overwrote.
                    None,
                    args.with_chapters,
                )
                .await
            {
                skipped += 1;
                eprintln!(
                    "[channel-playlists][warn] skipping playlist {}: {e:#}",
                    playlist.id
                );
            }
        }

        if skipped > 0 {
            eprintln!("[summary] playlists: {skipped} skipped");
        }
        Ok(())
    }

    /// Resolves an output path.
    ///
    /// A bare filename is placed in the dedicated output directory so a
    /// harvest cannot scatter files across the repository root. A path that
    /// already contains a separator, or an absolute path, is used as given.
    fn resolve_output_path(output: &str) -> PathBuf {
        let given = Path::new(output);
        if given.is_absolute() || given.components().count() > 1 {
            return given.to_path_buf();
        }

        let dir = Path::new(DEFAULT_OUTPUT_DIR);
        if !dir.exists() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                eprintln!("[output][warn] could not create {DEFAULT_OUTPUT_DIR}/: {e}");
            }
        }
        dir.join(given)
    }

    fn save_json_file(&self, output: &str, records: &[VideoRecord]) -> anyhow::Result<()> {
        if records.is_empty() {
            return Ok(());
        }

        let save_start = Instant::now();
        let path = Self::resolve_output_path(output);
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(records)?;
        std::fs::write(&path, json)?;
        eprintln!(
            "[timing] wrote {} records to {} in {:.2?}",
            records.len(),
            path.display(),
            save_start.elapsed()
        );
        Ok(())
    }

    pub async fn shutdown(mut self) {
        drop(self.tx); // Signal queue loop to exit

        if let Some(handle) = self.db_handle.take() {
            let _ = handle.await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_missing_tab;

    #[test]
    fn a_missing_tab_is_recognised_from_yt_dlp_text() {
        // The exact shape yt-dlp reports for a channel with no Shorts tab: a
        // non-zero exit whose stderr says so. This is the message `categorize`
        // now treats as "nothing to mark" rather than a failed run.
        assert!(is_missing_tab(
            "yt-dlp exited with exit code: 1 for \
             https://www.youtube.com/channel/UCZrxXp1reP8E353rZsB3jaA/shorts\n\
             ERROR: [youtube:tab] UCZrxXp1reP8E353rZsB3jaA: This channel does not \
             have a shorts tab"
        ));
        assert!(is_missing_tab("This channel does not have a live tab"));
        assert!(is_missing_tab("The channel is not currently live"));
    }

    #[test]
    fn a_real_failure_is_not_a_missing_tab() {
        // A network or consent failure must still surface as an error.
        assert!(!is_missing_tab(
            "yt-dlp exited with exit code: 1\nERROR: Sign in to confirm you're not a bot"
        ));
    }
}
