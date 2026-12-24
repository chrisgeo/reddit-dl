use async_trait::async_trait;

use super::{paginate, Fetched, Source};
use crate::api::endpoints;
use crate::api::RedditClient;
use crate::error::Result;

pub struct UserSource {
    username: String,
}

impl UserSource {
    pub fn new(username: String) -> Self {
        Self { username }
    }
}

#[async_trait]
impl Source for UserSource {
    fn source_type(&self) -> &str {
        "users"
    }

    fn source_name(&self) -> &str {
        &self.username
    }

    async fn fetch_posts(
        &self,
        client: &RedditClient,
        cursor: Option<&str>,
        limit: Option<u32>,
    ) -> Result<Fetched> {
        paginate(cursor, limit, |after, page_size| async move {
            endpoints::get_user_posts(client, &self.username, after.as_deref(), page_size).await
        })
        .await
    }
}
