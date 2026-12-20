use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::ImageFormat;
use sha2::{Digest, Sha256};

use crate::model::ImageRef;

#[derive(Clone)]
enum ImageSource {
    Memory { bytes: Arc<[u8]>, mime: String },
    File { path: PathBuf, mime: String },
}

#[derive(Clone)]
pub struct ImageStore {
    entries: Arc<RwLock<HashMap<String, ImageSource>>>,
    /// The upload paths by image id's inverse: what the daemon pasted is a path.
    by_path: Arc<RwLock<HashMap<PathBuf, String>>>,
    upload_dir: PathBuf,
}

/// The largest upload the store saves; the daemon's body limit is the same.
pub const MAX_UPLOAD_BYTES: usize = 250 * 1024 * 1024;

impl ImageStore {
    pub fn new(upload_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&upload_dir);
        Self {
            entries: Arc::new(RwLock::new(HashMap::new())),
            by_path: Arc::new(RwLock::new(HashMap::new())),
            upload_dir,
        }
    }

    /// Register a base64-encoded image from a transcript and return a lightweight reference.
    pub fn register_base64(
        &self,
        mime_type: &str,
        data: &str,
        alt: Option<String>,
    ) -> Option<ImageRef> {
        let bytes = STANDARD.decode(data.trim()).ok()?;
        let id = hash_bytes(&bytes);
        let mime = normalize_mime(mime_type);
        self.entries.write().ok()?.insert(
            id.clone(),
            ImageSource::Memory {
                bytes: Arc::from(bytes),
                mime: mime.clone(),
            },
        );
        Some(ImageRef {
            url: format!("/v1/images/{id}"),
            id,
            mime_type: mime,
            alt,
        })
    }

    /// Register an existing local image file referenced in a transcript (e.g., screenshot path).
    pub fn register_file(&self, path: &Path, alt: Option<String>) -> Option<ImageRef> {
        if !path.is_file() {
            return None;
        }
        let mime = mime_for_extension(path.extension()?.to_str()?)?;
        let canonical = path.canonicalize().ok()?;
        let id = hash_bytes(canonical.to_string_lossy().as_bytes());
        self.entries.write().ok()?.insert(
            id.clone(),
            ImageSource::File {
                path: canonical,
                mime: mime.to_string(),
            },
        );
        Some(ImageRef {
            url: format!("/v1/images/{id}"),
            id,
            mime_type: mime.to_string(),
            alt,
        })
    }

    /// Save an uploaded file (image or arbitrary attachment) from the phone to the upload directory.
    pub fn save_upload(
        &self,
        mime_type: &str,
        filename: Option<&str>,
        bytes: &[u8],
    ) -> Result<(ImageRef, PathBuf), String> {
        if bytes.is_empty() {
            return Err("empty file upload".into());
        }
        if bytes.len() > MAX_UPLOAD_BYTES {
            return Err(format!(
                "file exceeds {} MiB limit",
                MAX_UPLOAD_BYTES / (1024 * 1024)
            ));
        }
        let mime = mime_type
            .split(';')
            .next()
            .unwrap_or("application/octet-stream")
            .trim()
            .to_ascii_lowercase();
        let id = hash_bytes(bytes);
        let _ = fs::create_dir_all(&self.upload_dir);
        let safe_name = filename.and_then(sanitize_filename);
        let disk_name = match safe_name {
            Some(name) => format!("{id}_{name}"),
            None => format!("{id}.{}", extension_for_mime(&mime)),
        };
        let path = self.upload_dir.join(disk_name);
        fs::write(&path, bytes).map_err(|e| format!("failed to write upload: {e}"))?;
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(
                id.clone(),
                ImageSource::File {
                    path: path.clone(),
                    mime: mime.clone(),
                },
            );
        }
        if let Ok(mut guard) = self.by_path.write() {
            guard.insert(path.clone(), id.clone());
        }
        Ok((
            ImageRef {
                url: format!("/v1/images/{id}"),
                id,
                mime_type: mime,
                alt: filename.map(str::to_string),
            },
            path,
        ))
    }

    /// Look up the on-disk path of an uploaded image by ID.
    pub fn file_path(&self, id: &str) -> Option<PathBuf> {
        let guard = self.entries.read().ok()?;
        match guard.get(id)? {
            ImageSource::File { path, .. } => Some(path.clone()),
            ImageSource::Memory { .. } => None,
        }
    }

    /// The id of the upload stored at `path`. Uploads of an earlier run are found by their
    /// file name (`<id>_<name>` or `<id>.<ext>` in the upload directory) and registered, so
    /// they can be served again.
    pub fn id_for_path(&self, path: &Path) -> Option<String> {
        if let Some(id) = self.by_path.read().ok()?.get(path) {
            return Some(id.clone());
        }
        if path.parent()? != self.upload_dir || !path.is_file() {
            return None;
        }
        let name = path.file_name()?.to_str()?;
        let id = name.get(..24)?;
        if !id.bytes().all(|b| b.is_ascii_hexdigit()) || !name[24..].starts_with(['_', '.']) {
            return None;
        }
        let mime = mime_for_extension(path.extension()?.to_str()?)?;
        self.entries.write().ok()?.insert(
            id.to_string(),
            ImageSource::File {
                path: path.to_path_buf(),
                mime: mime.to_string(),
            },
        );
        self.by_path
            .write()
            .ok()?
            .insert(path.to_path_buf(), id.to_string());
        Some(id.to_string())
    }

    /// Read image bytes, optionally downscaling to fit within `max_width` pixels.
    pub fn get(&self, id: &str, max_width: Option<u32>) -> Option<(Vec<u8>, String)> {
        let source = self.entries.read().ok()?.get(id)?.clone();
        let (raw, mime) = match source {
            ImageSource::Memory { bytes, mime } => (bytes.to_vec(), mime),
            ImageSource::File { path, mime } => (fs::read(&path).ok()?, mime),
        };
        let Some(width) = max_width.filter(|&w| (64..=4096).contains(&w)) else {
            return Some((raw, mime));
        };
        if let Some(resized) = downscale(&raw, width) {
            return Some((resized, "image/jpeg".to_string()));
        }
        Some((raw, mime))
    }
}

