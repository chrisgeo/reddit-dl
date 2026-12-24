pub mod follows;
pub mod friends;
pub mod saved;
pub mod subreddit;
pub mod user;

use std::future::Future;

use async_trait::async_trait;

use crate::api::endpoints::{self, PostPage};
use crate::api::RedditClient;
use crate::config::SourcesConfig;
use crate::error::Result;
use crate::post::Post;

/// Reddit returns at most 100 items per listing page.
const PAGE_SIZE: usize = 100;

/// Posts fetched per user by the friends and follows sources when no limit is given.
const DEFAULT_PER_USER_LIMIT: u32 = 25;

/// Posts returned by a source, newest first.
pub struct Fetched {
    pub posts: Vec<Post>,
    /// False when the limit cut the listing short. The cursor must not advance
    /// then, or the posts between it and the old cursor are never fetched.
    pub complete: bool,
}

/// A source of Reddit posts to download
#[async_trait]
pub trait Source: Send + Sync {
    /// The type of this source (e.g., "friends", "saved", "subreddits")
    fn source_type(&self) -> &str;

    /// The name within that type (e.g., username, subreddit name, "saved")
    fn source_name(&self) -> &str;

    /// Fetch posts from this source.
    /// If `cursor` is Some, stop when reaching that post fullname.
    async fn fetch_posts(
        &self,
        client: &RedditClient,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Fetched>;
}

/// Walk a listing page by page until the cursor, the limit or the end.
async fn paginate<F, Fut>(
    cursor: Option<&str>,
    limit: Option<u32>,
    mut fetch_page: F,
) -> Result<Fetched>
where
    F: FnMut(Option<String>, u32) -> Fut,
    Fut: Future<Output = Result<PostPage>>,
{
    let max_posts = limit.map_or(usize::MAX, |l| l as usize);
    let mut posts = Vec::new();
    let mut after = None;

    while posts.len() < max_posts {
        let page_size = PAGE_SIZE.min(max_posts - posts.len()) as u32;
        let (page, next) = fetch_page(after, page_size).await?;

        for post in page {
            if cursor == Some(post.name.as_str()) {
                return Ok(Fetched {
                    posts,
                    complete: true,
                });
            }
            posts.push(post);
        }

        if next.is_none() {
            return Ok(Fetched {
                posts,
                complete: true,
            });
        }
        after = next;
    }

    Ok(Fetched {
        posts,
        complete: false,
    })
}

/// Fetch the latest posts of each user. A single cursor cannot cover several
/// users, so repeats are left to the dedup check.
async fn fetch_latest_from_users(
    client: &RedditClient,
    usernames: &[String],
    limit: Option<u32>,
) -> Fetched {
    let limit = Some(limit.unwrap_or(DEFAULT_PER_USER_LIMIT));
    let mut posts = Vec::new();

    for username in usernames {
        tracing::debug!("Fetching posts from user: {}", username);
        let result = paginate(None, limit, |after, page_size| async move {
            endpoints::get_user_posts(client, username, after.as_deref(), page_size).await
        })
        .await;
        match result {
            Ok(fetched) => posts.extend(fetched.posts),
            Err(e) => tracing::warn!("Failed to fetch posts for user {}: {}", username, e),
        }
    }

    Fetched {
        posts,
        complete: true,
    }
}

/// Build the list of sources to sync.
///
/// When `--source` flags are given, they define exactly what to sync:
///   - `friends`, `follows`, `saved` — built-in category sources
///   - `user:X` — ad-hoc user (no config entry needed)
///   - `subreddit:X` — ad-hoc subreddit (no config entry needed)
///
/// When no `--source` flags are given, falls back to config defaults
/// (friends, follows, saved booleans).
pub fn build_sources(
    config: &SourcesConfig,
    username: &str,
    cli_sources: &[String],
) -> Vec<Box<dyn Source>> {
    if !cli_sources.is_empty() {
        return cli_sources
            .iter()
            .filter_map(|src| parse_source(src, username))
            .collect();
    }

    [
        (config.friends, "friends"),
        (config.follows, "follows"),
        (config.saved, "saved"),
    ]
    .into_iter()
    .filter(|(enabled, _)| *enabled)
    .filter_map(|(_, src)| parse_source(src, username))
    .collect()
}

fn parse_source(src: &str, username: &str) -> Option<Box<dyn Source>> {
    if let Some(target) = src.strip_prefix("user:") {
        return Some(Box::new(user::UserSource::new(target.to_string())));
    }
    if let Some(target) = src.strip_prefix("subreddit:") {
        return Some(Box::new(subreddit::SubredditSource::new(
            target.to_string(),
        )));
    }
    match src {
        "friends" => Some(Box::new(friends::FriendsSource)),
        "follows" => Some(Box::new(follows::FollowsSource)),
        "saved" => Some(Box::new(saved::SavedSource::new(username.to_string()))),
        other => {
            tracing::warn!("Unknown source '{}', skipping", other);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SourcesConfig;

    fn config_all_on() -> SourcesConfig {
        SourcesConfig::new(true, true, true)
    }

    fn config_all_off() -> SourcesConfig {
        SourcesConfig::new(false, false, false)
    }

    // ── No --source flags: use config defaults ───────────────────────────────

    #[test]
    fn no_flags_with_all_enabled_returns_three_sources() {
        let sources = build_sources(&config_all_on(), "testuser", &[]);
        assert_eq!(sources.len(), 3);
        let types: Vec<&str> = sources.iter().map(|s| s.source_type()).collect();
        assert!(types.contains(&"friends"));
        assert!(types.contains(&"follows"));
        assert!(types.contains(&"saved"));
    }

    #[test]
    fn no_flags_with_all_disabled_returns_empty() {
        let sources = build_sources(&config_all_off(), "testuser", &[]);
        assert!(sources.is_empty());
    }

    #[test]
    fn no_flags_respects_individual_toggles() {
        let config = SourcesConfig::new(true, false, true);
        let sources = build_sources(&config, "testuser", &[]);
        assert_eq!(sources.len(), 2);
        let types: Vec<&str> = sources.iter().map(|s| s.source_type()).collect();
        assert!(types.contains(&"friends"));
        assert!(types.contains(&"saved"));
        assert!(!types.contains(&"follows"));
    }

    // ── Explicit --source flags override config ──────────────────────────────

    #[test]
    fn source_flag_friends_works() {
        let flags = vec!["friends".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "friends");
    }

    #[test]
    fn source_flag_saved_works() {
        let flags = vec!["saved".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "saved");
    }

    #[test]
    fn source_flag_follows_works() {
        let flags = vec!["follows".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "follows");
    }

    // ── Ad-hoc user and subreddit sources ────────────────────────────────────

    #[test]
    fn adhoc_user_creates_source_without_config() {
        let flags = vec!["user:his_and_hers_".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "users");
        assert_eq!(sources[0].source_name(), "his_and_hers_");
    }

    #[test]
    fn adhoc_subreddit_creates_source_without_config() {
        let flags = vec!["subreddit:pics".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "subreddits");
        assert_eq!(sources[0].source_name(), "pics");
    }

    // ── Multiple --source flags ──────────────────────────────────────────────

    #[test]
    fn multiple_source_flags_compose() {
        let flags = vec![
            "saved".to_string(),
            "user:someone".to_string(),
            "subreddit:rust".to_string(),
            "friends".to_string(),
        ];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources.len(), 4);

        let types: Vec<(&str, &str)> = sources
            .iter()
            .map(|s| (s.source_type(), s.source_name()))
            .collect();
        assert!(types.contains(&("saved", "saved")));
        assert!(types.contains(&("users", "someone")));
        assert!(types.contains(&("subreddits", "rust")));
        assert!(types.contains(&("friends", "all")));
    }

    // ── Explicit flags ignore config booleans ────────────────────────────────

    #[test]
    fn explicit_flags_ignore_config_entirely() {
        // Config has friends=true, but we only ask for saved
        let config = SourcesConfig::new(true, true, true);
        let flags = vec!["saved".to_string()];
        let sources = build_sources(&config, "testuser", &flags);
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].source_type(), "saved");
    }

