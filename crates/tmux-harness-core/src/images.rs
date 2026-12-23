use std::collections::{HashMap, VecDeque};
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Cursor, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::ImageFormat;
use sha2::{Digest, Sha256};

use crate::model::ImageRef;

#[derive(Clone)]
enum ImageSource {
    Memory {
        bytes: Arc<[u8]>,
        mime: String,
    },
    File {
        path: PathBuf,
        mime: String,
    },
    /// Out of a transcript like `Memory`, moved to a file of ours.
    Moved {
        path: PathBuf,
        mime: String,
    },
}

/// Images out of transcripts that may stay in memory, in bytes. A follower registers
/// every image of its conversation, and an agent may read hundreds of screenshots.
const IN_MEMORY: usize = 64 * 1024 * 1024;
/// Those moved to files; the oldest go first.
const IN_FILES: usize = 512 * 1024 * 1024;
/// Files of an earlier daemon are of no use to this one. One day, because another daemon
/// may use the same directory now.
const LEFT_OVER: Duration = Duration::from_secs(24 * 3600);

/// Images in the order they came, and what they take.
#[derive(Default)]
struct Shelf {
    order: VecDeque<(String, usize)>,
    bytes: usize,
}

impl Shelf {
    fn add(&mut self, id: String, size: usize) {
        self.order.push_back((id, size));
        self.bytes += size;
    }

    /// The oldest one while they take more than `most`; the newest always stays.
    fn excess(&mut self, most: usize) -> Option<String> {
        if self.bytes <= most || self.order.len() < 2 {
            return None;
        }
        let (id, size) = self.order.pop_front()?;
        self.bytes -= size;
        Some(id)
    }
}

#[derive(Default)]
struct Shelves {
    memory: Shelf,
    files: Shelf,
}

#[derive(Clone)]
pub struct ImageStore {
    entries: Arc<RwLock<HashMap<String, ImageSource>>>,
    /// The upload paths by image id's inverse: what the daemon pasted is a path.
    by_path: Arc<RwLock<HashMap<PathBuf, String>>>,
    upload_dir: PathBuf,
    shelves: Arc<Mutex<Shelves>>,
    in_memory: usize,
    in_files: usize,
}

/// The largest upload the store saves; the daemon's body limit is the same.
pub const MAX_UPLOAD_BYTES: usize = 250 * 1024 * 1024;

