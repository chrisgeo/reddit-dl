use std::path::Path;

use serde::Deserialize;

use super::media::{self, ext_from_mime};
use super::resolver::{extension_from_url, IMAGE_EXTENSIONS};
use crate::error::{Error, Result};

#[derive(Debug, Deserialize)]
struct ImgurResponse<T> {
    data: T,
}

#[derive(Debug, Deserialize)]
struct ImgurImage {
    link: String,
    #[serde(default)]
    mp4: Option<String>,
    #[serde(rename = "type")]
    #[serde(default)]
    mime_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ImgurAlbum {
    images: Vec<ImgurImage>,
}

/// Download all images in an Imgur album.
/// Requires client_id for the Imgur API.
/// Returns the number of files downloaded.
pub async fn download_album(
    http_client: &reqwest::Client,
    url: &str,
    album_dir: &Path,
    client_id: &str,
) -> Result<u32> {
    let album_hash = extract_album_hash(url)
        .ok_or_else(|| Error::Permanent(format!("Could not extract album hash from: {}", url)))?;

    let api_url = format!("https://api.imgur.com/3/album/{}", album_hash);
    let resp = http_client
        .get(&api_url)
        .header("Authorization", format!("Client-ID {}", client_id))
        .send()
        .await?;
    // 403 means the client ID was rejected, which the user can fix.
    if resp.status().as_u16() == 403 {
        return Err(Error::Auth(
            "Imgur rejected the request; check imgur_client_id".to_string(),
        ));
    }
    media::check_status(&resp, &api_url)?;
    let album: ImgurResponse<ImgurAlbum> = resp.json().await?;

    let files = album.data.images.iter().enumerate().map(|(i, image)| {
        // Prefer mp4 for animated content, otherwise use the link
        let url = image.mp4.as_ref().unwrap_or(&image.link).clone();
        (i + 1, url, extension_for_image(image))
    });
    media::download_numbered(http_client, album_dir, files).await
}

/// Extract the album hash from an Imgur URL.
/// Handles: imgur.com/a/HASH, imgur.com/gallery/HASH, imgur.com/gallery/some-title-HASH
fn extract_album_hash(url: &str) -> Option<String> {
    let url = url.split(['?', '#']).next()?;
    let (_, rest) = url
        .split_once("/a/")
        .or_else(|| url.split_once("/gallery/"))?;
    let hash = rest.split('/').next()?.rsplit('-').next()?;
    (!hash.is_empty()).then(|| hash.to_string())
}

/// Resolve a single Imgur URL to a direct download URL + extension.
/// Handles imgur.com/HASH → i.imgur.com/HASH.jpg and .gifv → .mp4.
pub fn resolve_single_url(url: &str) -> (String, String) {
    if let Some(ext) = extension_from_url(url) {
        if ext == "gifv" {
            return (url.replace(".gifv", ".mp4"), "mp4".to_string());
        }
        if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            return (url.to_string(), ext);
        }
    }

    let page = url.split(['?', '#']).next().unwrap_or(url);
    let hash = page.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    (
        format!("https://i.imgur.com/{}.jpg", hash),
        "jpg".to_string(),
    )
}

