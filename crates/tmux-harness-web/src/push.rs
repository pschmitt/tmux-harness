//! Notifications for browsers whose page is closed: Web Push (RFC 8030),
//! encrypted for the browser (RFC 8291) and signed with a key of ours
//! (RFC 8292). What rings is what rings on the page (`web/src/lib/bell.ts`).
//!
//! The push service of the browser's maker passes them on. It learns when one
//! is sent and about how long it is, not what it says.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aes_gcm::aead::Aead;
use aes_gcm::{Aes128Gcm, KeyInit, Nonce};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use openidconnect::{reqwest, url::Url};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio::time::sleep;

use crate::Config;
use crate::auth::{self, now};
use crate::feed::Feed;

/// Each browser has one; an old one ends with its sign-in.
const MAX: usize = 32;
const MAX_ENDPOINT: usize = 1024;
/// Who runs this is nothing the push services need to know.
const CONTACT: &str = "mailto:noreply@example.org";
const TOKEN_AGE: u64 = 12 * 3600;
/// A question stays one until it is answered; that something is done gets old.
const TTL_ASKS: u32 = 24 * 3600;
const TTL_DONE: u32 = 4 * 3600;
/// A state that is over this fast, as a question that is answered by itself,
/// is no news; and what belongs to it may come a moment later.
const SETTLE: Duration = Duration::from_millis(700);
/// A host that was away tells what happened long ago.
const STALE: u64 = 3600;
/// The lengths a message can have, as its length can be seen.
const STEP: usize = 256;
const RETRIES: [u64; 2] = [5, 30];

#[derive(Clone, Serialize, Deserialize)]
struct Subscription {
    endpoint: String,
    /// The browser's public key and its secret.
    p256dh: String,
    auth: String,
    user: String,
    /// The sign-in that made it, and until when that lasts; `None` where the
    /// gateway has no sign-in of its own.
    sign_in: Option<(String, u64)>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Kept {
    /// The private key that signs, base64url.
    key: String,
    subscriptions: Vec<Subscription>,
}

pub struct Push {
    path: PathBuf,
    key: SecretKey,
    kept: Mutex<Kept>,
    /// The subscriptions are others now.
    changed: Notify,
    http: reqwest::Client,
    /// A push service on this machine, for the tests.
    local: Option<String>,
}

fn urandom<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn new_key() -> io::Result<SecretKey> {
    loop {
        // Nearly every number is one
        if let Ok(key) = SecretKey::from_slice(&urandom::<32>()?) {
            return Ok(key);
        }
    }
}

fn public(key: &SecretKey) -> Vec<u8> {
    key.public_key().to_sec1_point(false).as_bytes().to_vec()
}

fn decode(text: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).ok()
}

/// The push services of the browsers. A subscription names the address that is
/// called, so any other would let it call what this machine can reach.
fn service(endpoint: &Url) -> Option<&'static str> {
    const SERVICES: [(&str, &str); 4] = [
        ("fcm.googleapis.com", "Google"),
        ("push.services.mozilla.com", "Mozilla"),
        ("push.apple.com", "Apple"),
        ("notify.windows.com", "Microsoft"),
    ];
    if endpoint.scheme() != "https"
        || endpoint.port().is_some()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
    {
        return None;
    }
    let host = endpoint.host_str()?;
    SERVICES.iter().find_map(|(domain, name)| {
        let below = host.strip_suffix(domain)?;
        let ours = below.is_empty() || (below.ends_with('.') && *name != "Google");
        ours.then_some(*name)
    })
}

