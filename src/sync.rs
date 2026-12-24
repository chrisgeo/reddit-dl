use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use futures_util::{stream, StreamExt};

use crate::api::RedditClient;
use crate::config::Config;
use crate::download::redgifs::RedGifsClient;
use crate::download::Downloader;
use crate::error::Result;
use crate::progress::ProgressTracker;
use crate::sources::{Fetched, Source};
use crate::storage::db::{Database, RecordPost};
use crate::storage::filesystem::OutputManager;

pub struct Options {
    pub full: bool,
    pub limit: Option<u32>,
    pub show_progress: bool,
}

#[derive(Default)]
struct Counts {
    downloaded: u32,
    skipped: u32,
    failed: u32,
}

impl Counts {
    fn summary(&self) -> String {
        format!(
            "{} downloaded, {} skipped, {} failed",
            self.downloaded, self.skipped, self.failed
        )
    }
}

pub async fn run(
    config: &Config,
    client: &RedditClient,
    sources: &[Box<dyn Source>],
    output_dir: &Path,
    options: &Options,
) -> Result<()> {
    std::fs::create_dir_all(output_dir)?;
    let output = OutputManager::new(
        output_dir.to_path_buf(),
        config.download.file_naming.clone(),
    );
    let db = Database::open(&output.db_path())?;

    // Limit stalls, not total time, so that large files can finish.
    let http = reqwest::Client::builder()
        .user_agent(concat!("reddit-dl/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(60))
        .build()?;
    let downloader = Downloader {
        reddit: client,
        redgifs: RedGifsClient::new(http.clone()),
        http,
        output: &output,
        config: &config.download,
    };
    let tracker = options.show_progress.then(ProgressTracker::new);

    let mut total = Counts::default();
    let mut source_errors = 0u32;
    for source in sources {
        let label = format!("{}/{}", source.source_type(), source.source_name());
        tracing::info!("Syncing {}", label);
        match sync_source(source.as_ref(), &downloader, &db, tracker.as_ref(), options).await {
            Ok(counts) => {
                tracing::info!("  {}: {}", label, counts.summary());
                total.downloaded += counts.downloaded;
                total.skipped += counts.skipped;
                total.failed += counts.failed;
            }
            Err(e) => {
                tracing::error!("Failed to sync {}: {}", label, e);
                source_errors += 1;
            }
        }
    }

    println!(
        "Sync complete. Downloaded: {}, Skipped: {}, Failed: {}, Errors: {}",
        total.downloaded, total.skipped, total.failed, source_errors
    );
    if total.failed > 0 {
        println!("Failed posts are tried again on the next sync.");
    }
    Ok(())
}

async fn sync_source(
    source: &dyn Source,
    downloader: &Downloader<'_>,
    db: &Database,
    tracker: Option<&ProgressTracker>,
    options: &Options,
) -> Result<Counts> {
    let (source_type, source_name) = (source.source_type(), source.source_name());

    let cursor = if options.full {
        None
    } else {
        db.get_cursor(source_type, source_name)?
    };

    let spinner = tracker.map(|t| t.add_fetch_spinner(source_type, source_name));
    let fetched = source
        .fetch_posts(
            downloader.reddit,
            cursor.as_ref().map(|c| c.last_post_id.as_str()),
            options.limit,
        )
        .await;
    if let Some(spinner) = spinner {
        spinner.finish_and_clear();
    }
    let Fetched { posts, complete } = fetched?;

    let mut counts = Counts::default();
    let mut taken = HashSet::new();
    for (post_id, title) in db.get_titles(source_type, source_name)? {
        let id = post_id.strip_prefix("t3_").unwrap_or(&post_id);
        downloader.output.unique_stem(&mut taken, id, &title);
    }

    let mut seen = HashSet::new();
    let mut pending = Vec::new();
    for post in &posts {
        if !seen.insert(&post.name) || db.is_downloaded(&post.name)? {
            counts.skipped += 1;
        } else {
            let stem = downloader
                .output
                .unique_stem(&mut taken, &post.id, &post.title);
            pending.push((post, stem));
        }
    }

    let bar = tracker
        .filter(|_| !posts.is_empty())
        .map(|t| t.add_source_bar(source_type, source_name, posts.len() as u64));
    if let Some(bar) = &bar {
        bar.set_position(counts.skipped.into());
        bar.set_message(counts.summary());
    }

    // buffer_unordered(0) would never make progress.
    let max_concurrent = downloader.config.max_concurrent.max(1);
    let mut results = stream::iter(pending)
        .map(|(post, stem)| async move {
            let result = downloader
                .download_post(post, source_type, source_name, &stem)
                .await;
            (post, result)
        })
        .buffer_unordered(max_concurrent);

    while let Some((post, result)) = results.next().await {
        match result {
            Ok(media_count) => {
                db.record_post(RecordPost {
                    post_id: &post.name,
                    source_type,
                    source_name,
                    title: &post.title,
                    author: &post.author,
                    permalink: &post.permalink,
                    created_utc: post.created_utc,
                    media_count,
                })?;
                counts.downloaded += 1;
            }
            Err(e) => {
                tracing::warn!("Download failed for {}: {}", post.id, e);
                counts.failed += 1;
            }
        }
        if let Some(bar) = &bar {
            bar.inc(1);
            bar.set_message(counts.summary());
        }
    }

    // Advancing past failed or unfetched posts would hide them from later syncs.
    if complete && counts.failed == 0 {
        if let Some(newest) = posts.first() {
            db.update_cursor(
                source_type,
                source_name,
                &newest.name,
                newest.created_utc as i64,
            )?;
        }
    }

    if let Some(bar) = bar {
        bar.finish_with_message(counts.summary());
    }
    Ok(counts)
}
