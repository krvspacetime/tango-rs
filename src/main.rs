mod bootstrap;
mod cli;

use crate::cli::YoutubeBackendType;
use tango_core::migration;
use tango_harvest::app::App;
use tango_harvest::app_v3::V3App;
use tango_harvest::config::AppConfig;
use tango_harvest::models::events::Event;
use tango_harvest::services::db::DbService;
use tango_harvest::services::youtube::v3::YoutubeV3Client;
use tango_harvest::services::youtube::ytdlp::YtdlpBackend;

/// Applies or inspects schema migrations.
///
/// The migrator needs the database but nothing else, so it deliberately does
/// not construct a backend. Running `migrate` on a machine without yt-dlp
/// installed has to work.
async fn run_migrate(config: &AppConfig, cmd: cli::MigrateCommand) -> anyhow::Result<()> {
    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;

    if cmd.status {
        let pending = migration::pending(&db).await?;
        let all = migration::all();
        for name in &all {
            let state = if pending.iter().any(|p| p == name) {
                "pending"
            } else {
                "applied"
            };
            println!("{state:>8}  {name}");
        }
        if pending.is_empty() {
            println!("\nschema is up to date");
        } else {
            println!("\n{} pending: run `tango-rs migrate`", pending.len());
        }
        return Ok(());
    }

    if cmd.down > 0 {
        // Reverting the wrong number of steps against a partly-migrated
        // database is how you end up with a schema that matches no version of
        // the code. Refuse unless everything is applied.
        let pending = migration::pending(&db).await?;
        if !pending.is_empty() {
            anyhow::bail!(
                "refusing to revert: {} migration(s) are still pending ({}). Run \
                 `tango-rs migrate` first so the database is at a known version.",
                pending.len(),
                pending.join(", ")
            );
        }
        let all = migration::all();
        if cmd.down as usize > all.len() {
            anyhow::bail!(
                "refusing to revert {} step(s): this build only knows about {} migration(s)",
                cmd.down,
                all.len()
            );
        }

        migration::down(&db, cmd.down).await?;
        let steps = cmd.down;
        eprintln!("[migrate] reverted {steps} migration(s)");
        return Ok(());
    }

    let pending = migration::pending(&db).await?;
    if pending.is_empty() {
        eprintln!("[migrate] already up to date");
        return Ok(());
    }

    eprintln!("[migrate] applying {} migration(s):", pending.len());
    for name in &pending {
        eprintln!("  - {name}");
    }
    migration::up(&db).await?;
    eprintln!("[migrate] done");
    Ok(())
}

/// Marks a channel's Shorts.
///
/// Uses yt-dlp deliberately: the Data API cannot identify Shorts, so this is
/// the only way to get the fact. Kept out of the harvest path so a v3 run
/// never silently depends on yt-dlp.
async fn run_categorize(
    config: &AppConfig,
    cmd: cli::CategorizeCommand,
    timeout: Option<std::time::Duration>,
) -> anyhow::Result<()> {
    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    let categorizer = tango_harvest::categorize::Categorizer::new(
        std::sync::Arc::new(DbService::new(db)),
        config.yt_dlp().to_path_buf(),
        timeout,
    );
    let report = categorizer.mark_shorts(&cmd.channel).await?;

    if report.matched == 0 && report.listed > 0 {
        // Nothing was categorisable, so the command did not do what it was
        // asked. Exiting 0 here is how a caller learns nothing happened.
        anyhow::bail!(
            "none of the {} Shorts for {} are in the database yet - harvest the channel first",
            report.listed,
            cmd.channel
        );
    }

    if report.marked == 0 && report.matched > 0 {
        eprintln!(
            "[categorize] all {} matched Shorts were already marked",
            report.matched
        );
    }
    Ok(())
}