/// One `aes128gcm` record (RFC 8188) for the browser with these keys.
fn encrypt(
    text: &[u8],
    padding: usize,
    p256dh: &[u8],
    secret: &[u8],
    ours: &SecretKey,
    salt: [u8; 16],
) -> Option<Vec<u8>> {
    // Refuses what is no point of the curve
    let theirs = PublicKey::from_sec1_bytes(p256dh).ok()?;
    let sender = public(ours);
    let shared = ours.diffie_hellman(&theirs);
    let derive = |salt: &[u8], from: &[u8], info: &[&[u8]], to: &mut [u8]| {
        let expanded = Hkdf::<Sha256>::new(Some(salt), from).expand(&info.concat(), to);
        expanded.ok()
    };
    let (mut both, mut key, mut nonce) = ([0; 32], [0; 16], [0; 12]);
    let shared = shared.raw_secret_bytes();
    let info: [&[u8]; 3] = [b"WebPush: info\0", p256dh, &sender];
    derive(secret, shared, &info, &mut both)?;
    let info: &[u8] = b"Content-Encoding: aes128gcm\0";
    derive(&salt, &both, &[info], &mut key)?;
    derive(&salt, &both, &[b"Content-Encoding: nonce\0"], &mut nonce)?;
    let mut record = text.to_vec();
    // Ends the last record; the zeros after it are the padding
    record.push(2);
    record.resize(record.len() + padding, 0);
    let sealed = Aes128Gcm::new_from_slice(&key)
        .ok()?
        .encrypt(&Nonce::from(nonce), record.as_slice())
        .ok()?;
    let mut message = salt.to_vec();
    message.extend(4096_u32.to_be_bytes());
    message.push(sender.len() as u8);
    message.extend(sender);
    message.extend(sealed);
    Some(message)
}

