//! Local copies of catalog cover images.
//!
//! Cover URLs come from the catalog response, so they are treated as
//! untrusted: only allow-listed image hosts are fetched, the body is capped,
//! and the bytes must be a JPEG, PNG or WebP image before the file is kept.

use super::{error::snippet, AudibleError};
use std::path::{Path, PathBuf};

/// Hosts Amazon serves product images from. A host matches when it equals an
/// entry or ends with `.` + entry.
pub const DEFAULT_COVER_HOSTS: &[&str] = &[
    "media-amazon.com",
    "images-amazon.com",
    "ssl-images-amazon.com",
];

/// Largest cover accepted (Audible's largest renditions are well under this).
pub const MAX_COVER_BYTES: usize = 8 * 1024 * 1024;

pub fn host_allowed(url: &url::Url, allowed: &[String]) -> bool {
    if !matches!(url.scheme(), "https" | "http") {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    allowed
        .iter()
        .any(|a| host == *a || host.ends_with(&format!(".{a}")))
}

/// File extension for recognised image bytes.
pub fn image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// Only plain alphanumeric ASINs become file names.
pub fn safe_asin(asin: &str) -> bool {
    !asin.is_empty() && asin.len() <= 20 && asin.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Downloads one cover to `{dir}/{stem}.{ext}` and returns the path.
/// Writes to a temporary name first, so a failed download leaves nothing behind.
pub async fn fetch(
    http: &reqwest::Client,
    url: &str,
    allowed_hosts: &[String],
    dir: &Path,
    stem: &str,
) -> Result<PathBuf, AudibleError> {
    let parsed = url::Url::parse(url)
        .map_err(|_| AudibleError::Protocol("cover URL is not valid".into()))?;
    if !host_allowed(&parsed, allowed_hosts) {
        return Err(AudibleError::Protocol(format!(
            "cover host not allowed: {}",
            parsed.host_str().unwrap_or("?")
        )));
    }
    let mut resp = http.get(parsed).send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(super::device::status_error(status.as_u16(), None, ""));
    }
    if resp
        .content_length()
        .is_some_and(|n| n as usize > MAX_COVER_BYTES)
    {
        return Err(AudibleError::Protocol("cover image is too large".into()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if body.len() + chunk.len() > MAX_COVER_BYTES {
            return Err(AudibleError::Protocol("cover image is too large".into()));
        }
        body.extend_from_slice(&chunk);
    }
    let ext = image_ext(&body).ok_or_else(|| {
        AudibleError::Protocol(format!(
            "cover is not a JPEG, PNG or WebP image ({})",
            snippet(&String::from_utf8_lossy(&body[..body.len().min(40)]))
        ))
    })?;

    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| AudibleError::Protocol(format!("cannot create cover folder: {e}")))?;
    let dest = dir.join(format!("{stem}.{ext}"));
    let tmp = dir.join(format!("{stem}.{ext}.part"));
    let write = async {
        tokio::fs::write(&tmp, &body).await?;
        tokio::fs::rename(&tmp, &dest).await
    };
    if let Err(e) = write.await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(AudibleError::Protocol(format!("cannot save cover: {e}")));
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Vec<String> {
        DEFAULT_COVER_HOSTS
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    }

    #[test]
    fn host_allow_list() {
        let ok = |u: &str| host_allowed(&url::Url::parse(u).unwrap(), &hosts());
        assert!(ok("https://m.media-amazon.com/images/I/x.jpg"));
        assert!(ok("https://media-amazon.com/x.jpg"));
        assert!(!ok("https://evilmedia-amazon.com/x.jpg"));
        assert!(!ok("https://media-amazon.com.evil.example/x.jpg"));
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("https://127.0.0.1/x.jpg"));
    }

    #[test]
    fn recognises_images_only() {
        assert_eq!(image_ext(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_ext(b"\x89PNG\r\n\x1a\n...."), Some("png"));
        assert_eq!(image_ext(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_ext(b"<html>"), None);
        assert_eq!(image_ext(b""), None);
    }

    #[test]
    fn asin_file_names() {
        assert!(safe_asin("B0TEST0001"));
        assert!(!safe_asin("../etc"));
        assert!(!safe_asin(""));
    }
}
