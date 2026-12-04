//! Smoke test for the direct chapter path, without touching the database.
//!
//! `cargo run -p tango-harvest --example fetch_chapters -- <videoId> [<videoId> ...]`

use std::time::{Duration, Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ids: Vec<String> = std::env::args().skip(1).collect();
    if ids.is_empty() {
        anyhow::bail!("pass one or more video ids");
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(45))
        .build()?;
    for id in &ids {
        let started = Instant::now();
        match tango_harvest::services::youtube::chapters_page::fetch(&client, id).await {
            Ok(direct) => {
                println!(
                    "{id}: {} chapter(s), title={:?}, duration={:?} ({:.2}s)",
                    direct.chapters.len(),
                    direct.title,
                    direct.duration,
                    started.elapsed().as_secs_f64()
                );
                for chapter in &direct.chapters {
                    println!(
                        "   {:>6}  {}",
                        chapter.start_time.unwrap_or_default(),
                        chapter.title.as_deref().unwrap_or("")
                    );
                }
            }
            Err(e) => println!("{id}: direct fetch failed: {e:#}"),
        }
    }
    Ok(())
}