/// What says that a message comes from us (RFC 8292).
fn authorization(key: &SecretKey, audience: &str, expires: u64) -> String {
    let part = |value: Value| URL_SAFE_NO_PAD.encode(value.to_string());
    let head = part(json!({ "typ": "JWT", "alg": "ES256" }));
    let claims = part(json!({ "aud": audience, "exp": expires, "sub": CONTACT }));
    let text = format!("{head}.{claims}");
    let signature: Signature = SigningKey::from(key).sign(text.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(signature.to_bytes());
    let public = URL_SAFE_NO_PAD.encode(public(key));
    format!("vapid t={text}.{signature}, k={public}")
}

enum Sent {
    Done,
    /// The browser has given it up.
    Gone,
    /// Worth another try.
    Later(String),
    Refused(String),
}

/// What a browser is told.
#[derive(Clone)]
struct Notice {
    body: Value,
    /// Takes the place of an older one with the same that has not arrived yet.
    topic: String,
    ttl: u32,
    urgent: bool,
}

impl Push {
    /// `path`: the key and the subscriptions, made when it is missing.
    /// `local`: where a push service of a test listens.
    pub fn new(path: PathBuf, local: Option<String>) -> io::Result<Arc<Self>> {
        let mut kept: Kept = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Kept::default(),
            Err(e) => return Err(e),
        };
        let key = if kept.key.is_empty() {
            let key = new_key()?;
            kept.key = URL_SAFE_NO_PAD.encode(key.to_bytes());
            save(&path, &kept)?;
            key
        } else {
            decode(&kept.key)
                .and_then(|bytes| SecretKey::from_slice(&bytes).ok())
                .ok_or_else(|| io::Error::other("no key in it"))?
        };
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(io::Error::other)?;
        Ok(Arc::new(Self {
            path,
            key,
            kept: Mutex::new(kept),
            changed: Notify::new(),
            http,
            local,
        }))
    }

    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Changes the subscriptions; nothing is written when they stay the same.
    fn change(&self, change: impl FnOnce(&mut Vec<Subscription>) -> bool) -> io::Result<()> {
        let mut kept = self.kept();
        let mut new = kept.clone();
        if change(&mut new.subscriptions) {
            save(&self.path, &new)?;
            *kept = new;
            self.changed.notify_one();
        }
        Ok(())
    }

    fn drop_where(&self, gone: impl Fn(&Subscription) -> bool) -> io::Result<()> {
        self.change(|all| {
            let before = all.len();
            all.retain(|s| !gone(s));
            all.len() != before
        })
    }

    /// The sign-in has ended, and with it what it subscribed.
    pub fn end(&self, sign_in: &str) {
        let of = |s: &Subscription| s.sign_in.as_ref().is_some_and(|(id, _)| id == sign_in);
        if let Err(error) = self.drop_where(of) {
            tracing::warn!(%error, "push: the end of a sign-in is not saved");
        }
    }

    fn accepts(&self, endpoint: &str) -> Option<(Url, &'static str)> {
        if endpoint.len() > MAX_ENDPOINT {
            return None;
        }
        let url = Url::parse(endpoint).ok()?;
        let local = self.local.as_ref();
        let name = match local.is_some_and(|local| endpoint.starts_with(local)) {
            true => "a test",
            false => service(&url)?,
        };
        Some((url, name))
    }

    async fn post(&self, to: &Subscription, notice: &Notice) -> Sent {
        let Some((url, _)) = self.accepts(&to.endpoint) else {
            return Sent::Gone;
        };
        let text = notice.body.to_string();
        // With the byte that ends it, up to a whole step
        let padding = (text.len() + 1).next_multiple_of(STEP) - text.len() - 1;
        let sealed = || {
            let (key, secret) = (decode(&to.p256dh)?, decode(&to.auth)?);
            let (ours, salt) = (new_key().ok()?, urandom().ok()?);
            encrypt(text.as_bytes(), padding, &key, &secret, &ours, salt)
        };
        let Some(message) = sealed() else {
            return Sent::Refused("the message cannot be encrypted".into());
        };
        let audience = url.origin().ascii_serialization();
        let signed = authorization(&self.key, &audience, now() + TOKEN_AGE);
        let answer = self
            .http
            .post(url)
            .header("TTL", notice.ttl.to_string())
            .header("Topic", &notice.topic)
            .header("Urgency", if notice.urgent { "high" } else { "normal" })
            .header("Content-Encoding", "aes128gcm")
            .header("Content-Type", "application/octet-stream")
            .header("Authorization", signed)
            .body(message)
            .send()
            .await;
        match answer {
            Ok(answer) => match answer.status().as_u16() {
                200..=299 => Sent::Done,
                404 | 410 => Sent::Gone,
                status @ (429 | 500..=599) => Sent::Later(format!("it answered {status}")),
                status => Sent::Refused(format!("it answered {status}")),
            },
            // Without the address, which is a secret of the browser
            Err(error) if error.is_timeout() => Sent::Later("it did not answer in time".into()),
            Err(_) => Sent::Later("it cannot be reached".into()),
        }
    }

    /// Forgets the subscription if the browser has.
    async fn send(&self, to: &Subscription, notice: &Notice) -> Sent {
        let sent = self.post(to, notice).await;
        if matches!(sent, Sent::Gone)
            && let Err(error) = self.drop_where(|s| s.endpoint == to.endpoint)
        {
            tracing::warn!(%error, "push: a subscription that ended is still saved");
        }
        sent
    }

    /// `last` is the number of the conversation's newest notice, `n` of this one.
    async fn deliver(self: Arc<Self>, to: Subscription, notice: Notice, n: u64, last: Counter) {
        let mut waits = RETRIES.iter();
        loop {
            let (why, wait) = match self.send(&to, &notice).await {
                Sent::Done | Sent::Gone => return,
                Sent::Refused(why) => (why, None),
                Sent::Later(why) => (why, waits.next()),
            };
            let Some(wait) = wait else {
                let service = self.accepts(&to.endpoint).map_or("?", |(_, name)| name);
                tracing::warn!(service, why, "push: a notification is lost");
                return;
            };
            tracing::debug!(why, "push: trying again");
            sleep(Duration::from_secs(*wait)).await;
            // A newer one says what is so now
            if last.load(Relaxed) != n {
                return;
            }
        }
    }

    /// Those whose sign-in still counts.
    fn current(&self, config: &Config) -> Vec<Subscription> {
        let login = config.login.is_some();
        let valid = |s: &&Subscription| {
            s.sign_in.is_some() == login
                && s.sign_in.as_ref().is_none_or(|(_, until)| *until > now())
                && auth::allowed(config, &s.user)
        };
        self.kept()
            .subscriptions
            .iter()
            .filter(valid)
            .cloned()
            .collect()
    }

    /// Seconds until the next sign-in ends.
    fn next_end(&self) -> Option<u64> {
        let kept = self.kept();
        let ends = kept.subscriptions.iter().filter_map(|s| s.sign_in.as_ref());
        ends.map(|(_, until)| until.saturating_sub(now())).min()
    }

    /// Says goodbye to the browsers whose sign-in has run out: silence would
    /// look as if nothing needed the user.
    fn expire(self: &Arc<Self>) {
        let over = |s: &Subscription| s.sign_in.as_ref().is_some_and(|(_, until)| *until <= now());
        let ended: Vec<_> = self
            .kept()
            .subscriptions
            .iter()
            .filter(|s| over(s))
            .cloned()
            .collect();
        if ended.is_empty() {
            return;
        }
        if let Err(error) = self.drop_where(over) {
            tracing::warn!(%error, "push: subscriptions that ran out are still saved");
        }
        let notice = Notice {
            body: json!({ "title": "Signed out", "body": "Sign in again to keep getting notifications." }),
            topic: "signed-out".into(),
            ttl: TTL_ASKS,
            urgent: false,
        };
        for to in ended {
            tokio::spawn(
                self.clone()
                    .deliver(to, notice.clone(), 0, Counter::default()),
            );
        }
    }
}