    // ── Unknown source type ──────────────────────────────────────────────────

    #[test]
    fn unknown_source_type_is_skipped() {
        let flags = vec!["nonexistent".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert!(sources.is_empty());
    }

    // ── Edge cases ───────────────────────────────────────────────────────────

    #[test]
    fn user_with_underscores_in_name() {
        let flags = vec!["user:__double__underscore__".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources[0].source_name(), "__double__underscore__");
    }

    #[test]
    fn subreddit_with_numbers() {
        let flags = vec!["subreddit:3dprinting".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        assert_eq!(sources[0].source_name(), "3dprinting");
    }

    #[test]
    fn duplicate_sources_are_preserved() {
        let flags = vec!["saved".to_string(), "saved".to_string()];
        let sources = build_sources(&config_all_off(), "testuser", &flags);
        // No dedup — callers responsibility if they care
        assert_eq!(sources.len(), 2);
    }

    // ── paginate ─────────────────────────────────────────────────────────────

    fn post(id: &str) -> Post {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": id, "title": "T", "permalink": "/", "created_utc": 0.0
        }))
        .unwrap()
    }

    async fn run(
        pages: &[&[&str]],
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> (Vec<String>, bool) {
        let fetched = paginate(cursor, limit, |after, page_size| async move {
            let index: usize = after.map_or(0, |a| a.parse().unwrap());
            let page = pages[index]
                .iter()
                .take(page_size as usize)
                .map(|id| post(id))
                .collect();
            let next = (index + 1 < pages.len()).then(|| (index + 1).to_string());
            Ok((page, next))
        })
        .await
        .unwrap();
        let names = fetched.posts.into_iter().map(|p| p.name).collect();
        (names, fetched.complete)
    }

    #[tokio::test]
    async fn paginate_continues_past_empty_pages() {
        let (names, complete) = run(&[&["a"], &[], &["b"]], None, None).await;
        assert_eq!(names, ["a", "b"]);
        assert!(complete);
    }

    #[tokio::test]
    async fn paginate_stops_at_cursor() {
        let (names, complete) = run(&[&["a", "b"], &["c"]], Some("b"), None).await;
        assert_eq!(names, ["a"]);
        assert!(complete);
    }

    #[tokio::test]
    async fn paginate_is_incomplete_when_limit_is_hit_before_cursor() {
        let (names, complete) = run(&[&["a", "b"], &["c"], &["d"]], Some("d"), Some(3)).await;
        assert_eq!(names, ["a", "b", "c"]);
        assert!(!complete);
    }
}