/// Runs a search and prints the results.
async fn run_search(config: &AppConfig, cmd: cli::SearchCommand) -> anyhow::Result<()> {
    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    let query = tango_core::search::SearchQuery {
        // The same rule the API applies, and for the same reason: two
        // characters parse to a tsquery that matches most of a corpus, and an
        // unbalanced quote survives the first of the two calls the transcript
        // branch makes and fails the second. The CLI used to hand both
        // straight to PostgreSQL and report whatever came back.
        text: tango_core::search::validate_query(&cmd.query)?,
        page: cmd.page,
        page_size: cmd.limit,
        search_in: cmd
            .search_in
            .as_deref()
            .map(|raw| tango_core::search::parse_search_fields(Some(raw)))
            .transpose()?,
        substring: cmd.substring,
        channel_id: cmd.channel.clone(),
        text_config: cmd
            .lang
            .unwrap_or_else(|| tango_core::search::DEFAULT_TEXT_CONFIG.to_string()),
        include_fuzzy: !cmd.no_fuzzy,
        sort_by: match cmd.sort_by.as_deref() {
            Some(key) => tango_core::search::SearchSort::parse(key)?,
            None => tango_core::search::SearchSort::default(),
        },
        // The API takes `desc`; a switch that defaults to false would make
        // ascending the default, and oldest-first is not what anyone wants from
        // a "sort by published_at".
        desc: !cmd.asc,
    };
    let hits = tango_core::search::search(&db, &query).await?;

    if hits.is_empty() {
        eprintln!("no results for {:?}", cmd.query);
        // Not an error: an empty result set is an answer, not a failure.
        return Ok(());
    }

    if cmd.json {
        // The sort is echoed rather than left implicit: `--sort-by title`
        // discards the tier ordering, and a consumer of this output cannot see
        // that from the rows alone.
        let order = serde_json::json!({
            "sort_by": query.sort_by.as_str(),
            "desc": query.desc,
        });
        let payload: Vec<serde_json::Value> = hits
            .iter()
            .map(|hit| {
                serde_json::json!({
                    "id": hit.id,
                    "channel_id": hit.channel_id,
                    "title": hit.title,
                    "description": hit.description,
                    "thumbnail_url": hit.thumbnail_url,
                    "published_at": hit.published_at,
                    "source": hit.source,
                    "score": hit.score,
                    "match_tier": hit.match_tier,
                    "matched_by": hit.matched_by,
                    "matched_field": hit.matched_field,
                    "snippet": hit.snippet,
                    "reference": hit.reference(),
                    "start_ms": hit.start_ms,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "order": order,
                "results": payload,
            }))?
        );
        return Ok(());
    }

    for hit in &hits {
        // The field is in the same bracket as the mode, because the pair is
        // what says *why* this row is here: `fts` alone no longer says whether
        // the term was in the title, the description or the tags, and a
        // description hit headlines the description rather than the title.
        let how = match &hit.matched_field {
            Some(field) => format!("{}:{}", hit.matched_by, field),
            None => hit.matched_by.clone(),
        };
        println!(
            "[{:>16}]  {:>6}  {:<8}  {}",
            how,
            format!("{:.3}", hit.score),
            hit.source,
            hit.title
        );
        if hit.snippet != hit.title {
            println!("                 {}", hit.snippet);
        }
        // The moment, not just the video. Printing it separately keeps the
        // title line the same width for every row, so a scan down the output
        // is still possible.
        if let Some(ms) = hit.start_ms {
            println!(
                "                 at {:02}:{:02}  {}",
                ms / 60_000,
                (ms / 1_000) % 60,
                hit.reference()
            );
        }
        if let Some(published) = hit.published_at {
            println!("                 {}  {}", published.date_naive(), hit.id);
        }
    }
    println!("\n{} result(s)", hits.len());
    Ok(())
}

/// A timestamped watch URL, the same `&t=` convention the API's models and the
/// shared `SearchHit::reference` use, so a pasted link opens at the utterance.
fn reference(video_id: &str, start_ms: i32) -> String {
    format!(
        "https://www.youtube.com/watch?v={video_id}&t={}s",
        start_ms / 1000
    )
}