impl ImageStore {
    pub fn new(upload_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&upload_dir);
        let store = Self {
            entries: Arc::new(RwLock::new(HashMap::new())),
            by_path: Arc::new(RwLock::new(HashMap::new())),
            upload_dir,
            shelves: Arc::default(),
            in_memory: IN_MEMORY,
            in_files: IN_FILES,
        };
        for file in fs::read_dir(store.moved_dir())
            .into_iter()
            .flatten()
            .flatten()
        {
            let modified = file.metadata().and_then(|m| m.modified()).ok();
            if modified.is_some_and(|t| t.elapsed().is_ok_and(|age| age > LEFT_OVER)) {
                let _ = fs::remove_file(file.path());
            }
        }
        store
    }

    /// For the images that were moved out of memory.
    fn moved_dir(&self) -> PathBuf {
        self.upload_dir.join(".from-transcripts")
    }

    /// Keeps the images out of transcripts within their budgets.
    fn tidy(&self, shelves: &mut Shelves) {
        while let Some(id) = shelves.memory.excess(self.in_memory) {
            let source = self.entries.read().ok().and_then(|e| e.get(&id).cloned());
            let Some(ImageSource::Memory { bytes, mime }) = source else {
                continue;
            };
            let path = self.moved_dir().join(&id);
            let moved = write_private(&path, &bytes).is_ok();
            let Ok(mut entries) = self.entries.write() else {
                return;
            };
            if moved {
                shelves.files.add(id.clone(), bytes.len());
                entries.insert(id, ImageSource::Moved { path, mime });
            } else {
                // Better a missing picture than a daemon that grows
                entries.remove(&id);
            }
        }
        while let Some(id) = shelves.files.excess(self.in_files) {
            let _ = fs::remove_file(self.moved_dir().join(&id));
            if let Ok(mut entries) = self.entries.write()
                && matches!(entries.get(&id), Some(ImageSource::Moved { .. }))
            {
                // (Uploaded meanwhile, it is the upload's)
                entries.remove(&id);
            }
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
        {
            let mut shelves = self.shelves.lock().unwrap_or_else(|e| e.into_inner());
            // The same image comes again whenever its transcript is read again
            let known = self.entries.read().ok()?.contains_key(&id);
            if !known {
                shelves.memory.add(id.clone(), bytes.len());
                let source = ImageSource::Memory {
                    bytes: Arc::from(bytes),
                    mime: mime.clone(),
                };
                self.entries.write().ok()?.insert(id.clone(), source);
                self.tidy(&mut shelves);
            }
        }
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
            ImageSource::Memory { .. } | ImageSource::Moved { .. } => None,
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

    /// Whether an image with this id is currently registered in the store.
    pub fn exists(&self, id: &str) -> bool {
        self.entries.read().ok().is_some_and(|e| e.contains_key(id))
    }

    /// Read image bytes, optionally downscaling to fit within `max_width` pixels.
    pub fn get(&self, id: &str, max_width: Option<u32>) -> Option<(Vec<u8>, String)> {
        let source = self.entries.read().ok()?.get(id)?.clone();
        let (raw, mime) = match source {
            ImageSource::Memory { bytes, mime } => (bytes.to_vec(), mime),
            ImageSource::File { path, mime } | ImageSource::Moved { path, mime } => {
                (fs::read(&path).ok()?, mime)
            }
        };
        let Some(width) = max_width.filter(|&w| (64..=4096).contains(&w)) else {
            return Some((raw, mime));
        };
        if let Some(resized) = downscale(&raw, &mime, width) {
            return Some((resized, "image/jpeg".to_string()));
        }
        Some((raw, mime))
    }
}

/// Writes a file that only this user may read, in a directory only they may open.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let written = options.open(path)?.write_all(bytes);
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

fn downscale(raw: &[u8], mime: &str, max_width: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?;
    let rgb = if img.width() > max_width {
        img.resize(
            max_width,
            max_width * 4,
            image::imageops::FilterType::Triangle,
        )
        .to_rgb8()
    } else if mime == "image/png" {
        // A lossless PNG smaller than `max_width` still compresses dramatically as JPEG
        // when the client explicitly asked for a bandwidth-reduced preview (`?w=...`).
        img.to_rgb8()
    } else {
        return None;
    };
    let mut out = Cursor::new(Vec::new());
    rgb.write_to(&mut out, ImageFormat::Jpeg).ok()?;
    let encoded = out.into_inner();
    if img.width() <= max_width && encoded.len() >= raw.len() {
        return None;
    }
    Some(encoded)
}

/// Stable 96-bit SHA-256 hex digest (24 chars), used for image IDs and strong ETags.
pub fn content_hash(bytes: &[u8]) -> String {
    hash_bytes(bytes)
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
    fn images_of_transcripts_stay_within_their_budgets() {
        let dir = std::env::temp_dir().join(format!("th-img-budget-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let mut store = ImageStore::new(dir.clone());
        (store.in_memory, store.in_files) = (250, 250);
        let add = |n: u8| {
            let data = STANDARD.encode([n; 100]);
            store.register_base64("image/png", &data, None).unwrap().id
        };
        let ids: Vec<String> = (0..4).map(add).collect();
        // Two in memory, the older two in files, and all of them are served
        assert_eq!(fs::read_dir(store.moved_dir()).unwrap().count(), 2);
        for (n, id) in (0u8..).zip(&ids) {
            assert_eq!(store.get(id, None).unwrap().0, [n; 100]);
        }
        assert_eq!(store.file_path(&ids[0]), None);
        // The same image again takes nothing more
        assert_eq!(add(3), ids[3]);
        assert_eq!(store.shelves.lock().unwrap().memory.bytes, 200);
        // Beyond both budgets the oldest go
        add(4);
        assert!(store.get(&ids[0], None).is_none());
        assert!(store.get(&ids[1], None).is_some());
        assert_eq!(fs::read_dir(store.moved_dir()).unwrap().count(), 2);
        // Uploaded too, it stays although the copy out of the transcript goes
        store.save_upload("image/png", None, &[1; 100]).unwrap();
        add(5);
        add(6);
        assert!(!store.moved_dir().join(&ids[1]).exists());
        assert!(store.get(&ids[1], None).is_some());
        // One larger than the budget is still there
        let big = store.register_base64("image/png", &STANDARD.encode([9; 900]), None);
        assert!(store.get(&big.unwrap().id, None).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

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
