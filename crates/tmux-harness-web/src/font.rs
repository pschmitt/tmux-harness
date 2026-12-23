//! The user's own font for terminals, from files on this host. Behind the
//! sign-in like all else: a font may be licensed to the user alone.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};

use crate::Config;

/// One file of the font, given as `STYLE=PATH`.
#[derive(Clone, Debug)]
pub struct Face {
    name: &'static str,
    weight: &'static str,
    style: &'static str,
    media: &'static str,
    path: PathBuf,
    /// Changes with the file, so that a browser can keep what it has.
    version: String,
}

const STYLES: [(&str, &str, &str); 4] = [
    ("regular", "400", "normal"),
    ("bold", "700", "normal"),
    ("italic", "400", "italic"),
    ("bold-italic", "700", "italic"),
];

impl FromStr for Face {
    type Err = String;

    fn from_str(spec: &str) -> Result<Self, String> {
        let (wanted, path) = spec.split_once('=').ok_or("not STYLE=PATH")?;
        let (name, weight, style) = STYLES
            .into_iter()
            .find(|(name, ..)| *name == wanted)
            .ok_or("the style is regular, bold, italic or bold-italic")?;
        let path = PathBuf::from(path);
        let media = match path.extension().and_then(|e| e.to_str()) {
            Some("woff2") => "font/woff2",
            Some("woff") => "font/woff",
            Some("otf") => "font/otf",
            Some("ttf") => "font/ttf",
            _ => return Err("not a .woff2, .woff, .otf or .ttf file".into()),
        };
        let file = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut hash = DefaultHasher::new();
        (&path, file.len(), file.modified().ok()).hash(&mut hash);
        Ok(Self {
            name,
            weight,
            style,
            media,
            path,
            version: format!("{:x}", hash.finish()),
        })
    }
}

pub async fn list(State(config): State<Arc<Config>>) -> Response {
    let faces: Vec<_> = config
        .font
        .iter()
        .map(|f| {
            serde_json::json!({
                "url": format!("/fonts/{}?v={}", f.name, f.version),
                "weight": f.weight,
                "style": f.style,
            })
        })
        .collect();
    ([(header::CACHE_CONTROL, "no-cache")], Json(faces)).into_response()
}

pub async fn file(State(config): State<Arc<Config>>, Path(name): Path<String>) -> Response {
    let Some(face) = config.font.iter().find(|f| f.name == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(&face.path).await {
        Ok(body) => {
            let headers = [
                (header::CONTENT_TYPE, face.media),
                (
                    header::CACHE_CONTROL,
                    "private, max-age=31536000, immutable",
                ),
            ];
            (headers, body).into_response()
        }
        Err(error) => {
            tracing::warn!(%error, path = %face.path.display(), "font");
            StatusCode::NOT_FOUND.into_response()
        }
    }
}
