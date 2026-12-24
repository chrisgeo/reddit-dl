use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::Deserialize;

use crate::config::AuthConfig;
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct AuthToken {
    pub access_token: String,
    pub expires_at: DateTime<Utc>,
}

impl AuthToken {
    pub fn is_expired(&self) -> bool {
        // Consider expired 60 seconds early to avoid edge cases
        Utc::now() >= self.expires_at - chrono::Duration::seconds(60)
    }
}

#[derive(Deserialize, Default)]
struct TokenResponse {
    access_token: Option<String>,
    #[serde(default)]
    expires_in: u32,
    // Reddit sends either a string ("invalid_grant") or a number (401) here.
    error: Option<serde_json::Value>,
}

pub async fn authenticate(client: &reqwest::Client, config: &AuthConfig) -> Result<AuthToken> {
    let response = client
        .post("https://www.reddit.com/api/v1/access_token")
        .basic_auth(&config.client_id, Some(&config.client_secret))
        .form(&[
            ("grant_type", "password"),
            ("username", &config.username),
            ("password", &config.password),
        ])
        .send()
        .await?;

    let status = response.status();
    let body = response.bytes().await?;
    parse_token(status, &body)
}

fn parse_token(status: StatusCode, body: &[u8]) -> Result<AuthToken> {
    // Error pages are not always JSON, so fall back to reporting the status.
    let body: TokenResponse = serde_json::from_slice(body).unwrap_or_default();

    if let Some(err) = body.error {
        return Err(Error::Auth(format!("HTTP {}: {}", status, err)));
    }
    if !status.is_success() {
        return Err(Error::Auth(format!("HTTP {}", status)));
    }

    match body.access_token {
        Some(access_token) if !access_token.is_empty() => Ok(AuthToken {
            access_token,
            expires_at: Utc::now() + chrono::Duration::seconds(body.expires_in.into()),
        }),
        _ => Err(Error::Auth("No access token in response".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_token() {
        let body = br#"{"access_token": "abc", "expires_in": 3600}"#;
        let token = parse_token(StatusCode::OK, body).unwrap();
        assert_eq!(token.access_token, "abc");
        assert!(!token.is_expired());
    }

    #[test]
    fn reports_error_bodies_without_a_token_as_auth_errors() {
        for (status, body) in [
            (StatusCode::OK, r#"{"error": "invalid_grant"}"#),
            (
                StatusCode::UNAUTHORIZED,
                r#"{"message": "Unauthorized", "error": 401}"#,
            ),
            (StatusCode::BAD_GATEWAY, "<html></html>"),
            (StatusCode::OK, "{}"),
        ] {
            let result = parse_token(status, body.as_bytes());
            assert!(matches!(result, Err(Error::Auth(_))), "{body}");
        }
    }
}