/// Determine file extension for an Imgur image from its metadata.
fn extension_for_image(image: &ImgurImage) -> String {
    if image.mp4.is_some() {
        return "mp4".to_string();
    }
    image
        .mime_type
        .as_deref()
        .and_then(ext_from_mime)
        .map(str::to_string)
        .or_else(|| extension_from_url(&image.link))
        .unwrap_or_else(|| "jpg".to_string())
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── extract_album_hash ────────────────────────────────────────────────────

    #[test]
    fn extract_album_hash_slash_a() {
        let hash = extract_album_hash("https://imgur.com/a/AbCdEfG");
        assert_eq!(hash, Some("AbCdEfG".to_string()));
    }

    #[test]
    fn extract_album_hash_gallery() {
        let hash = extract_album_hash("https://imgur.com/gallery/XyZ1234");
        assert_eq!(hash, Some("XyZ1234".to_string()));
    }

    #[test]
    fn extract_album_hash_with_query_params() {
        let hash = extract_album_hash("https://imgur.com/a/AbCdEfG?foo=bar&baz=qux");
        assert_eq!(hash, Some("AbCdEfG".to_string()));
    }

    #[test]
    fn extract_album_hash_with_fragment() {
        let hash = extract_album_hash("https://imgur.com/a/AbCdEfG#image1");
        assert_eq!(hash, Some("AbCdEfG".to_string()));
    }

    #[test]
    fn extract_album_hash_trailing_slash() {
        let hash = extract_album_hash("https://imgur.com/a/AbCdEfG/");
        assert_eq!(hash, Some("AbCdEfG".to_string()));
    }

    #[test]
    fn extract_album_hash_not_an_album() {
        let hash = extract_album_hash("https://imgur.com/AbCdEfG");
        assert_eq!(hash, None);
    }

    #[test]
    fn extract_album_hash_empty_hash() {
        let hash = extract_album_hash("https://imgur.com/a/");
        assert_eq!(hash, None);
    }

    // ── resolve_single_url ────────────────────────────────────────────────────

    #[test]
    fn resolve_single_url_direct_jpeg() {
        let (url, ext) = resolve_single_url("https://i.imgur.com/AbCdEfG.jpg");
        assert_eq!(url, "https://i.imgur.com/AbCdEfG.jpg");
        assert_eq!(ext, "jpg");
    }

    #[test]
    fn resolve_single_url_direct_png() {
        let (url, ext) = resolve_single_url("https://i.imgur.com/AbCdEfG.png");
        assert_eq!(url, "https://i.imgur.com/AbCdEfG.png");
        assert_eq!(ext, "png");
    }

    #[test]
    fn resolve_single_url_gifv_converted_to_mp4() {
        let (url, ext) = resolve_single_url("https://i.imgur.com/AbCdEfG.gifv");
        assert_eq!(url, "https://i.imgur.com/AbCdEfG.mp4");
        assert_eq!(ext, "mp4");
    }

    #[test]
    fn resolve_single_url_direct_gif() {
        let (url, ext) = resolve_single_url("https://i.imgur.com/AbCdEfG.gif");
        assert_eq!(url, "https://i.imgur.com/AbCdEfG.gif");
        assert_eq!(ext, "gif");
    }

    #[test]
    fn resolve_single_url_hash_only_appends_jpg() {
        let (url, ext) = resolve_single_url("https://imgur.com/AbCdEfG");
        assert_eq!(url, "https://i.imgur.com/AbCdEfG.jpg");
        assert_eq!(ext, "jpg");
    }

    #[test]
    fn resolve_single_url_ignores_trailing_slash_query_and_fragment() {
        for url in [
            "https://imgur.com/AbCdEfG/",
            "https://imgur.com/AbCdEfG?ref=share",
            "https://imgur.com/AbCdEfG#0",
        ] {
            let (url, _ext) = resolve_single_url(url);
            assert_eq!(url, "https://i.imgur.com/AbCdEfG.jpg");
        }
    }

    #[test]
    fn extract_album_hash_with_title_slug() {
        let hash = extract_album_hash("https://imgur.com/gallery/some-album-title-XyZ1234");
        assert_eq!(hash, Some("XyZ1234".to_string()));
    }

    // ── extension_for_image ───────────────────────────────────────────────────

    fn make_image(link: &str, mp4: Option<&str>, mime_type: Option<&str>) -> ImgurImage {
        ImgurImage {
            link: link.to_string(),
            mp4: mp4.map(|s| s.to_string()),
            mime_type: mime_type.map(|s| s.to_string()),
        }
    }

    #[test]
    fn extension_for_image_mp4_field_wins() {
        let image = make_image(
            "https://i.imgur.com/x.gif",
            Some("https://i.imgur.com/x.mp4"),
            Some("image/gif"),
        );
        assert_eq!(extension_for_image(&image), "mp4");
    }

    #[test]
    fn extension_for_image_jpeg_mime() {
        let image = make_image("https://i.imgur.com/x.jpg", None, Some("image/jpeg"));
        assert_eq!(extension_for_image(&image), "jpg");
    }

    #[test]
    fn extension_for_image_png_mime() {
        let image = make_image("https://i.imgur.com/x.png", None, Some("image/png"));
        assert_eq!(extension_for_image(&image), "png");
    }

    #[test]
    fn extension_for_image_gif_mime() {
        let image = make_image("https://i.imgur.com/x.gif", None, Some("image/gif"));
        assert_eq!(extension_for_image(&image), "gif");
    }

    #[test]
    fn extension_for_image_webp_mime() {
        let image = make_image("https://i.imgur.com/x.webp", None, Some("image/webp"));
        assert_eq!(extension_for_image(&image), "webp");
    }

    #[test]
    fn extension_for_image_video_mp4_mime() {
        let image = make_image("https://i.imgur.com/x.mp4", None, Some("video/mp4"));
        assert_eq!(extension_for_image(&image), "mp4");
    }

    #[test]
    fn extension_for_image_falls_back_to_url_extension() {
        let image = make_image(
            "https://i.imgur.com/x.png",
            None,
            Some("application/octet-stream"),
        );
        assert_eq!(extension_for_image(&image), "png");
    }

    #[test]
    fn extension_for_image_no_mime_uses_url() {
        let image = make_image("https://i.imgur.com/x.jpg", None, None);
        assert_eq!(extension_for_image(&image), "jpg");
    }

    #[test]
    fn extension_for_image_unknown_defaults_jpg() {
        let image = make_image("https://i.imgur.com/x", None, None);
        assert_eq!(extension_for_image(&image), "jpg");
    }
}