/// Runs a search over what was said, and prints the results.
///
/// The same two functions the API serves `GET /transcripts/search` from, and,
/// deliberately, through the same shared call in `tango_core`, so the two
/// cannot rank the same query differently. Its own subcommand rather than a
/// flag on `search`: the transcript `tsv` columns are generated with `english`
/// and nothing else, so a search that read both would have a `--lang` it could
/// not honour for half its rows.
async fn run_search_transcripts(
    config: &AppConfig,
    cmd: cli::SearchTranscriptsCommand,
) -> anyhow::Result<()> {
    // The API refuses page 0 rather than reading it as page 1, and the CLI
    // says the same in its own words: a scripted `--page 0` that quietly
    // returned the first page would look like the pager worked.
    if cmd.page == 0 {
        anyhow::bail!("--page is one-based: 0 is not a page");
    }

    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;

    let query = tango_core::transcript_search::TranscriptQuery {
        // The same rule `search` applies. The function would not fail on a
        // one-character query; it would return most of the corpus, ranked,
        // which looks like an answer.
        text: tango_core::search::validate_query(&cmd.query)?,
        page: cmd.page,
        page_size: cmd.limit,
        require_all: cmd.require_all,
        video_id: cmd.video.clone(),
        lang: cmd.lang.clone(),
        source: cmd.source.as_deref().map(str::parse).transpose()?,
        sort_by: match cmd.sort_by.as_deref() {
            Some(key) => key.parse()?,
            None => tango_core::transcript_search::TranscriptSort::default(),
        },
        desc: !cmd.asc,
        exact: cmd.exact,
    };

    // One query struct feeds both calls, so the total and the page cannot
    // describe different searches - which is what a copied positional
    // argument list produces, and why the two functions are bound by name.
    let (cues, total) = tokio::try_join!(
        tango_core::transcript_search::search(&db, &query),
        tango_core::transcript_search::count(&db, &query),
    )?;

    if cues.is_empty() {
        // A page past the end and a genuine miss are different answers, and
        // the caller of a pager needs to be able to tell them apart.
        if total == 0 {
            eprintln!("no transcript matches for {:?}", cmd.query);
        } else {
            eprintln!(
                "page {} is past the end: {} result(s), {} per page",
                cmd.page, total, cmd.limit
            );
        }
        return Ok(());
    }

    if cmd.json {
        let payload: Vec<serde_json::Value> = cues
            .iter()
            .map(|cue| {
                serde_json::json!({
                    "video_id": cue.video_id,
                    "video_title": cue.video_title,
                    "lang": cue.lang,
                    "source": cue.source,
                    "cue_index": cue.cue_index,
                    "start_ms": cue.start_ms,
                    "end_ms": cue.end_ms,
                    "content": cue.content,
                    "snippet": cue.snippet,
                    "rank": cue.rank,
                    "matched_terms": cue.matched_terms,
                    "context_matches": cue.context_matches,
                    "published_at": cue.published_at,
                    "view_count": cue.view_count,
                    "url": reference(&cue.video_id, cue.start_ms),
                })
            })
            .collect();
        // The sort is echoed rather than left implicit, as `search` echoes
        // its own: the rows do not say what they were ordered by, and for a
        // transcript hit the ordering is most of the answer.
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "sort_by": query.sort_by.as_str(),
                "desc": query.desc,
                "total": total,
                "page": cmd.page,
                "results": payload,
            }))?
        );
        return Ok(());
    }

    for cue in &cues {
        // Terms and density lead, with rank beside them. On its own `rank` is
        // the least meaningful of the three, and a row that showed it first
        // would look arbitrary - see the traps section of docs/rpc.md.
        println!(
            "[{:>2} terms {:>4} near]  {:>6}  {:<6}  {}",
            cue.matched_terms,
            cue.context_matches,
            format!("{:.3}", cue.rank),
            cue.source,
            cue.video_title
        );
        println!("                                      {}", cue.snippet);
        // The moment, not just the video: the position is the reason a
        // transcript hit is a row of its own.
        println!(
            "                                      at {:02}:{:02}  {}",
            cue.start_ms / 60_000,
            (cue.start_ms / 1_000) % 60,
            reference(&cue.video_id, cue.start_ms)
        );
        if let Some(published) = cue.published_at {
            println!(
                "                                      {}  {}",
                published.date_naive(),
                cue.video_id
            );
        }
    }
    println!(
        "\nshowing {} of {} result(s) - page {}",
        cues.len(),
        total,
        cmd.page
    );
    Ok(())
}

