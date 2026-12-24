use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use tokio::sync::Mutex;

use super::media::check_status;
use crate::error::{Error, Result};

/// RedGifs API client that caches the auth token for the session.
pub struct RedGifsClient {
    http_client: reqwest::Client,
    token: Mutex<Option<TokenData>>,
}

struct TokenData {
    access_token: String,
    expires_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    #[serde(alias = "access_token")]
    token: String,
}

#[derive(Debug, Deserialize)]
struct GifResponse {
    gif: GifData,
}

#[derive(Debug, Deserialize)]
struct GifData {
    urls: GifUrls,
}

#[derive(Debug, Deserialize)]
struct GifUrls {
    #[serde(default)]
    hd: Option<String>,
    #[serde(default)]
    sd: Option<String>,
    #[serde(default)]
    gif: Option<String>,
}

impl RedGifsClient {
    pub fn new(http_client: reqwest::Client) -> Self {
        Self {
            http_client,
            token: Mutex::new(None),
        }
    }

    /// Get a valid auth token, fetching a new one if needed. A token equal to
    /// `rejected` is never reused.
    async fn get_token(&self, rejected: Option<&str>) -> Result<String> {
        // Hold the lock during the fetch so concurrent downloads share one token.
        let mut cached = self.token.lock().await;
        if let Some(td) = cached.as_ref() {
            if td.expires_at > Utc::now() && Some(td.access_token.as_str()) != rejected {
                return Ok(td.access_token.clone());
            }
        }

        let resp = self
            .http_client
            .get("https://api.redgifs.com/v2/auth/temporary")
            .send()
            .await?;
        if !resp.status().is_success() {
            return Err(Error::Auth(format!(
                "RedGifs auth failed with status {}",
                resp.status()
            )));
        }
        let body: TokenResponse = resp.json().await?;

        *cached = Some(TokenData {
            access_token: body.token.clone(),
            expires_at: Utc::now() + Duration::minutes(59),
        });
        Ok(body.token)
    }

    /// Look up the direct media URL for a RedGifs page, best quality first.
    pub async fn resolve_url(&self, url: &str) -> Result<String> {
        let gif_id = extract_gif_id(url)
            .ok_or_else(|| Error::Permanent(format!("Could not extract RedGifs ID from: {}", url)))?
            .to_lowercase();
        let api_url = format!("https://api.redgifs.com/v2/gifs/{}", gif_id);

        let token = self.get_token(None).await?;
        let mut resp = self.get_gif(&api_url, &token).await?;
        if resp.status().as_u16() == 401 {
            let token = self.get_token(Some(&token)).await?;
            resp = self.get_gif(&api_url, &token).await?;
        }
        check_status(&resp, &api_url)?;

        let urls = resp.json::<GifResponse>().await?.gif.urls;
        urls.hd
            .or(urls.sd)
            .or(urls.gif)
            .ok_or_else(|| Error::Permanent(format!("RedGifs has no download URL for {}", gif_id)))
    }

    async fn get_gif(&self, api_url: &str, token: &str) -> Result<reqwest::Response> {
        Ok(self
            .http_client
            .get(api_url)
            .bearer_auth(token)
            .header("Referer", "https://www.redgifs.com/")
            .header("Origin", "https://www.redgifs.com")
            .send()
            .await?)
    }
}

/// Extract the gif ID from a RedGifs URL.
/// Handles:
///   https://www.redgifs.com/watch/someid
///   https://redgifs.com/watch/someid
///   https://www.redgifs.com/watch/someid?query=1
///   https://v3.redgifs.com/watch/someid
///   https://thumbs2.redgifs.com/SomeId.mp4 (direct CDN)
///   https://i.redgifs.com/i/someid.gif
fn extract_gif_id(url: &str) -> Option<String> {
    let url = url.split('?').next().unwrap_or(url);
    let url = url.split('#').next().unwrap_or(url);
    let url = url.trim_end_matches('/');

    // /watch/HASH pattern
    if let Some(pos) = url.find("/watch/") {
        let id = &url[pos + "/watch/".len()..];
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }

    // /i/HASH.ext pattern (direct image)
    if let Some(pos) = url.find("/i/") {
        let rest = &url[pos + "/i/".len()..];
        let id = rest.split('.').next().unwrap_or(rest);
        if !id.is_empty() {
            return Some(id.to_string());
        }
    }

    // CDN pattern: thumbsN.redgifs.com/HASH.mp4 or HASH-mobile.mp4
    if url.contains("redgifs.com/") {
        let last_segment = url.rsplit('/').next()?;
        let id = last_segment
            .split('.')
            .next()
            .unwrap_or(last_segment)
            .split('-')
            .next() // strip "-mobile" suffix
            .unwrap_or(last_segment);
        if !id.is_empty() && !id.contains("redgifs") {
            return Some(id.to_string());
        }
    }

    None
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_watch_url_www() {
        assert_eq!(
            extract_gif_id("https://www.redgifs.com/watch/someId"),
            Some("someId".to_string())
        );
    }

    #[test]
    fn extract_watch_url_no_www() {
        assert_eq!(
            extract_gif_id("https://redgifs.com/watch/someId"),
            Some("someId".to_string())
        );
    }

    #[test]
    fn extract_watch_url_with_query() {
        assert_eq!(
            extract_gif_id("https://www.redgifs.com/watch/someId?query=1"),
            Some("someId".to_string())
        );
    }

    #[test]
    fn extract_watch_url_versioned_subdomain() {
        assert_eq!(
            extract_gif_id("https://v3.redgifs.com/watch/someId"),
            Some("someId".to_string())
        );
    }

    #[test]
    fn extract_cdn_thumbs_url() {
        assert_eq!(
            extract_gif_id("https://thumbs2.redgifs.com/SomeId.mp4"),
            Some("SomeId".to_string())
        );
    }

    #[test]
    fn extract_direct_image_url() {
        assert_eq!(
            extract_gif_id("https://i.redgifs.com/i/someid.gif"),
            Some("someid".to_string())
        );
    }

    #[test]
    fn extract_invalid_url_returns_none() {
        assert_eq!(
            extract_gif_id("https://www.youtube.com/watch?v=abc123"),
            None
        );
    }

    #[test]
    fn extract_empty_string_returns_none() {
        assert_eq!(extract_gif_id(""), None);
    }

    #[test]
    fn extract_watch_url_strips_trailing_slash() {
        assert_eq!(
            extract_gif_id("https://www.redgifs.com/watch/someId/"),
            Some("someId".to_string())
        );
    }

    #[test]
    fn extract_cdn_mobile_url_strips_suffix() {
        assert_eq!(
            extract_gif_id("https://thumbs2.redgifs.com/SomeId-mobile.mp4"),
            Some("SomeId".to_string())
        );
    }
}