fn save(path: &std::path::Path, kept: &Kept) -> io::Result<()> {
    let new = path.with_extension("new");
    let _ = std::fs::remove_file(&new);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&new)?;
    file.write_all(&serde_json::to_vec(kept)?)?;
    file.sync_all()?;
    std::fs::rename(&new, path)
}

type Counter = Arc<AtomicU64>;

/// What was last known of the conversations, to tell what is new.
#[derive(Default)]
struct Bell {
    known: HashMap<String, (String, Counter)>,
    /// What began before is no news: this has only just started to listen.
    since: u64,
}

impl Bell {
    /// The conversations that ring now, with the number of the notice.
    fn ring(&mut self, all: &[Value], at: u64) -> Vec<(Notice, u64, Counter)> {
        let mut rings = Vec::new();
        let mut known = HashMap::new();
        for s in all {
            let Some(id) = s["id"].as_str() else {
                continue;
            };
            let state = s["state"].as_str().unwrap_or_default();
            let was = self.known.remove(id);
            let count = was.as_ref().map(|(_, n)| n.clone()).unwrap_or_default();
            if let Some((was, _)) = was
                && was != state
            {
                let n = count.fetch_add(1, Relaxed) + 1;
                let asks = matches!(state, "waiting" | "error");
                let old = s["since"]
                    .as_u64()
                    .is_some_and(|since| since < self.since || since + STALE < at);
                if !old && (asks || (state == "done" && was == "working")) {
                    rings.push((notice(id, s, asks), n, count.clone()));
                }
            }
            known.insert(id.to_string(), (state.to_string(), count));
        }
        // Those of a host that is lost stay in the world, so what is gone is closed
        self.known = known;
        rings
    }
}

fn cut(text: &str, most: usize) -> String {
    let line = text.trim();
    if line.chars().count() <= most {
        return line.into();
    }
    let cut: String = line.chars().take(most - 1).collect();
    format!("{}…", cut.trim_end())
}

