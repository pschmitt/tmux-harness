//! Apps that use the API without a browser. A user who is signed in gets a
//! code for one use, and the app trades it for a token of its own.

use std::collections::{BTreeMap, HashMap};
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
use tokio::sync::{broadcast, watch};

use crate::Config;
use crate::auth::{now, session};
use crate::looks::Look;

const PREFIX: &str = "thw_";
const CODE_AGE: u64 = 300;
/// Codes nobody has used yet.
const MAX_CODES: usize = 16;
const MAX_APPS: usize = 32;
/// A token that is not used for this long ends.
const UNUSED: u64 = 90 * 24 * 3600;
/// How exactly the last use is known; each step is a write to the disk.
const SEEN: u64 = 12 * 3600;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub id: String,
    pub name: String,
    pub user: String,
    /// SHA-256 of the token, which only the app has.
    hash: String,
    created: u64,
    used: u64,
}

/// One that was let in and is not any more. The other gateway may not have
/// heard of that, and must not bring it back.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Gone {
    id: String,
    hash: String,
    at: u64,
}

/// All that is kept, and what two gateways tell each other.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct List {
    apps: Vec<App>,
    #[serde(default)]
    gone: Vec<Gone>,
}

/// As it was before there could be two gateways: only the apps.
#[derive(Deserialize)]
#[serde(untagged)]
enum Saved {
    All(List),
    Apps(Vec<App>),
}

impl List {
    /// What no token can change any more.
    fn tidy(&mut self) {
        self.apps.retain(|a| a.used + UNUSED > now());
        // Its app would have ended by itself
        self.gone.retain(|g| g.at + UNUSED > now());
    }

    fn merge(&mut self, other: Self) {
        for gone in other.gone {
            if self.gone.iter().all(|g| g.id != gone.id) {
                self.gone.push(gone);
            }
        }
        for app in other.apps {
            match self.apps.iter_mut().find(|a| a.id == app.id) {
                Some(known) => known.used = known.used.max(app.used),
                None => self.apps.push(app),
            }
        }
        let gone = &self.gone;
        self.apps.retain(|a| gone.iter().all(|g| g.id != a.id));
        self.tidy();
    }
}

/// Whose token it is.
pub enum Whose {
    /// Nobody's that is known here.
    Unknown,
    /// It counted once.
    Ended,
    App(App),
}

#[derive(Default)]
struct Known {
    list: List,
    /// By the hash of the code: for whom, and until when.
    codes: HashMap<String, (String, u64)>,
}

pub struct Apps {
    path: PathBuf,
    known: Mutex<Known>,
    /// The ids of apps that were let in until now.
    pub revoked: broadcast::Sender<String>,
    changed: watch::Sender<u64>,
}

