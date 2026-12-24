use async_trait::async_trait;

use super::{fetch_latest_from_users, Fetched, Source};
use crate::api::endpoints;
use crate::api::RedditClient;
use crate::error::Result;

/// Fetches the friends list, then the latest posts of each friend.
pub struct FriendsSource;

#[async_trait]
impl Source for FriendsSource {
    fn source_type(&self) -> &str {
        "friends"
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
        let usernames: Vec<String> = endpoints::get_friends(client)
            .await?
            .into_iter()
            .map(|friend| friend.name)
            .collect();
        tracing::info!("Found {} friends", usernames.len());

        Ok(fetch_latest_from_users(client, &usernames, limit).await)
    }
}