/// Fetches and indexes transcripts for a channel's harvested videos.
///
/// Its own command rather than part of a harvest: transcripts cost a yt-dlp
/// call per video, and a `--backend v3` run that silently shelled out to
/// yt-dlp would make the backend choice a lie and hide a network cost. Same
/// reasoning as `categorize`.
async fn run_transcript(
    config: &AppConfig,
    cmd: cli::TranscriptCommand,
    timeout: Option<std::time::Duration>,
) -> anyhow::Result<()> {
    // The channel may arrive as a URL, which the selector cannot read. Reduce
    // it to an id or a handle first, the way `categorize` does. Optional,
    // because --id alone needs no channel.
    let channel = match cmd.channel.as_deref() {
        None => None,
        Some(input) => {
            let selector = tango_harvest::services::youtube::v3::selector::parse_channel_selector(input)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "could not read a channel id or handle from {input:?}. Expected a                          UC... id, an @handle, or a channel URL."
                    )
                })?;
            Some(match selector {
                tango_harvest::services::youtube::v3::selector::ChannelSelector::Handle(handle) => {
                    handle
                }
                tango_harvest::services::youtube::v3::selector::ChannelSelector::Id(id) => id,
            })
        }
    };

    let filter = tango_harvest::transcript_filter::TranscriptFilter::new(
        channel.as_deref(),
        &cmd.id,
        &cmd.tab,
        &cmd.include,
        &cmd.exclude,
        cmd.min_duration,
        cmd.max_duration,
    );
    if filter.is_empty() {
        eprintln!(
            "[transcript] no filter given, so this run spans the whole database up to --limit"
        );
    } else {
        eprintln!("[transcript] filter: {filter}");
    }

    let source_policy: tango_harvest::services::youtube::subtitle_policy::SubtitleSourcePolicy =
        cmd.source
            .parse()
            .map_err(|e: String| anyhow::anyhow!("--source: {e}"))?;
    let language_match: tango_harvest::services::youtube::subtitle_policy::LanguageMatch = cmd
        .match_mode
        .parse()
        .map_err(|e: String| anyhow::anyhow!("--match-mode: {e}"))?;

    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    let runner = tango_harvest::transcript::runner::TranscriptRunner::new(
        std::sync::Arc::new(DbService::new(db)),
        config.yt_dlp().to_path_buf(),
        timeout,
    );

    let report = runner
        .run(
            &filter,
            &tango_harvest::transcript::runner::TranscriptOptions {
                limit: cmd.limit,
                languages: cmd.lang,
                source_policy,
                language_match,
                skip_existing: cmd.skip_existing,
                dry_run: cmd.dry_run,
            },
        )
        .await?;

    if report.failed > 0 {
        anyhow::bail!("{} transcript fetch(es) failed; see above", report.failed);
    }
    Ok(())
}

