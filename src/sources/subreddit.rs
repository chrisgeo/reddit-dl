use async_trait::async_trait;

use super::{paginate, Fetched, Source};
use crate::api::endpoints;
use crate::api::RedditClient;
use crate::error::Result;

pub struct SubredditSource {
    name: String,
}

impl SubredditSource {
    pub fn new(name: String) -> Self {
        Self { name }
    }
}

#[async_trait]
impl Source for SubredditSource {
    fn source_type(&self) -> &str {
        "subreddits"
    }

    fn source_name(&self) -> &str {
        &self.name
    }

    async fn fetch_posts(
        &self,
        client: &RedditClient,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Fetched> {
        paginate(cursor, limit, |after, page_size| async move {
            endpoints::get_subreddit_posts(client, &self.name, after.as_deref(), page_size).await
        })
        .await
    }
}
