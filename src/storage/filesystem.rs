use crate::config::FileNaming;
use std::collections::HashSet;
use std::path::PathBuf;

pub struct OutputManager {
    base_dir: PathBuf,
    file_naming: FileNaming,
}

impl OutputManager {
    pub fn new(base_dir: PathBuf, file_naming: FileNaming) -> Self {
        Self {
            base_dir,
            file_naming,
        }
    }

    /// Ensure the source directory exists, e.g., {base}/friends/{username}/
    pub fn ensure_source_dir(
        &self,
        source_type: &str,
        source_name: &str,
    ) -> std::io::Result<PathBuf> {
        let dir = self.base_dir.join(source_type).join(source_name);
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    /// File name for a post, without extension.
    fn file_stem(&self, post_id: &str, title: &str) -> String {
        let title = sanitize_filename(title);
        match self.file_naming {
            _ if title.is_empty() => post_id.to_string(),
            FileNaming::Id => post_id.to_string(),
            FileNaming::Title => title,
            FileNaming::IdTitle => format!("{}-{}", post_id, title),
        }
    }

    /// Like `file_stem`, but adds the post ID if the name is in `taken`.
    /// Names are compared without case, as macOS and Windows do.
    pub fn unique_stem(&self, taken: &mut HashSet<String>, post_id: &str, title: &str) -> String {
        let stem = self.file_stem(post_id, title);
        if taken.insert(stem.to_lowercase()) {
            return stem;
        }
        let stem = format!("{}-{}", stem, post_id);
        taken.insert(stem.to_lowercase());
        stem
    }

    /// Compute the path of a post's file from its stem
    pub fn post_path(
        &self,
        source_type: &str,
        source_name: &str,
        stem: &str,
        extension: &str,
    ) -> PathBuf {
        self.base_dir
            .join(source_type)
            .join(source_name)
            .join(format!("{}.{}", stem, extension))
    }

    /// Get the path for a gallery subdirectory
    pub fn gallery_dir(&self, source_type: &str, source_name: &str, post_id: &str) -> PathBuf {
        self.base_dir
            .join(source_type)
            .join(source_name)
            .join(format!("{}_gallery", post_id))
    }

    /// Get the database path
    pub fn db_path(&self) -> PathBuf {
        self.base_dir.join("reddit-dl.db")
    }
}

/// Sanitize a string for use as a filename.
/// Replaces invalid chars with underscores and truncates to 100 chars.
/// Filesystems limit names to 255 bytes, so multi-byte titles are cut earlier.
fn sanitize_filename(name: &str) -> String {
    const MAX_BYTES: usize = 180;
    let mut bytes = 0;
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim()
        .chars()
        .take(100)
        .take_while(|c| {
            bytes += c.len_utf8();
            bytes <= MAX_BYTES
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FileNaming;
    use std::path::PathBuf;

    fn make_manager(naming: FileNaming) -> OutputManager {
        OutputManager::new(PathBuf::from("/tmp/reddit-archive"), naming)
    }

    // --- sanitize_filename ---

    #[test]
    fn sanitize_keeps_alphanumeric_and_allowed_chars() {
        assert_eq!(sanitize_filename("hello-world_123"), "hello-world_123");
    }

    #[test]
    fn sanitize_replaces_slash_and_special_chars() {
        let result = sanitize_filename("foo/bar:baz?qux");
        assert_eq!(result, "foo_bar_baz_qux");
    }

    #[test]
    fn sanitize_trims_leading_and_trailing_spaces() {
        assert_eq!(sanitize_filename("  hello  "), "hello");
    }

    #[test]
    fn sanitize_truncates_to_100_chars() {
        let long = "a".repeat(200);
        let result = sanitize_filename(&long);
        assert_eq!(result.len(), 100);
    }

    #[test]
    fn sanitize_limits_multibyte_titles_by_bytes() {
        let result = sanitize_filename(&"漢".repeat(200));
        assert_eq!(result, "漢".repeat(60));
    }

    #[test]
    fn post_path_title_naming_falls_back_to_id_when_title_is_blank() {
        let mgr = make_manager(FileNaming::Title);
        let path = mgr.post_path("subreddit", "rust", &mgr.file_stem("abc123", "  "), "png");
        assert_eq!(
            path,
            PathBuf::from("/tmp/reddit-archive/subreddit/rust/abc123.png")
        );
    }

    #[test]
    fn sanitize_empty_string_returns_empty() {
        assert_eq!(sanitize_filename(""), "");
    }

    // --- post_path ---

    #[test]
    fn post_path_id_naming_uses_id() {
        let mgr = make_manager(FileNaming::Id);
        let path = mgr.post_path(
            "subreddit",
            "rust",
            &mgr.file_stem("abc123", "Cool Post!"),
            "jpg",
        );
        assert_eq!(
            path,
            PathBuf::from("/tmp/reddit-archive/subreddit/rust/abc123.jpg")
        );
    }

    #[test]
    fn post_path_title_naming_uses_sanitized_title() {
        let mgr = make_manager(FileNaming::Title);
        let path = mgr.post_path(
            "subreddit",
            "rust",
            &mgr.file_stem("abc123", "Cool Post!"),
            "jpg",
        );
        assert_eq!(
            path,
            PathBuf::from("/tmp/reddit-archive/subreddit/rust/Cool Post_.jpg")
        );
    }

    #[test]
    fn post_path_id_title_naming_combines_both() {
        let mgr = make_manager(FileNaming::IdTitle);
        let path = mgr.post_path(
            "subreddit",
            "rust",
            &mgr.file_stem("abc123", "Great article"),
            "mp4",
        );
        assert_eq!(
            path,
            PathBuf::from("/tmp/reddit-archive/subreddit/rust/abc123-Great article.mp4")
        );
    }

    #[test]
    fn post_path_id_title_falls_back_to_id_when_title_is_empty() {
        let mgr = make_manager(FileNaming::IdTitle);
        let path = mgr.post_path("subreddit", "rust", &mgr.file_stem("abc123", ""), "gif");
        assert_eq!(
            path,
            PathBuf::from("/tmp/reddit-archive/subreddit/rust/abc123.gif")
        );
    }

    // --- unique_stem ---

    #[test]
    fn unique_stem_adds_id_when_title_is_taken() {
        let mgr = make_manager(FileNaming::Title);
        let mut taken = HashSet::new();
        assert_eq!(mgr.unique_stem(&mut taken, "a1", "My cat"), "My cat");
        assert_eq!(mgr.unique_stem(&mut taken, "b2", "My cat"), "My cat-b2");
        assert_eq!(mgr.unique_stem(&mut taken, "c3", "MY CAT"), "MY CAT-c3");
    }

    // --- ensure_source_dir ---

    #[test]
    fn ensure_source_dir_creates_directory_and_returns_path() {
        let tmp = tempfile::tempdir().expect("failed to create temp dir");
        let mgr = OutputManager::new(tmp.path().to_path_buf(), FileNaming::Id);
        let result = mgr.ensure_source_dir("friends", "alice");
        assert!(result.is_ok());
        let dir = result.unwrap();
        assert!(dir.exists());
        assert!(dir.is_dir());
        assert_eq!(dir, tmp.path().join("friends").join("alice"));
    }

    #[test]
    fn ensure_source_dir_is_idempotent() {
        let tmp = tempfile::tempdir().expect("failed to create temp dir");
        let mgr = OutputManager::new(tmp.path().to_path_buf(), FileNaming::Id);
        // Call twice — should not error
        mgr.ensure_source_dir("subreddit", "pics").unwrap();
        let result = mgr.ensure_source_dir("subreddit", "pics");
        assert!(result.is_ok());
    }
}
