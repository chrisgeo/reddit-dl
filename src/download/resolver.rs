use crate::post::Post;

/// The kind of media a post contains, used to dispatch to the right downloader.
#[derive(Debug)]
pub enum MediaType {
    DirectImage {
        url: String,
        extension: String,
    },
    RedditVideo {
        video_url: String,
        /// Possible locations of the audio track, in order of preference.
        audio_urls: Vec<String>,
    },
    RedditGallery,
    ImgurSingle {
        url: String,
    },
    ImgurAlbum {
        url: String,
    },
    SelfPost,
    RedGifs {
        url: String,
    },
    ExternalLink {
        url: String,
    },
    NoMedia,
}

/// Image file extensions we recognise as direct downloads.
pub const IMAGE_EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "gif", "webp", "mp4", "gifv"];

/// Inspect a post and decide what kind of download is needed.
pub fn resolve_media_type(post: &Post) -> MediaType {
    // 1. Self-post (text post)
    if post.is_self {
        return MediaType::SelfPost;
    }

    let url = match &post.url {
        Some(u) => u.clone(),
        None => return MediaType::NoMedia,
    };

    // Guard against malformed URLs (e.g. missing scheme) — don't panic, just
    // treat them as NoMedia so the rest of the pipeline is unaffected.
    if !url.starts_with("http://") && !url.starts_with("https://") {
        tracing::debug!(
            "Post {} has malformed URL (no http scheme): {}",
            post.id,
            url
        );
        return MediaType::NoMedia;
    }

    // Strip URL fragment (#...) for all subsequent matching; the cleaned URL is
    // used for comparisons but we preserve the original for the download so that
    // servers that need query params still receive them.
    let url_for_matching: &str = url.split('#').next().unwrap_or(&url);

    // 2. Reddit gallery
    if post.is_gallery.unwrap_or(false) {
        return MediaType::RedditGallery;
    }

    // 3. Reddit-hosted video
    if post.is_video {
        if let Some(media) = &post.media {
            if let Some(rv) = &media.reddit_video {
                let is_silent = rv.is_gif || rv.has_audio == Some(false);
                return MediaType::RedditVideo {
                    video_url: rv.fallback_url.clone(),
                    audio_urls: if is_silent {
                        Vec::new()
                    } else {
                        audio_url_candidates(&rv.fallback_url)
                    },
                };
            }
        }
        // is_video but no media.reddit_video — fall through to URL checks
    }

    // 4a. preview.redd.it — image preview URLs, treat as direct images
    if url_for_matching.contains("preview.redd.it") {
        let ext = extension_from_url(url_for_matching).unwrap_or_else(|| "jpg".to_string());
        return MediaType::DirectImage {
            url,
            extension: ext,
        };
    }

    // 4b. i.redd.it direct image/video
    if url_for_matching.contains("i.redd.it") {
        let ext = extension_from_url(url_for_matching).unwrap_or_else(|| "jpg".to_string());
        return MediaType::DirectImage {
            url,
            extension: ext,
        };
    }

    // 5. Imgur album / gallery
    if url_for_matching.contains("imgur.com/a/") || url_for_matching.contains("imgur.com/gallery/")
    {
        return MediaType::ImgurAlbum { url };
    }

    // 6. Imgur single image (i.imgur.com or imgur.com/<hash>)
    if url_for_matching.contains("i.imgur.com") || is_imgur_single(url_for_matching) {
        return MediaType::ImgurSingle { url };
    }

    // 7. RedGifs video
    if url_for_matching.contains("redgifs.com") {
        return MediaType::RedGifs { url };
    }

    // 8. Any URL whose path ends with a known image/video extension
    // Use url_for_matching so query params / fragments don't confuse extension detection,
    // but pass the original url to DirectImage so query params are preserved for the download.
    if let Some(ext) = extension_from_url(url_for_matching) {
        if IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            return MediaType::DirectImage {
                url,
                extension: ext,
            };
        }
    }

    // 9. Everything else is an external link we can't directly download
    MediaType::ExternalLink { url }
}

// ── helpers ──────────────────────────────────────────────────────────────────

/// Extract the file extension from a URL path, lowercased, without the dot.
/// Strips query strings before looking at the path component.
pub fn extension_from_url(url: &str) -> Option<String> {
    // Strip query / fragment
    let path_part = url.split('?').next().unwrap_or(url);
    let path_part = path_part.split('#').next().unwrap_or(path_part);
    let last_segment = path_part.rsplit('/').next().unwrap_or(path_part);
    if let Some(dot_pos) = last_segment.rfind('.') {
        let ext = last_segment[dot_pos + 1..].to_lowercase();
        if !ext.is_empty() {
            return Some(ext);
        }
    }
    None
}

/// List where the audio track of a Reddit video may be. It sits next to the
/// video stream, but Reddit has changed its name several times.
fn audio_url_candidates(video_url: &str) -> Vec<String> {
    const NAMES: [&str; 5] = [
        "CMAF_AUDIO_128.mp4",
        "CMAF_AUDIO_64.mp4",
        "DASH_AUDIO_128.mp4",
        "DASH_AUDIO_64.mp4",
        "DASH_audio.mp4",
    ];
    let without_query = video_url.split('?').next().unwrap_or(video_url);
    match without_query.rsplit_once('/') {
        Some((base, _)) => NAMES.map(|name| format!("{}/{}", base, name)).to_vec(),
        None => Vec::new(),
    }
}

/// Return true if the URL looks like an imgur single-image page:
/// e.g. https://imgur.com/AbCdEfG  (no /a/ or /gallery/ prefix)
fn is_imgur_single(url: &str) -> bool {
    if !url.contains("imgur.com") {
        return false;
    }
    // Must not be an album or gallery
    if url.contains("/a/") || url.contains("/gallery/") {
        return false;
    }
    // The path should have exactly one segment after the domain
    // e.g. https://imgur.com/AbCdEfG or https://imgur.com/AbCdEfG.jpg
    let after_domain = url
        .find("imgur.com/")
        .map(|i| &url[i + "imgur.com/".len()..]);
    if let Some(path) = after_domain {
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        return segments.len() == 1;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video_post(extra: serde_json::Value) -> Post {
        let mut video = serde_json::json!({
            "fallback_url": "https://v.redd.it/abc/DASH_720.mp4?source=fallback"
        });
        video
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        serde_json::from_value(serde_json::json!({
            "id": "v", "name": "t3_v", "title": "T", "permalink": "/", "created_utc": 0.0,
            "url": "https://v.redd.it/abc", "is_video": true,
            "media": {"reddit_video": video}
        }))
        .unwrap()
    }

    fn audio_urls(post: &Post) -> Vec<String> {
        match resolve_media_type(post) {
            MediaType::RedditVideo { audio_urls, .. } => audio_urls,
            other => panic!("expected a Reddit video, got {other:?}"),
        }
    }

    #[test]
    fn video_audio_candidates_replace_the_stream_name() {
        let urls = audio_urls(&video_post(serde_json::json!({})));
        assert!(urls.contains(&"https://v.redd.it/abc/DASH_AUDIO_128.mp4".to_string()));
        assert!(urls.contains(&"https://v.redd.it/abc/DASH_audio.mp4".to_string()));
    }

    #[test]
    fn silent_videos_have_no_audio_candidates() {
        assert!(audio_urls(&video_post(serde_json::json!({"is_gif": true}))).is_empty());
        assert!(audio_urls(&video_post(serde_json::json!({"has_audio": false}))).is_empty());
    }
}