fn notice(id: &str, session: &Value, asks: bool) -> Notice {
    let text = |key: &str| session[key].as_str().filter(|t| !t.trim().is_empty());
    let name = text("title").or(text("windowName")).unwrap_or("An agent");
    let title = match id.split_once('/') {
        Some((host, _)) => format!("{} on {host}", cut(name, 70)),
        None => cut(name, 80),
    };
    let dialog = &session["dialog"];
    let verdicts = if session["state"] == "waiting" {
        verdicts(dialog)
    } else {
        Vec::new()
    };
    let mut body = json!({ "id": id, "title": title });
    body["body"] = if verdicts.is_empty() {
        let question = dialog["question"].as_str().filter(|_| asks);
        let state = if session["state"] == "error" {
            "Failed"
        } else {
            "Needs you"
        };
        let said = text("lastSnippet").filter(|_| !asks || state == "Failed");
        let otherwise = if asks { state } else { "Done" };
        cut(question.or(said).unwrap_or(otherwise), 200).into()
    } else {
        // In full: it is what the two buttons are about
        let lines = dialog["detail"].as_array().into_iter().flatten();
        let lines = lines.filter_map(Value::as_str);
        let title = dialog["title"].as_str().map(|t| cut(t, 60));
        let all: Vec<String> = title.into_iter().chain(lines.map(str::to_string)).collect();
        body["dialog"] = dialog["id"].clone();
        body["verdicts"] = verdicts.into();
        all.join("\n").into()
    };
    Notice {
        body,
        topic: URL_SAFE_NO_PAD.encode(&Sha256::digest(id.as_bytes())[..24]),
        ttl: if asks { TTL_ASKS } else { TTL_DONE },
        urgent: asks,
    }
}

/// `Allow` and `Deny` with what the daemon takes for them, where the page's
/// list has them: see `verdicts` in `web/src/lib/sessions.svelte.ts`. Only for
/// a dialog that has a name, so that the answer cannot reach another.
fn verdicts(dialog: &Value) -> Vec<Value> {
    let plain = || {
        dialog["id"].as_str()?;
        let filled = |key: &str| dialog[key].as_array().is_some_and(|all| !all.is_empty());
        if filled("questions") || dialog["warning"].is_string() {
            return None;
        }
        let detail: Vec<&str> = dialog["detail"]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let long: usize = detail.iter().map(|l| l.encode_utf16().count()).sum();
        let whole = detail.iter().all(|line| !line.contains('…'));
        if detail.is_empty() || detail.len() > 5 || long > 240 || !whole {
            return None;
        }
        let options = dialog["options"].as_array()?;
        let says = |option: &Value, words: &[&str]| {
            let label = option["label"].as_str().unwrap_or_default();
            let end = label.find(|c: char| !c.is_ascii_alphanumeric() && c != '_');
            let first = &label[..end.unwrap_or(label.len())];
            words.iter().any(|word| first.eq_ignore_ascii_case(word))
        };
        let yes = options.first()?;
        let no = options
            .iter()
            .find(|o| says(o, &["no", "deny", "reject", "decline"]))?;
        if !says(yes, &["yes", "allow", "approve", "accept"]) {
            return None;
        }
        let action = |option: &Value| Some(format!("option:{}", option["key"].as_str()?));
        Some(vec![
            json!({ "title": "Allow", "action": action(yes)? }),
            json!({ "title": "Deny", "action": action(no)? }),
        ])
    };
    plain().unwrap_or_default()
}

/// Follows the hosts for as long as a browser wants to be told.
pub async fn watch(config: Arc<Config>, push: Arc<Push>, feed: Arc<Feed>) {
    loop {
        push.expire();
        if push.current(&config).is_empty() {
            push.changed.notified().await;
            continue;
        }
        let _listening = feed.listen();
        let mut changes = feed.changes();
        let mut seen = feed.world().since("");
        let mut bell = Bell {
            since: now(),
            ..Bell::default()
        };
        // An app may have had the hosts followed already
        let all = feed.world().sessions();
        bell.ring(&all, now());
        loop {
            let end = push.next_end().unwrap_or(3600).min(3600);
            tokio::select! {
                changed = changes.changed() => if changed.is_err() { return },
                _ = push.changed.notified() => {
                    if push.current(&config).is_empty() {
                        break;
                    }
                    continue;
                }
                _ = sleep(Duration::from_secs(end + 1)) => {
                    push.expire();
                    continue;
                }
            }
            // Most changes are only what an agent last said
            if feed.world().waiting(&seen) != Some(true) {
                continue;
            }
            sleep(SETTLE).await;
            changes.mark_unchanged();
            let all = {
                let world = feed.world();
                seen.fill(world.last());
                world.sessions()
            };
            for (notice, n, last) in bell.ring(&all, now()) {
                for to in push.current(&config) {
                    let sending = push.clone().deliver(to, notice.clone(), n, last.clone());
                    tokio::spawn(sending);
                }
            }
        }
    }
}

