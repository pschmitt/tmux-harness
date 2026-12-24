//! Apps that use the API without a browser. A user who is signed in gets a
//! code for one use, and the app trades it for a token of its own.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Json;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;

use crate::Config;
use crate::auth::{now, session};

const PREFIX: &str = "thw_";
const CODE_AGE: u64 = 300;
/// Codes nobody has used yet.
const MAX_CODES: usize = 16;
const MAX_APPS: usize = 32;
/// A token that is not used for this long ends.
const UNUSED: u64 = 90 * 24 * 3600;
/// How exactly the last use is known; each step is a write to the disk.
const SEEN: u64 = 12 * 3600;

#[derive(Clone, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub name: String,
    pub user: String,
    /// SHA-256 of the token, which only the app has.
    hash: String,
    created: u64,
    used: u64,
}

#[derive(Default)]
struct Known {
    apps: Vec<App>,
    /// By the hash of the code: for whom, and until when.
    codes: HashMap<String, (String, u64)>,
}

pub struct Apps {
    path: PathBuf,
    known: Mutex<Known>,
    /// The ids of apps that were let in until now.
    pub revoked: broadcast::Sender<String>,
}

pub fn random<const N: usize>() -> io::Result<String> {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn hash(secret: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(secret.as_bytes()))
}

/// One line that can be shown.
fn tidy(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
    match name.trim() {
        "" => "An app".into(),
        name => name.into(),
    }
}

impl Apps {
    /// `path`: the list of the apps; none yet when it is missing.
    pub fn new(path: PathBuf) -> io::Result<Arc<Self>> {
        let apps = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e),
        };
        Ok(Arc::new(Self {
            path,
            known: Mutex::new(Known {
                apps,
                codes: HashMap::new(),
            }),
            revoked: broadcast::channel(16).0,
        }))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, apps: &[App]) -> io::Result<()> {
        let new = self.path.with_extension("new");
        let _ = std::fs::remove_file(&new);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(&serde_json::to_vec(apps)?)?;
        file.sync_all()?;
        std::fs::rename(&new, &self.path)
    }

    fn code(&self, user: &str) -> io::Result<(String, u64)> {
        let code = random::<16>()?;
        let until = now() + CODE_AGE;
        let codes = &mut self.known().codes;
        codes.retain(|_, (_, until)| *until > now());
        if codes.len() >= MAX_CODES {
            return Err(io::Error::other("too many codes are open"));
        }
        codes.insert(hash(&code), (user.into(), until));
        Ok((code, until))
    }

    /// `None`: the code is unknown, used or too old.
    fn pair(&self, code: &str, name: &str) -> io::Result<Option<(App, String)>> {
        let mut known = self.known();
        let Some((user, until)) = known.codes.remove(&hash(code)) else {
            return Ok(None);
        };
        if until <= now() {
            return Ok(None);
        }
        let token = format!("{PREFIX}{}", random::<32>()?);
        let app = App {
            id: random::<9>()?,
            name: tidy(name),
            user,
            hash: hash(&token),
            created: now(),
            used: now(),
        };
        let mut apps = known.apps.clone();
        apps.retain(|a| a.used + UNUSED > now());
        if apps.len() >= MAX_APPS {
            return Err(io::Error::other("too many apps are connected"));
        }
        apps.push(app.clone());
        self.save(&apps)?;
        known.apps = apps;
        Ok(Some((app, token)))
    }

    /// The app whose token this is.
    fn find(&self, token: &str) -> Option<App> {
        let wanted = hash(token);
        let mut known = self.known();
        let app = known.apps.iter_mut().find(|a| a.hash == wanted)?;
        if app.used + UNUSED <= now() {
            return None;
        }
        let stale = app.used + SEEN <= now();
        if stale {
            app.used = now();
        }
        let found = app.clone();
        if stale && let Err(error) = self.save(&known.apps) {
            tracing::warn!(%error, "the last use of an app is not saved");
        }
        Some(found)
    }

    pub fn knows(&self, id: &str) -> bool {
        self.known().apps.iter().any(|a| a.id == id)
    }

    fn revoke(&self, user: &str, id: &str) -> io::Result<bool> {
        let mut known = self.known();
        let mut apps = known.apps.clone();
        apps.retain(|a| a.id != id || a.user != user);
        if apps.len() == known.apps.len() {
            return Ok(false);
        }
        self.save(&apps)?;
        known.apps = apps;
        // Nobody listens when it has no connection
        let _ = self.revoked.send(id.into());
        Ok(true)
    }
}

/// The token a request carries. It counts instead of a session, not beside one.
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?;
    // One that cannot be read is still a try
    let value = value.to_str().unwrap_or_default();
    let (scheme, token) = value.split_once(' ').unwrap_or((value, ""));
    Some(if scheme.eq_ignore_ascii_case("bearer") {
        token.trim()
    } else {
        ""
    })
}

/// The app a token belongs to, if its user is still let in.
pub fn authenticate(config: &Config, token: &str) -> Option<App> {
    let app = config.apps.as_ref()?.find(token)?;
    crate::auth::allowed(config, &app.user).then_some(app)
}