/// Fetches chapter lists for a channel's harvested videos.
///
/// yt-dlp only: the Data API has no chapters, so this is a direct command that
/// never consults `--backend`, exactly as `transcript` and `categorize` are.
/// A yt-dlp harvest already stores chapters from the payload it fetched, so
/// this pass is for v3-harvested videos and anything harvested before the
/// feature existed.
async fn run_chapters(
    config: &AppConfig,
    cmd: cli::ChaptersCommand,
    timeout: Option<std::time::Duration>,
) -> anyhow::Result<()> {
    // A channel may arrive as a URL, which the selector cannot read. Reduce it
    // to an id or a handle first, the way `transcript` does.
    let channel = match cmd.channel.as_deref() {
        None => None,
        Some(input) => {
            let selector =
                tango_harvest::services::youtube::v3::selector::parse_channel_selector(input)
                    .ok_or_else(|| {
                        anyhow::anyhow!(
                            "could not read a channel id or handle from {input:?}. Expected a \
                             UC... id, an @handle, or a channel URL."
                        )
                    })?;
            Some(match selector {
                tango_harvest::services::youtube::v3::selector::ChannelSelector::Handle(handle) => {
                    handle
                }
                tango_harvest::services::youtube::v3::selector::ChannelSelector::Id(id) => id,
            })
        }
    };

    // Inline ids and the file are one list: both accept a bare id or a watch
    // URL, and the helper deduplicates in order.
    let file = cmd.from_file.as_deref().map(std::path::Path::new);
    let ids = tango_harvest::chapters::load_video_ids(&cmd.id, file)?;

    let scope = tango_harvest::transcript_filter::VideoScope::new(
        channel.as_deref(),
        &ids,
        &cmd.tab,
        &cmd.include,
        &cmd.exclude,
        cmd.min_duration,
        cmd.max_duration,
    );
    if scope.is_empty() {
        eprintln!("[chapters] no filter given, so this run spans the whole database up to --limit");
    } else {
        eprintln!("[chapters] filter: {scope}");
    }

    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    let db_service = std::sync::Arc::new(DbService::new(db));

    // An explicitly named video that was never harvested would otherwise match
    // nothing and look like a video with no chapters. Refuse first, naming the
    // ones that are missing.
    if !ids.is_empty() {
        let missing = db_service.missing_video_ids(&ids).await?;
        if !missing.is_empty() {
            anyhow::bail!(
                "{} video(s) are not in the database yet: {}. Harvest them first \
                 (e.g. `tango-rs video <url>`), then re-run.",
                missing.len(),
                missing.join(", ")
            );
        }
    }

    let runner = tango_harvest::chapters::ChapterRunner::new(
        db_service,
        config.yt_dlp().to_path_buf(),
        timeout,
    );

    let report = runner
        .run(
            &scope,
            &tango_harvest::chapters::ChapterOptions {
                limit: cmd.limit,
                skip_existing: cmd.skip_existing,
                dry_run: cmd.dry_run,
            },
        )
        .await?;

    // The progress lines already went to stderr; stdout carries only the data.
    if cmd.json {
        println!("{}", serde_json::to_string_pretty(&report.results)?);
    }

    if report.failed > 0 {
        anyhow::bail!("{} chapter fetch(es) failed; see above", report.failed);
    }
    Ok(())
}

/// Reports what is in the database and what is still missing.
///
/// Read-only and cheap - two aggregates. This is the question a backfill, a
/// refresh, or an interrupted harvest leaves behind, and until now the only way
/// to answer it was SQL.
async fn run_status(config: &AppConfig, cmd: cli::StatusCommand) -> anyhow::Result<()> {
    let db = sea_orm::Database::connect(config.postgres_connection_string()).await?;
    let reader = tango_harvest::status::StatusReader::new(std::sync::Arc::new(DbService::new(db)));
    reader.read(cmd.channel.as_deref()).await?;
    Ok(())
}