pub fn random<const N: usize>() -> io::Result<String> {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub fn hash(secret: &str) -> String {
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
        let list = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes)? {
                Saved::All(list) => list,
                Saved::Apps(apps) => List {
                    apps,
                    gone: Vec::new(),
                },
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => List::default(),
            Err(e) => return Err(e),
        };
        Ok(Arc::new(Self {
            path,
            known: Mutex::new(Known {
                list,
                codes: HashMap::new(),
            }),
            revoked: broadcast::channel(16).0,
            changed: watch::channel(0).0,
        }))
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tells when the list is another.
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    pub fn all(&self) -> List {
        self.known().list.clone()
    }

    /// Takes what the other gateway knows.
    pub fn merge(&self, other: List) -> io::Result<()> {
        let mut known = self.known();
        let mut list = known.list.clone();
        list.merge(other);
        let same = |a: &List, b: &List| {
            let ids = |l: &List| {
                let mut all: Vec<_> = l.apps.iter().map(|a| (a.id.clone(), a.used)).collect();
                all.sort();
                (all, l.gone.len())
            };
            ids(a) == ids(b)
        };
        if same(&list, &known.list) {
            return Ok(());
        }
        self.save(&list)?;
        let still = |id: &str| list.apps.iter().any(|a| a.id == id);
        let ended: Vec<String> = known.list.apps.iter().map(|a| a.id.clone()).collect();
        for id in ended.into_iter().filter(|id| !still(id)) {
            let _ = self.revoked.send(id);
        }
        known.list = list;
        Ok(())
    }

    /// While the list is locked, so that nobody misses a change.
    fn save(&self, list: &List) -> io::Result<()> {
        let new = self.path.with_extension("new");
        let _ = std::fs::remove_file(&new);
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(&serde_json::to_vec(list)?)?;
        file.sync_all()?;
        std::fs::rename(&new, &self.path)?;
        self.changed.send_modify(|n| *n += 1);
        Ok(())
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
        let mut list = known.list.clone();
        list.tidy();
        if list.apps.len() >= MAX_APPS {
            return Err(io::Error::other("too many apps are connected"));
        }
        list.apps.push(app.clone());
        self.save(&list)?;
        known.list = list;
        Ok(Some((app, token)))
    }

    fn find(&self, token: &str) -> Whose {
        let wanted = hash(token);
        let mut known = self.known();
        if known.list.gone.iter().any(|g| g.hash == wanted) {
            return Whose::Ended;
        }
        let Some(app) = known.list.apps.iter_mut().find(|a| a.hash == wanted) else {
            return Whose::Unknown;
        };
        if app.used + UNUSED <= now() {
            return Whose::Ended;
        }
        let stale = app.used + SEEN <= now();
        if stale {
            app.used = now();
        }
        let found = app.clone();
        if stale && let Err(error) = self.save(&known.list) {
            tracing::warn!(%error, "the last use of an app is not saved");
        }
        Whose::App(found)
    }

    pub fn knows(&self, id: &str) -> bool {
        self.known().list.apps.iter().any(|a| a.id == id)
    }

    fn revoke(&self, user: &str, id: &str) -> io::Result<bool> {
        let mut known = self.known();
        let mut list = known.list.clone();
        let mut apps = list.apps.iter();
        let Some(app) = apps.position(|a| a.id == id && a.user == user) else {
            return Ok(false);
        };
        let App { id: own, hash, .. } = list.apps.remove(app);
        list.gone.push(Gone {
            id: own,
            hash,
            at: now(),
        });
        list.tidy();
        self.save(&list)?;
        known.list = list;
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

/// The app a token belongs to, if its user is still let in; else the answer to
/// the request. An app forgets a token that is refused, so with two gateways a
/// 401 is said only when it is sure that the token does not count: the app may
/// have been let in by the other one.
pub async fn authenticate(config: &Config, token: &str) -> Result<App, Response> {
    let refused = || (StatusCode::UNAUTHORIZED, "This app is not connected.").into_response();
    let Some(apps) = &config.apps else {
        return Err(refused());
    };
    let mut whose = apps.find(token);
    if let (Whose::Unknown, Some(peer)) = (&whose, &config.peer) {
        if token.starts_with(PREFIX) && !peer.agreed().await {
            let body = serde_json::json!({
                "code": "not_known_yet",
                "message": "This server cannot tell yet whether the app is connected. Try again in a moment.",
            });
            let wait = [(header::RETRY_AFTER, "5")];
            return Err((StatusCode::SERVICE_UNAVAILABLE, wait, Json(body)).into_response());
        }
        // It may have come with the answer
        whose = apps.find(token);
    }
    match whose {
        Whose::App(app) if crate::auth::allowed(config, &app.user) => Ok(app),
        _ => Err(refused()),
    }
}

/// Lets the other gateway know at once, if it is there: this one may be gone a
/// moment later.
async fn spread(config: &Config) {
    if let Some(peer) = &config.peer {
        peer.agrees().await;
    }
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
        .list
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
        Ok(true) => {
            spread(&config).await;
            StatusCode::NO_CONTENT.into_response()
        }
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
            spread(&config).await;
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
        Ok(_) => {
            spread(&config).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(error) => failed(error),
    }
}

/// `GET /app/v1`: what is here.
pub async fn about(State(config): State<Arc<Config>>, Extension(app): Extension<App>) -> Response {
    let all = config.everywhere();
    let looks: BTreeMap<_, _> = (all.iter())
        .filter(|h| !h.label.is_empty() && h.look != Look::default())
        .map(|h| (&h.label, &h.look))
        .collect();
    let hosts: Vec<_> = all.iter().map(|h| &h.name).collect();
    let hosts: Vec<_> = hosts.into_iter().filter(|name| !name.is_empty()).collect();
    Json(serde_json::json!({ "version": 1, "app": app.name, "user": app.user, "hosts": hosts, "looks": looks }))
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(apps: &Apps, token: &str) -> Option<App> {
        match apps.find(token) {
            Whose::App(app) => Some(app),
            _ => None,
        }
    }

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
        assert_eq!(found(&apps, &token).unwrap().id, app.id);
        assert!(found(&apps, "thw_other").is_none() && found(&apps, "").is_none());

        let mut told = apps.revoked.subscribe();
        assert!(!apps.revoke("bob", &app.id).unwrap(), "not bob's");
        assert!(apps.revoke("alice", &app.id).unwrap());
        assert_eq!(told.try_recv().unwrap(), app.id);
        assert!(matches!(apps.find(&token), Whose::Ended));
        assert!(matches!(
            Apps::new(path).unwrap().find(&token),
            Whose::Ended
        ));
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
        apps.known().list.apps[0].used = now() - SEEN;
        assert!(found(&apps, &token).unwrap().used + 5 > now(), "seen again");
        apps.known().list.apps[0].used = now() - UNUSED;
        assert!(found(&apps, &token).is_none());
    }

    #[test]
    fn two_gateways_come_to_the_same_list() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| Apps::new(dir.path().join(name)).unwrap();
        let (one, two) = (at("one"), at("two"));
        let connect = |apps: &Apps| {
            let (code, _) = apps.code("alice").unwrap();
            apps.pair(&code, "x").unwrap().unwrap()
        };
        let (first, token) = connect(&one);
        let (second, other) = connect(&two);
        // As it was written before
        let old = serde_json::to_vec(&one.all().apps).unwrap();
        std::fs::write(dir.path().join("old"), old).unwrap();
        assert!(found(&at("old"), &token).is_some());

        two.merge(one.all()).unwrap();
        one.merge(two.all()).unwrap();
        for apps in [&one, &two] {
            assert!(found(apps, &token).is_some() && found(apps, &other).is_some());
        }
        // Nothing new is no change, or they would tell each other for ever
        let (mut ones, mut twos) = (one.changes(), two.changes());
        ones.mark_unchanged();
        twos.mark_unchanged();
        one.merge(two.all()).unwrap();
        two.merge(one.all()).unwrap();
        assert!(!ones.has_changed().unwrap() && !twos.has_changed().unwrap());

        // What ends on one ends on the other, and does not come back from it
        let stale = two.all();
        let mut told = two.revoked.subscribe();
        assert!(one.revoke("alice", &first.id).unwrap());
        one.merge(stale).unwrap();
        two.merge(one.all()).unwrap();
        assert_eq!(told.try_recv().unwrap(), first.id);
        for apps in [&one, &two] {
            assert!(matches!(apps.find(&token), Whose::Ended));
            assert!(apps.knows(&second.id));
        }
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