fn downscale(raw: &[u8], max_width: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?;
    if img.width() <= max_width {
        return None;
    }
    let resized = img.resize(
        max_width,
        max_width * 4,
        image::imageops::FilterType::Triangle,
    );
    let mut out = Cursor::new(Vec::new());
    resized
        .to_rgb8()
        .write_to(&mut out, ImageFormat::Jpeg)
        .ok()?;
    Some(out.into_inner())
}

fn hash_bytes(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(24);
    for byte in &digest[..12] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn normalize_mime(mime: &str) -> String {
    let base = mime
        .split(';')
        .next()
        .unwrap_or("image/png")
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" => {
            if base == "image/jpg" {
                "image/jpeg".to_string()
            } else {
                base
            }
        }
        _ => "image/png".to_string(),
    }
}

fn mime_for_extension(ext: &str) -> Option<&'static str> {
    match ext.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

fn extension_for_mime(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "application/pdf" => "pdf",
        "application/json" => "json",
        "text/plain" => "txt",
        "text/markdown" => "md",
        _ => "bin",
    }
}

fn sanitize_filename(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next()?.trim();
    let cleaned: String = base
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_start_matches('.');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_is_found_again_by_its_path() {
        let dir = std::env::temp_dir().join(format!("th-img-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = ImageStore::new(dir.join("up"));
        let (r, path) = store
            .save_upload("image/png", Some("a b.png"), b"png")
            .unwrap();
        assert_eq!(store.id_for_path(&path), Some(r.id.clone()));

        // A daemon that restarted knows the file by its name only, and serves it again
        let fresh = ImageStore::new(dir.join("up"));
        assert!(fresh.get(&r.id, None).is_none());
        assert_eq!(fresh.id_for_path(&path), Some(r.id.clone()));
        assert!(fresh.get(&r.id, None).is_some());

        // Not an upload: other directory, no id in the name, missing file
        let other = dir.join("x.png");
        fs::write(&other, b"png").unwrap();
        assert_eq!(fresh.id_for_path(&other), None);
        let stray = dir.join("up").join("notes.png");
        fs::write(&stray, b"png").unwrap();
        assert_eq!(fresh.id_for_path(&stray), None);
        assert_eq!(fresh.id_for_path(&dir.join("up").join("gone.png")), None);
        let _ = fs::remove_dir_all(&dir);
    }
}
