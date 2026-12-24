use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::fs;
use tokio::io::AsyncWriteExt;

use super::resolver::extension_from_url;
use crate::error::{Error, Result};
use crate::post::Post;

/// Maximum file size we are willing to download (500 MiB).
const MAX_FILE_SIZE: u64 = 500 * 1024 * 1024;

/// Total attempts per file for transient errors.
const MAX_ATTEMPTS: u32 = 3;

// ── Direct download ───────────────────────────────────────────────────────────

/// Download `url` to `path`, retrying transient errors.
///
/// The data goes to a temp file first, so `path` only ever holds a complete file.
pub async fn download_direct(http_client: &reqwest::Client, url: &str, path: &Path) -> Result<()> {
    create_parent_dir(path).await?;
    let tmp = temp_path(path);

    let result = match fetch_with_retry(http_client, url, &tmp).await {
        Ok(()) => fs::rename(&tmp, path).await.map_err(Error::from),
        Err(e) => Err(e),
    };
    if result.is_err() {
        let _ = fs::remove_file(&tmp).await;
    }
    result
}

/// Download numbered files (`1.jpg`, `2.png`, ...) into `dir`.
///
/// Files that already exist are kept, so a retry only fetches what is missing.
/// Permanently unavailable files are skipped. If any file failed for another
/// reason, returns that error after trying the rest.
pub async fn download_numbered(
    http_client: &reqwest::Client,
    dir: &Path,
    files: impl IntoIterator<Item = (usize, String, String)>,
) -> Result<u32> {
    let mut count = 0;
    let mut retryable = None;

    for (number, url, extension) in files {
        let path = dir.join(format!("{}.{}", number, extension));
        if fs::try_exists(&path).await? {
            count += 1;
            continue;
        }
        match download_direct(http_client, &url, &path).await {
            Ok(()) => count += 1,
            Err(e) => {
                tracing::warn!("Failed to download {}: {}", path.display(), e);
                if !matches!(e, Error::Permanent(_)) {
                    retryable = Some(e);
                }
            }
        }
    }

    match retryable {
        Some(e) => Err(e),
        None => Ok(count),
    }
}

async fn create_parent_dir(path: &Path) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).await?;
    }
    Ok(())
}

/// A temp path next to `path`, unique among the concurrent downloads.
fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut name = OsString::from(path);
    name.push(format!(".{}.part", COUNTER.fetch_add(1, Ordering::Relaxed)));
    PathBuf::from(name)
}