/// Reports whether this install actually works, one layer at a time.
///
/// Exits non-zero when something is broken, so it can gate a deploy or a cron
/// job. A missing API key is a warning, not a failure: the yt-dlp backend does
/// not need one.
async fn run_doctor(config: &AppConfig) -> anyhow::Result<()> {
    let report = tango_harvest::doctor::run(config).await;
    println!("{report}");

    if report.has_failure() {
        anyhow::bail!("one or more checks failed; see above");
    }
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // 1. Parse CLI options first. The profile flag selects the database, so
    //    configuration cannot be assembled until the arguments are known.
    //    Nothing here depends on `.env`, which is loaded with the config.
    let args: cli::Args = argh::from_env();
    let backend = args.backend;

    // Ctrl+C asks a harvest to stop; it does not kill it. Installed before any
    // work so a long listing is interruptible too, and the listener lives for
    // the life of the process.
    tango_harvest::cancel::install();

    // 2. Bootstrap runs before configuration, because it may be the thing that
    //    creates it. Every other subcommand assumes a readable config and
    //    fails with a sentence about DB_URL if there is none.
    if let cli::Subcommand::Bootstrap(_) = args.subcommand {
        return bootstrap::run(args.profile.as_deref()).await;
    }

    // 3. Load configuration
    let config = AppConfig::load(args.profile.as_deref())?;
    // `None` means "use the default", so the 120s lives in exactly one place.
    let timeout: Option<std::time::Duration> = args
        .timeout
        .or_else(|| {
            std::env::var("YTDL_TIMEOUT")
                .ok()
                .and_then(|v| v.trim().parse().ok())
        })
        .map(std::time::Duration::from_secs);
    if let Some(name) = config.profile_name() {
        eprintln!("[profile] {name}");
    }

    // 4. Migrations and categorization do not go through the harvest
    //    dispatcher: migrate needs only a database, categorize only yt-dlp.
    let event = match args.subcommand {
        cli::Subcommand::Bootstrap(_) => unreachable!("handled before configuration"),
        cli::Subcommand::Migrate(cmd) => return run_migrate(&config, cmd).await,
        cli::Subcommand::Categorize(cmd) => return run_categorize(&config, cmd, timeout).await,
        cli::Subcommand::Search(cmd) => return run_search(&config, cmd).await,
        cli::Subcommand::SearchTranscripts(cmd) => {
            return run_search_transcripts(&config, cmd).await;
        }
        cli::Subcommand::Doctor(_) => return run_doctor(&config).await,
        cli::Subcommand::Transcript(cmd) => return run_transcript(&config, cmd, timeout).await,
        cli::Subcommand::Chapters(cmd) => return run_chapters(&config, cmd, timeout).await,
        cli::Subcommand::Status(cmd) => return run_status(&config, cmd).await,
        other => Event::from(other),
    };

    // 4. Instantiate the selected backend and dispatch the event
    match backend {
        YoutubeBackendType::V3 => {
            // Validated before any work starts: without a key every call would
            // fail identically, and a clear message beats a 403.
            let api_key = config.require_youtube_api_key()?.to_string();
            let client = YoutubeV3Client::new(api_key)?;
            eprintln!("[v3] using YouTube Data API (key {})", client.masked_key());

            let db_conn = sea_orm::Database::connect(config.postgres_connection_string()).await?;
            let app = V3App::new(db_conn, client);
            app.run(event).await?;
        }
        YoutubeBackendType::Ytdlp => {
            let backend = YtdlpBackend::with_timeout(config.yt_dlp().to_path_buf(), timeout);
            let app = App::new(&config, backend).await?;
            app.dispatch(event).await?;
            // Gracefully flush background DB writes before main process exits
            app.shutdown().await;
            // The queue is drained, so the videos harvested before the Ctrl+C
            // are committed. What did not run did not run, and a scripted
            // harvest must be able to see that.
            if tango_harvest::cancel::is_cancelled() {
                eprintln!(
                    "[summary] stopped by Ctrl+C. Harvested rows are committed; re-run the same \
                     command to continue."
                );
                std::process::exit(tango_harvest::cancel::EXIT_CODE_INTERRUPTED);
            }
        }
    }

    Ok(())
}
