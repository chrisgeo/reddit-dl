pub mod imgur;
pub mod media;
pub mod redgifs;
pub mod resolver;
pub mod text;

use crate::api::RedditClient;
use crate::config::DownloadConfig;
use crate::error::{Error, Result};
use crate::post::Post;
use crate::storage::filesystem::OutputManager;
use crate::storage::metadata::write_metadata;
use redgifs::RedGifsClient;
use resolver::MediaType;

pub struct Downloader<'a> {
    pub reddit: &'a RedditClient,
    pub http: reqwest::Client,
    pub redgifs: RedGifsClient,
    pub output: &'a OutputManager,
    pub config: &'a DownloadConfig,
}

impl Downloader<'_> {
    /// Download all media associated with `post` and write optional sidecars.
    ///
    /// `stem` is the file name without extension and must be unique in the source.
    ///
    /// Returns the number of files saved (not counting the metadata sidecar).
    /// Media that is permanently unavailable counts as zero files; an error
    /// means the post is worth trying again on a later sync.
    pub async fn download_post(
        &self,
        post: &Post,
        source_type: &str,
        source_name: &str,
        stem: &str,
    ) -> Result<u32> {
        self.output.ensure_source_dir(source_type, source_name)?;

        let file_count = match self
            .download_media(post, source_type, source_name, stem)
            .await
        {
            Err(Error::Permanent(reason)) => {
                tracing::warn!("Media of post {} is unavailable: {}", post.id, reason);
                0
            }
            result => result?,
        };

        if self.config.include_metadata {
            let path = self
                .output
                .post_path(source_type, source_name, stem, "json");
            write_metadata(&path, &post.to_metadata())?;
        }

        Ok(file_count)
    }

    async fn download_media(
        &self,
        post: &Post,
        source_type: &str,
        source_name: &str,
        stem: &str,
    ) -> Result<u32> {
        let post_path = |extension: &str| {
            self.output
                .post_path(source_type, source_name, stem, extension)
        };
        let gallery_dir = || self.output.gallery_dir(source_type, source_name, &post.id);

        match resolver::resolve_media_type(post) {
            MediaType::SelfPost => {
                text::save_self_post(post, &post_path("md"))?;
                if !self.config.include_comments {
                    return Ok(1);
                }
                text::save_comments(self.reddit, post, &post_path("comments.json")).await?;
                Ok(2)
            }

            MediaType::DirectImage { url, extension } => {
                media::download_direct(&self.http, &url, &post_path(&extension)).await?;
                Ok(1)
            }

            MediaType::RedditVideo {
                video_url,
                audio_urls,
            } => {
                media::download_reddit_video(
                    &self.http,
                    &video_url,
                    &audio_urls,
                    &post_path("mp4"),
                )
                .await?;
                Ok(1)
            }

            MediaType::RedditGallery => {
                media::download_gallery(&self.http, post, &gallery_dir()).await
            }

            MediaType::ImgurSingle { url } => {
                let (url, extension) = imgur::resolve_single_url(&url);
                media::download_direct(&self.http, &url, &post_path(&extension)).await?;
                Ok(1)
            }

            MediaType::ImgurAlbum { url } => match &self.config.imgur_client_id {
                Some(client_id) => {
                    imgur::download_album(&self.http, &url, &gallery_dir(), client_id).await
                }
                None => {
                    tracing::warn!(
                        "Imgur album skipped (no imgur_client_id in config): post {}, url: {}",
                        post.id,
                        url
                    );
                    Ok(0)
                }
            },

            MediaType::RedGifs { url } => {
                let media_url = self.redgifs.resolve_url(&url).await?;
                // RedGifs also hosts still images, so the extension can vary.
                let extension =
                    resolver::extension_from_url(&media_url).unwrap_or_else(|| "mp4".to_string());
                media::download_direct(&self.http, &media_url, &post_path(&extension)).await?;
                Ok(1)
            }

            MediaType::ExternalLink { url } => {
                tracing::debug!(
                    "Post {} is an external link ({}); skipping media download",
                    post.id,
                    url
                );
                Ok(0)
            }

            MediaType::NoMedia => {
                tracing::debug!("Post {} has no media URL; skipping", post.id);
                Ok(0)
            }
        }
    }
}
