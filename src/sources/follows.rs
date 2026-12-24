use async_trait::async_trait;

use super::{fetch_latest_from_users, Fetched, Source};
use crate::api::endpoints;
use crate::api::RedditClient;
use crate::error::Result;

/// Discovers followed users by finding subscribed subreddits with the "u_"
/// prefix (Reddit's follow mechanism subscribes you to u_username).
pub struct FollowsSource;

#[async_trait]
impl Source for FollowsSource {
    fn source_type(&self) -> &str {
        "follows"
    }

    fn source_name(&self) -> &str {
        "all"
    }

    async fn fetch_posts(
        &self,
        client: &RedditClient,
        _cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Fetched> {
        let mut usernames = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let (subs, next) = endpoints::get_subscriptions(client, after.as_deref()).await?;
            usernames.extend(
                subs.iter()
                    .filter_map(|sub| sub.display_name.strip_prefix("u_"))
                    .map(str::to_string),
            );
            if next.is_none() {
                break;
            }
            after = next;
        }
        tracing::info!("Found {} followed users", usernames.len());

        Ok(fetch_latest_from_users(client, &usernames, limit).await)
    }
}