async fn fetch_with_retry(http_client: &reqwest::Client, url: &str, path: &Path) -> Result<()> {
    let mut attempt = 1;
    loop {
        match fetch(http_client, url, path).await {
            Err(e @ (Error::Http(_) | Error::Other(_))) if attempt < MAX_ATTEMPTS => {
                tracing::warn!(
                    "Transient error on download attempt {}/{} for {}: {}",
                    attempt,
                    MAX_ATTEMPTS,
                    url,
                    e
                );
                tokio::time::sleep(Duration::from_secs(attempt.into())).await;
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// Single attempt at streaming a URL to a file.
async fn fetch(http_client: &reqwest::Client, url: &str, path: &Path) -> Result<()> {
    let response = http_client.get(url).send().await.map_err(|e| {
        if e.is_builder() || e.is_redirect() {
            Error::Permanent(format!("Cannot request {}: {}", url, e))
        } else {
            Error::Http(e)
        }
    })?;
    check_status(&response, url)?;

    let too_large = || {
        Error::Permanent(format!(
            "File exceeds the limit of {} bytes: {}",
            MAX_FILE_SIZE, url
        ))
    };
    if response.content_length() > Some(MAX_FILE_SIZE) {
        return Err(too_large());
    }

    let mut file = fs::File::create(path).await?;
    let mut stream = response.bytes_stream();
    let mut bytes_written: u64 = 0;

    while let Some(chunk) = stream.next().await {
        let bytes = chunk?;
        bytes_written += bytes.len() as u64;
        // Guard against servers that omit Content-Length
        if bytes_written > MAX_FILE_SIZE {
            return Err(too_large());
        }
        file.write_all(&bytes).await?;
    }
    file.flush().await?;

    if bytes_written == 0 {
        return Err(Error::Other(format!(
            "Empty response body (0 bytes) for {}",
            url
        )));
    }
    Ok(())
}

/// Turn an HTTP error status into a permanent or a retryable error.
pub fn check_status(response: &reqwest::Response, url: &str) -> Result<()> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let message = format!("HTTP {} for {}", status, url);
    match status.as_u16() {
        400 | 403 | 404 | 410 | 451 => Err(Error::Permanent(message)),
        _ => Err(Error::Other(message)),
    }
}

// ── Reddit video ──────────────────────────────────────────────────────────────

/// Download a Reddit video.
///
/// Reddit serves audio as a separate stream. The first of `audio_urls` that
/// exists is merged in with ffmpeg; without audio or ffmpeg the result is
/// video-only.
pub async fn download_reddit_video(
    http_client: &reqwest::Client,
    video_url: &str,
    audio_urls: &[String],
    path: &Path,
) -> Result<()> {
    if audio_urls.is_empty() || !has_ffmpeg().await {
        return download_direct(http_client, video_url, path).await;
    }

    create_parent_dir(path).await?;
    let video = temp_path(path);
    let audio = temp_path(path);
    let merged = temp_path(path);

    let result = async {
        fetch_with_retry(http_client, video_url, &video).await?;

        let has_audio = fetch_first_available(http_client, audio_urls, &audio).await?;
        let source = if has_audio && merge_streams(&video, &audio, &merged).await? {
            &merged
        } else {
            tracing::warn!("Saving video without audio: {}", path.display());
            &video
        };
        fs::rename(source, path).await?;
        Ok(())
    }
    .await;

    for tmp in [&video, &audio, &merged] {
        let _ = fs::remove_file(tmp).await;
    }
    result
}

/// Fetch the first URL that exists. Returns false if none do.
async fn fetch_first_available(
    http_client: &reqwest::Client,
    urls: &[String],
    path: &Path,
) -> Result<bool> {
    for url in urls {
        match fetch_with_retry(http_client, url, path).await {
            Ok(()) => return Ok(true),
            Err(Error::Permanent(_)) => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(false)
}

/// Merge video and audio without re-encoding. Returns false if ffmpeg failed.
async fn merge_streams(video: &Path, audio: &Path, output: &Path) -> Result<bool> {
    let status = tokio::process::Command::new("ffmpeg")
        .args(["-nostdin", "-loglevel", "error", "-y", "-i"])
        .arg(video)
        .arg("-i")
        .arg(audio)
        // The temp name has no .mp4 extension, so the format must be explicit.
        .args(["-c", "copy", "-f", "mp4"])
        .arg(output)
        .status()
        .await?;
    Ok(status.success())
}

/// Return `true` if `ffmpeg` is available on `$PATH`. Probed once per run.
async fn has_ffmpeg() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    if let Some(available) = AVAILABLE.get() {
        return *available;
    }

    let available = tokio::process::Command::new("ffmpeg")
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await
        .is_ok_and(|status| status.success());
    if AVAILABLE.set(available).is_ok() && !available {
        tracing::warn!("ffmpeg not found; Reddit videos will be saved without audio");
    }
    available
}

// ── Reddit gallery ────────────────────────────────────────────────────────────

/// Download every image in a Reddit gallery, numbered in gallery order.
pub async fn download_gallery(
    http_client: &reqwest::Client,
    post: &Post,
    gallery_dir: &Path,
) -> Result<u32> {
    download_numbered(http_client, gallery_dir, gallery_files(post)).await
}

/// List the (number, url, extension) of each usable gallery item.
fn gallery_files(post: &Post) -> Vec<(usize, String, String)> {
    let (Some(gallery), Some(metadata)) = (&post.gallery_data, &post.media_metadata) else {
        tracing::warn!("Gallery post {} has no gallery data", post.id);
        return Vec::new();
    };

    let mut files = Vec::new();
    for (index, item) in gallery.items.iter().enumerate() {
        let source = metadata
            .get(&item.media_id)
            .filter(|meta| meta.status.is_empty() || meta.status == "valid")
            .and_then(|meta| Some((meta, meta.s.as_ref()?)));
        let Some((meta, source)) = source else {
            tracing::warn!(
                "Gallery item {} of post {} is not available",
                item.media_id,
                post.id
            );
            continue;
        };

        // Prefer the mp4 for animated images. Its URL path and the item's MIME
        // type both still say "gif", so the extension must be set here.
        let (url, extension) = if let Some(mp4) = &source.mp4 {
            (mp4, "mp4".to_string())
        } else if let Some(url) = source.u.as_ref().or(source.gif.as_ref()) {
            let extension = ext_from_mime(&meta.m)
                .map(str::to_string)
                .or_else(|| extension_from_url(url))
                .unwrap_or_else(|| "jpg".to_string());
            (url, extension)
        } else {
            tracing::warn!("Gallery item {} has no usable URL", item.media_id);
            continue;
        };

        files.push((index + 1, url.replace("&amp;", "&"), extension));
    }
    files
}

/// Map a MIME type string to a file extension.
pub fn ext_from_mime(mime: &str) -> Option<&'static str> {
    match mime {
        "image/jpeg" | "image/jpg" => Some("jpg"),
        "image/png" => Some("png"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        "video/mp4" => Some("mp4"),
        _ => None,
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;
    use tokio::net::TcpListener;

    /// Serve one canned response per connection, in order. Returns the base URL.
    async fn serve(responses: Vec<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        tokio::spawn(async move {
            for response in responses {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0; 4096];
                let _ = socket.read(&mut request).await.unwrap();
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        url
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    fn file_names(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    const OK: &str = "HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ndata";
    const TRUNCATED: &str = "HTTP/1.1 200 OK\r\nContent-Length: 9\r\nConnection: close\r\n\r\ndata";
    const NOT_FOUND: &str =
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

    #[tokio::test]
    async fn download_retries_a_truncated_response() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        let url = serve(vec![TRUNCATED, OK]).await;

        download_direct(&client(), &url, &path).await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "data");
        assert_eq!(file_names(dir.path()), ["a.jpg"]);
    }

    #[tokio::test]
    async fn download_leaves_no_file_when_every_attempt_fails() {
        let dir = tempfile::tempdir().unwrap();
        let url = serve(vec![TRUNCATED; MAX_ATTEMPTS as usize]).await;

        let result = download_direct(&client(), &url, &dir.path().join("a.jpg")).await;
        assert!(matches!(result, Err(Error::Http(_))));
        assert!(file_names(dir.path()).is_empty());
    }

    #[tokio::test]
    async fn download_reports_404_as_permanent_without_retry() {
        let dir = tempfile::tempdir().unwrap();
        let url = serve(vec![NOT_FOUND]).await;

        let result = download_direct(&client(), &url, &dir.path().join("a.jpg")).await;
        assert!(matches!(result, Err(Error::Permanent(_))));
    }

    #[tokio::test]
    async fn numbered_download_keeps_existing_and_skips_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("1.jpg"), "old").unwrap();
        let url = serve(vec![NOT_FOUND, OK]).await;

        let files = (1..=3).map(|n| (n, url.clone(), "jpg".to_string()));
        let count = download_numbered(&client(), dir.path(), files)
            .await
            .unwrap();
        assert_eq!(count, 2);
        let mut names = file_names(dir.path());
        names.sort();
        assert_eq!(names, ["1.jpg", "3.jpg"]);
    }

    #[test]
    fn gallery_files_use_mp4_extension_for_animated_items() {
        let post: Post = serde_json::from_value(serde_json::json!({
            "id": "g", "name": "t3_g", "title": "T", "permalink": "/", "created_utc": 0.0,
            "gallery_data": {"items": [{"media_id": "a"}, {"media_id": "gone"}, {"media_id": "b"}]},
            "media_metadata": {
                "a": {"status": "valid", "m": "image/gif", "s": {
                    "gif": "https://i.redd.it/a.gif",
                    "mp4": "https://preview.redd.it/a.gif?format=mp4&amp;s=1"
                }},
                "b": {"status": "valid", "m": "image/png", "s": {"u": "https://i.redd.it/b.png"}}
            }
        }))
        .unwrap();

        assert_eq!(
            gallery_files(&post),
            [
                (
                    1,
                    "https://preview.redd.it/a.gif?format=mp4&s=1".to_string(),
                    "mp4".to_string()
                ),
                (3, "https://i.redd.it/b.png".to_string(), "png".to_string()),
            ]
        );
    }
}