fn unknown() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn wrong(why: &'static str) -> Response {
    let body = json!({ "code": "push_unsupported", "message": why });
    (StatusCode::BAD_REQUEST, Json(body)).into_response()
}

fn failed(error: io::Error) -> Response {
    tracing::warn!(%error, "push");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// `GET /push`: the key a browser subscribes with; `null` where there is no push.
pub async fn about(State(config): State<Arc<Config>>) -> Response {
    let key = config.push.as_ref().map(|p| public(&p.key));
    Json(json!({ "key": key.map(|k| URL_SAFE_NO_PAD.encode(k)) })).into_response()
}

/// What a browser makes of its subscription as JSON.
#[derive(Deserialize)]
pub struct Asked {
    endpoint: String,
    keys: Keys,
}

#[derive(Deserialize)]
struct Keys {
    p256dh: String,
    auth: String,
}

/// `POST /push/subscribe`
pub async fn subscribe(
    State(config): State<Arc<Config>>,
    headers: HeaderMap,
    Json(asked): Json<Asked>,
) -> Response {
    let Some(push) = &config.push else {
        return unknown();
    };
    if push.accepts(&asked.endpoint).is_none() {
        return wrong("This browser's push service is not known here.");
    }
    let key = decode(&asked.keys.p256dh).filter(|k| PublicKey::from_sec1_bytes(k).is_ok());
    let secret = decode(&asked.keys.auth).filter(|s| s.len() == 16);
    let (Some(key), Some(secret)) = (key.filter(|k| k.len() == 65), secret) else {
        return wrong("The browser's keys are not right.");
    };
    let session = auth::session(&config, &headers);
    let user = match &session {
        Some(session) => session.user.clone(),
        None if config.login.is_some() => return StatusCode::UNAUTHORIZED.into_response(),
        // The guard has checked it
        None => headers
            .get("remote-user")
            .and_then(|user| user.to_str().ok())
            .unwrap_or_default()
            .into(),
    };
    let new = Subscription {
        endpoint: asked.endpoint,
        p256dh: URL_SAFE_NO_PAD.encode(key),
        auth: URL_SAFE_NO_PAD.encode(secret),
        user,
        sign_in: session.map(|s| (s.sign_in(), s.expires())),
    };
    let saved = push.change(|all| {
        let same = |s: &Subscription| {
            (&s.endpoint, &s.p256dh, &s.auth, &s.user, &s.sign_in)
                == (
                    &new.endpoint,
                    &new.p256dh,
                    &new.auth,
                    &new.user,
                    &new.sign_in,
                )
        };
        if all.iter().any(same) {
            return false;
        }
        all.retain(|s| s.endpoint != new.endpoint);
        if all.len() >= MAX {
            all.remove(0);
        }
        all.push(new);
        true
    });
    match saved {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failed(error),
    }
}

#[derive(Deserialize)]
pub struct Which {
    endpoint: String,
}

/// `POST /push/unsubscribe`. Who knows the address is the browser it is of.
pub async fn unsubscribe(State(config): State<Arc<Config>>, Json(which): Json<Which>) -> Response {
    let Some(push) = &config.push else {
        return unknown();
    };
    match push.drop_where(|s| s.endpoint == which.endpoint) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => failed(error),
    }
}

