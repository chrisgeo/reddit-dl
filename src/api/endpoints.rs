use serde::Deserialize;

use super::client::RedditClient;
use super::types::{Listing, Thing};
use crate::error::Result;
use crate::post::Post;

/// Response from /api/v1/me/friends
#[derive(Debug, Deserialize)]
struct FriendsListResponse {
    data: FriendsListData,
}

#[derive(Debug, Deserialize)]
struct FriendsListData {
    children: Vec<Friend>,
}

#[derive(Debug, Deserialize)]
pub struct Friend {
    pub name: String,
}

/// A subreddit from /subreddits/mine/subscriber
#[derive(Debug, Deserialize)]
pub struct Subreddit {
    pub display_name: String,
}

/// One page of posts and the `after` token of the next page, if any.
pub type PostPage = (Vec<Post>, Option<String>);

/// Fetch the authenticated user's friends list
pub async fn get_friends(client: &RedditClient) -> Result<Vec<Friend>> {
    let resp: FriendsListResponse = client
        .get_json("/api/v1/me/friends", &[("limit", "100")])
        .await?;
    Ok(resp.data.children)
}

/// Fetch subreddits the user subscribes to (paginated)
pub async fn get_subscriptions(
    client: &RedditClient,
    after: Option<&str>,
) -> Result<(Vec<Subreddit>, Option<String>)> {
    let mut params = vec![("limit", "100")];
    params.extend(after.map(|a| ("after", a)));
    let listing: Listing<Subreddit> = client
        .get_json("/subreddits/mine/subscriber", &params)
        .await?;
    let subs = listing.data.children.into_iter().map(|t| t.data).collect();
    Ok((subs, listing.data.after))
}

/// Fetch posts from a user's profile (submitted)
pub async fn get_user_posts(
    client: &RedditClient,
    username: &str,
    after: Option<&str>,
    limit: u32,
) -> Result<PostPage> {
    let path = format!("/user/{}/submitted", username);
    get_post_page(client, &path, &[("sort", "new")], after, limit).await
}

/// Fetch a user's saved posts. Saved comments are skipped, so a page can be
/// empty even when more pages follow.
pub async fn get_saved(
    client: &RedditClient,
    username: &str,
    after: Option<&str>,
    limit: u32,
) -> Result<PostPage> {
    let path = format!("/user/{}/saved", username);
    get_post_page(client, &path, &[], after, limit).await
}

/// Fetch new posts from a subreddit
pub async fn get_subreddit_posts(
    client: &RedditClient,
    subreddit: &str,
    after: Option<&str>,
    limit: u32,
) -> Result<PostPage> {
    let path = format!("/r/{}/new", subreddit);
    get_post_page(client, &path, &[], after, limit).await
}

async fn get_post_page(
    client: &RedditClient,
    path: &str,
    extra_params: &[(&str, &str)],
    after: Option<&str>,
    limit: u32,
) -> Result<PostPage> {
    let limit = limit.to_string();
    let mut params = vec![("limit", limit.as_str()), ("raw_json", "1")];
    params.extend_from_slice(extra_params);
    params.extend(after.map(|a| ("after", a)));

    let listing: Listing<serde_json::Value> = client.get_json(path, &params).await?;
    Ok((parse_posts(listing.data.children), listing.data.after))
}

/// Keep only link posts (t3), so one odd item cannot fail the whole page.
fn parse_posts(things: Vec<Thing<serde_json::Value>>) -> Vec<Post> {
    things
        .into_iter()
        .filter(|thing| thing.kind == "t3")
        .filter_map(|thing| {
            serde_json::from_value(thing.data)
                .inspect_err(|e| tracing::warn!("Skipping post that failed to parse: {}", e))
                .ok()
        })
        .collect()
}

/// Fetch comments for a post
pub async fn get_post_comments(
    client: &RedditClient,
    subreddit: &str,
    post_id: &str,
) -> Result<serde_json::Value> {
    client
        .get_json(
            &format!("/r/{}/comments/{}", subreddit, post_id),
            &[("raw_json", "1")],
        )
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_posts_skips_comments_and_malformed_items() {
        let listing: Listing<serde_json::Value> = serde_json::from_value(json!({
            "data": {
                "after": null,
                "children": [
                    {"kind": "t1", "data": {"id": "c1", "body": "a comment"}},
                    {"kind": "t3", "data": {"id": "broken"}},
                    {"kind": "t3", "data": {
                        "id": "p1", "name": "t3_p1", "title": "T",
                        "permalink": "/r/x/comments/p1", "created_utc": 1.0
                    }},
                ]
            }
        }))
        .unwrap();

        let posts = parse_posts(listing.data.children);
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0].name, "t3_p1");
    }
}