fn failed(error: io::Error) -> Response {
    tracing::warn!(%error, "apps");
    (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
}

fn signed_out() -> Response {
    (StatusCode::UNAUTHORIZED, "Signed out.").into_response()
}

/// `POST /auth/apps/code`: lets one app in.
pub async fn code(State(config): State<Arc<Config>>, headers: HeaderMap) -> Response {
    let Some(apps) = &config.apps else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(session) = session(&config, &headers) else {
        return signed_out();
    };
    match apps.code(&session.user) {
        Ok((code, expires)) => (
            [(header::CACHE_CONTROL, "no-store")],
            Json(serde_json::json!({ "code": code, "expires": expires })),
        )
            .into_response(),
        Err(error) => failed(error),
    }
}

/// `GET /auth/apps`: the user's own.
pub async fn list(State(config): State<Arc<Config>>, headers: HeaderMap) -> Response {
    let Some(apps) = &config.apps else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(session) = session(&config, &headers) else {
        return signed_out();
    };
    let known = apps.known();
    let list: Vec<_> = known
        .apps
        .iter()
        .filter(|a| a.user == session.user && a.used + UNUSED > now())
        .map(|a| serde_json::json!({ "id": a.id, "name": a.name, "created": a.created, "used": a.used }))
        .collect();
    Json(list).into_response()
}

/// `POST /auth/apps/{id}/revoke`
pub async fn revoke(
    State(config): State<Arc<Config>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(apps) = &config.apps else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(session) = session(&config, &headers) else {
        return signed_out();
    };
    match apps.revoke(&session.user, &id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Deserialize)]
pub struct Pairing {
    code: String,
    #[serde(default)]
    name: String,
}

/// `POST /app/v1/pair`: a code for a token.
pub async fn pair(State(config): State<Arc<Config>>, Json(ask): Json<Pairing>) -> Response {
    let Some(apps) = &config.apps else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match apps.pair(&ask.code, &ask.name) {
        Ok(Some((app, token))) => {
            tracing::info!(app = app.name, user = app.user, "an app is connected");
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(serde_json::json!({ "id": app.id, "name": app.name, "token": token })),
            )
                .into_response()
        }
        Ok(None) => {
            let body = serde_json::json!({ "code": "code_invalid", "message": "The code was used already or is too old. Get a new one on the page." });
            (StatusCode::FORBIDDEN, Json(body)).into_response()
        }
        Err(error) => failed(error),
    }
}

/// `POST /app/v1/unpair`: the app ends its own token.
pub async fn unpair(State(config): State<Arc<Config>>, Extension(app): Extension<App>) -> Response {
    let Some(apps) = &config.apps else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match apps.revoke(&app.user, &app.id) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failed(error),
    }
}

/// `GET /app/v1`: what is here.
pub async fn about(State(config): State<Arc<Config>>, Extension(app): Extension<App>) -> Response {
    let hosts: Vec<&str> = config.remotes.iter().map(|r| r.name.as_str()).collect();
    Json(serde_json::json!({ "version": 1, "app": app.name, "user": app.user, "hosts": hosts }))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_lets_one_app_in_until_it_is_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("apps.json");
        let apps = Apps::new(path.clone()).unwrap();
        let (code, _) = apps.code("alice").unwrap();
        assert!(apps.pair("wrong", "x").unwrap().is_none());
        let (app, token) = apps.pair(&code, " my\nphone ").unwrap().unwrap();
        assert_eq!((&*app.name, &*app.user), ("myphone", "alice"));
        assert!(apps.pair(&code, "again").unwrap().is_none(), "one use");

        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains(&token), "only its hash");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&path).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);

        // It outlives a restart
        let apps = Apps::new(path.clone()).unwrap();
        assert_eq!(apps.find(&token).unwrap().id, app.id);
        assert!(apps.find("thw_other").is_none() && apps.find("").is_none());

        let mut told = apps.revoked.subscribe();
        assert!(!apps.revoke("bob", &app.id).unwrap(), "not bob's");
        assert!(apps.revoke("alice", &app.id).unwrap());
        assert_eq!(told.try_recv().unwrap(), app.id);
        assert!(apps.find(&token).is_none());
        assert!(Apps::new(path).unwrap().find(&token).is_none());
    }

    #[test]
    fn old_codes_and_unused_tokens_end() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps::new(dir.path().join("apps.json")).unwrap();
        let (code, _) = apps.code("alice").unwrap();
        apps.known().codes.values_mut().for_each(|c| c.1 = now());
        assert!(apps.pair(&code, "x").unwrap().is_none());

        let (code, _) = apps.code("alice").unwrap();
        let (_, token) = apps.pair(&code, "x").unwrap().unwrap();
        apps.known().apps[0].used = now() - SEEN;
        assert!(apps.find(&token).unwrap().used + 5 > now(), "seen again");
        apps.known().apps[0].used = now() - UNUSED;
        assert!(apps.find(&token).is_none());
    }

    #[test]
    fn a_header_that_is_no_token_is_still_a_try() {
        let with = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
            bearer(&headers).map(str::to_string)
        };
        assert_eq!(bearer(&HeaderMap::new()), None);
        assert_eq!(with("Bearer thw_x"), Some("thw_x".into()));
        assert_eq!(with("bearer  thw_x"), Some("thw_x".into()));
        assert_eq!(with("Basic abc"), Some(String::new()));
        assert_eq!(with("Bearer"), Some(String::new()));
    }
}