/// `POST /push/test`: one to the browser that asks, and how it went.
pub async fn test(State(config): State<Arc<Config>>, Json(which): Json<Which>) -> Response {
    let Some(push) = &config.push else {
        return unknown();
    };
    let to = push
        .current(&config)
        .into_iter()
        .find(|s| s.endpoint == which.endpoint);
    let refused = |status: StatusCode, why: String| {
        (
            status,
            Json(json!({ "code": "push_failed", "message": why })),
        )
            .into_response()
    };
    let Some(to) = to else {
        let why = "This browser is not subscribed. Turn the bell off and on again.";
        return refused(StatusCode::CONFLICT, why.into());
    };
    let notice = Notice {
        body: json!({ "title": "Notifications work", "body": "Agents reach you like this.", "test": true }),
        topic: "test".into(),
        ttl: 60,
        urgent: true,
    };
    match push.send(&to, &notice).await {
        Sent::Done => StatusCode::NO_CONTENT.into_response(),
        Sent::Gone => refused(
            StatusCode::CONFLICT,
            "The browser has ended its subscription. Turn the bell off and on again.".into(),
        ),
        Sent::Later(why) | Sent::Refused(why) => refused(
            StatusCode::BAD_GATEWAY,
            format!("The push service did not take it: {why}."),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section 5 of RFC 8291.
    #[test]
    fn encrypts_as_the_standard_does() {
        let bytes = |text: &str| decode(text).unwrap();
        let ours = SecretKey::from_slice(&bytes(RFC_SENDER)).unwrap();
        let message = encrypt(
            b"When I grow up, I want to be a watermelon",
            0,
            &bytes(concat!(
                "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcx",
                "aOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"
            )),
            &bytes("BTBZMqHH6r4Tts7J_aSIgg"),
            &ours,
            bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
        );
        assert_eq!(
            URL_SAFE_NO_PAD.encode(message.unwrap()),
            concat!(
                "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml",
                "mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT",
                "pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
            )
        );
    }

    /// The example's own, public key material.
    const RFC_SENDER: &str = "yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw";

    #[test]
    fn signs_what_the_push_service_checks() {
        use p256::ecdsa::VerifyingKey;
        use p256::ecdsa::signature::Verifier;
        let key = new_key().unwrap();
        let header = authorization(&key, "https://push.example", 123);
        let (token, public) = header
            .strip_prefix("vapid t=")
            .and_then(|rest| rest.split_once(", k="))
            .unwrap();
        let (text, signature) = token.rsplit_once('.').unwrap();
        let key = VerifyingKey::from_sec1_bytes(&decode(public).unwrap()).unwrap();
        let signature = Signature::from_slice(&decode(signature).unwrap()).unwrap();
        key.verify(text.as_bytes(), &signature).unwrap();
        let claims = decode(text.split_once('.').unwrap().1).unwrap();
        let claims: Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(
            (&claims["aud"], &claims["exp"]),
            (&"https://push.example".into(), &123.into())
        );
    }

    #[test]
    fn calls_no_address_but_those_of_the_push_services() {
        let known = |url: &str| Url::parse(url).ok().and_then(|url| service(&url));
        for good in [
            "https://fcm.googleapis.com/fcm/send/x",
            "https://updates.push.services.mozilla.com/wpush/v2/x",
            "https://web.push.apple.com/x",
            "https://wns2-db5p.notify.windows.com/w/?token=x",
        ] {
            assert!(known(good).is_some(), "{good}");
        }
        for bad in [
            "http://fcm.googleapis.com/fcm/send/x",
            "https://fcm.googleapis.com:8443/x",
            "https://fcm.googleapis.com@127.0.0.1/x",
            "https://a:b@fcm.googleapis.com/x",
            "https://evil-fcm.googleapis.com/x",
            "https://storage.googleapis.com/x",
            "https://evilpush.apple.com/x",
            "https://web.push.apple.com.evil.example/x",
            "https://127.0.0.1/x",
            "file:///etc/passwd",
        ] {
            assert_eq!(known(bad), None, "{bad}");
        }
    }

    fn at(state: &str, since: u64) -> Vec<Value> {
        vec![
            json!({ "id": "claude:a", "state": state, "since": since, "title": "A", "lastSnippet": "It works." }),
        ]
    }

    #[test]
    fn rings_for_what_is_new() {
        let mut bell = Bell {
            since: 1000,
            ..Bell::default()
        };
        let mut rings = |state: &str, since, now| {
            let rung = bell.ring(&at(state, since), now);
            rung.first()
                .map(|(notice, n, _)| (notice.body["body"].as_str().unwrap().to_string(), *n))
        };
        assert_eq!(
            rings("waiting", 1001, 1001),
            None,
            "nobody knows since when"
        );
        assert_eq!(rings("working", 1002, 1002), None);
        assert_eq!(rings("working", 1002, 1003), None);
        assert_eq!(rings("done", 1004, 1004), Some(("It works.".into(), 2)));
        assert_eq!(rings("idle", 1005, 1005), None);
        assert_eq!(rings("done", 1006, 1006), None, "it did not work before");
        assert_eq!(rings("waiting", 1007, 1007), Some(("Needs you".into(), 5)));
        assert_eq!(rings("error", 1008, 1008), Some(("It works.".into(), 6)));
        assert_eq!(
            rings("waiting", 999, 1009),
            None,
            "from before this started"
        );
        assert_eq!(rings("working", 1010, 1010), None);
        assert_eq!(rings("done", 1011, 9000), None, "the host was away");
    }

    #[test]
    fn a_question_can_be_answered_where_the_list_lets_one() {
        let dialog = json!({
            "id": "d1", "title": "Bash command", "question": "Do you want to proceed?",
            "detail": ["git push"],
            "options": [{ "key": "1", "label": "Yes" }, { "key": "2", "label": "Yes, always" }, { "key": "3", "label": "No, and say why" }],
        });
        let session = json!({ "state": "waiting", "title": "A", "dialog": dialog });
        let body = notice("far/claude:a", &session, true).body;
        assert_eq!(body["title"], "A on far");
        assert_eq!(body["body"], "Bash command\ngit push");
        assert_eq!(body["dialog"], "d1");
        assert_eq!(
            body["verdicts"],
            json!([{ "title": "Allow", "action": "option:1" }, { "title": "Deny", "action": "option:3" }])
        );
        let without = |key: &str, value: Value| {
            let mut dialog = dialog.clone();
            dialog[key] = value;
            verdicts(&dialog).is_empty()
        };
        assert!(
            without("id", Value::Null),
            "it could reach another question"
        );
        assert!(without("warning", "careful".into()));
        assert!(without("questions", json!([{}])));
        assert!(without("detail", json!([])) && without("detail", json!(["x".repeat(241)])));
        assert!(without("detail", json!(["cut off…"])));
        assert!(without(
            "options",
            json!([{ "key": "1", "label": "Yesterday" }, { "key": "2", "label": "No" }])
        ));
        assert!(without(
            "options",
            json!([{ "key": "1", "label": "Yes" }, { "key": "2", "label": "Not now" }])
        ));
    }

    #[test]
    fn a_message_fits_and_a_topic_is_allowed() {
        let long = "ü".repeat(5000);
        let session = json!({ "state": "done", "title": long, "lastSnippet": long });
        let notice = notice("claude:a", &session, false);
        assert!(notice.body.to_string().len() < 1500);
        assert_eq!(notice.topic.len(), 32);
    }

    #[test]
    fn keeps_subscriptions_with_their_sign_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("push.json");
        let push = Push::new(path.clone(), None).unwrap();
        for id in ["one", "two"] {
            let new = Subscription {
                endpoint: format!("https://fcm.googleapis.com/{id}"),
                p256dh: String::new(),
                auth: String::new(),
                user: "alice".into(),
                sign_in: Some((id.into(), now() + 60)),
            };
            push.change(|all| {
                all.push(new);
                true
            })
            .unwrap();
        }
        push.end("one");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&path).unwrap().permissions(),
        );
        assert_eq!(mode & 0o777, 0o600);
        let again = Push::new(path, None).unwrap();
        assert_eq!(
            public(&again.key),
            public(&push.key),
            "browsers know this key"
        );
        let left: Vec<_> = again
            .kept()
            .subscriptions
            .iter()
            .map(|s| s.endpoint.clone())
            .collect();
        assert_eq!(left, ["https://fcm.googleapis.com/two"]);
    }
}
