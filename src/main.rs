mod api;
mod config;
mod download;
mod error;
mod post;
mod progress;
mod sources;
mod status;
mod storage;
mod sync;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "reddit-dl",
    about = "Bulk Reddit downloader with incremental sync"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,

    /// Path to config file
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    /// Enable verbose logging
    #[arg(long, short, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Command {
    /// Sync posts from configured sources
    Sync {
        /// Sources to sync. Repeatable. Examples: "friends", "saved", "subreddit:pics", "user:spez"
        /// When omitted, syncs the default sources from config (friends, follows, saved).
        #[arg(long)]
        source: Vec<String>,

        /// Ignore cursors and re-scan everything (still deduplicates)
        #[arg(long)]
        full: bool,

        /// Maximum number of posts to fetch per source
        #[arg(long)]
        limit: Option<u32>,

        /// Override output directory
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Show sync status and cursor positions
    Status,
    /// Authenticate with Reddit and verify credentials
    Auth,
}

fn init_tracing(verbose: bool) {
    let filter = if verbose {
        EnvFilter::new("reddit_dl=debug")
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("reddit_dl=info"))
    };
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

fn resolve_config_path(cli_path: Option<&PathBuf>) -> Result<PathBuf> {
    if let Some(path) = cli_path {
        return Ok(path.clone());
    }
    if let Some(found) = config::find_config() {
        return Ok(found);
    }
    let search_paths = config::config_search_paths();
    let paths_display: Vec<String> = search_paths
        .iter()
        .map(|p| format!("  - {}", p.display()))
        .collect();
    bail!(
        "No config file found. Specify one with --config or place it at one of:\n{}\n\
         See config.example.toml for the expected format.",
        paths_display.join("\n")
    );
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    init_tracing(cli.verbose);

    let config_path = resolve_config_path(cli.config.as_ref())?;
    let config = config::Config::load(&config_path)?;
    tracing::debug!("Loaded config from {}", config_path.display());

    match cli.command {
        Command::Sync {
            source,
            full,
            limit,
            output,
        } => {
            let output_dir = output.unwrap_or_else(|| config.resolve_output_dir());
            tracing::info!("Syncing to {}", output_dir.display());
            tracing::debug!(?source, full, ?limit, "Sync parameters");

            let (client, username) = connect(&config).await?;
            tracing::info!("Authenticated as {}", username);

            let active_sources = sources::build_sources(&config.sources, &username, &source);
            if active_sources.is_empty() {
                println!("No sources configured or matched the filter.");
                return Ok(());
            }

            let options = sync::Options {
                full,
                limit,
                // Progress bars conflict with verbose tracing output
                show_progress: !cli.verbose,
            };
            sync::run(&config, &client, &active_sources, &output_dir, &options).await?;
        }
        Command::Status => {
            status::print(&config.resolve_output_dir().join("reddit-dl.db"))?;
        }
        Command::Auth => {
            let (_, username) = connect(&config).await?;
            println!("Authenticated as {}", username);
        }
    }

    Ok(())
}

/// Authenticate and return the client with the account's username.
async fn connect(config: &config::Config) -> Result<(api::RedditClient, String)> {
    let client = api::RedditClient::new(&config.auth).await?;
    let me: api::MeResponse = client.get_json("/api/v1/me", &[]).await?;
    Ok((client, me.name))
}
