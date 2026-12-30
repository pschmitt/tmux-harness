//! Sign-in with an OpenID Connect provider: the authorization code flow with
//! PKCE, `state` and `nonce`, for a public client.
//!
//! Nothing is kept here: a sign-in in progress and the session are cookies
//! signed with a key on disk. So nobody can fill the memory with sign-ins
//! they never finish, and a restart signs nobody out.

use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use openidconnect::core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata};
use openidconnect::{
    AuthorizationCode, ClientId, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, TokenResponse, reqwest,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::Mutex;

use crate::Config;
use crate::apps::hash;

const CALLBACK: &str = "/auth/callback";
const SESSION: &str = "tmux-harness-session";
const FLOW: &str = "tmux-harness-sign-in";
const FLOW_AGE: u64 = 600;
/// What the app is given to fetch its session with.
const HANDOFF: &str = "tmux-harness-app-sign-in";
/// For the tap that hands it over, and the way to the app.
const HANDOFF_AGE: u64 = 120;
/// The apps that show this page, by the name each gives in `/auth/app`: what they are called
/// and where they listen. A sign-in is handed to no other address. The first one is the
/// Android app (`android/`), which gives no name.
const APPS: [(&str, &str, &str); 2] = [
    (
        "",
        "the tmux-harness app",
        "dev.pschmitt.tmuxharness:/signed-in",
    ),
    ("termuxpp", "TermuxPP", "dev.pschmitt.termux:/signed-in"),
];
/// How long the provider's endpoints and keys are taken as known.
const PROVIDER_AGE: Duration = Duration::from_secs(600);

pub struct Login {
    issuer: IssuerUrl,
    client: ClientId,
    group: String,
    group_scope: String,
    key: [u8; 32],
    /// How long a sign-in lasts, in seconds.
    session_age: u64,
    http: reqwest::Client,
    provider: Mutex<Option<(CoreProviderMetadata, Instant)>>,
    /// The handoffs that were used, until they would have expired anyway.
    used: std::sync::Mutex<Vec<(String, u64)>>,
}

#[derive(Serialize, Deserialize)]
pub struct Session {
    pub user: String,
    expires: u64,
    /// Tells two sign-ins of a user apart; older sessions have none.
    #[serde(default)]
    id: String,
}

impl Session {
    /// A name for this sign-in that does not let anyone in.
    pub fn sign_in(&self) -> String {
        let all = format!("{}\0{}\0{}", self.user, self.expires, self.id);
        URL_SAFE_NO_PAD.encode(Sha256::digest(all.as_bytes()))
    }

    pub fn expires(&self) -> u64 {
        self.expires
    }
}

/// A sign-in in progress.
#[derive(Serialize, Deserialize)]
struct Flow {
    state: String,
    nonce: String,
    verifier: String,
    expires: u64,
    /// It is an app that signs in: its own challenge.
    #[serde(default)]
    app: Option<String>,
    /// Which one, by its name in `APPS`.
    #[serde(default)]
    name: String,
}

/// Stands for a finished sign-in, for the app that began it.
#[derive(Serialize, Deserialize)]
struct Handoff {
    user: String,
    /// The hash of a secret that only this app knows.
    challenge: String,
    id: String,
    expires: u64,
}

trait Expires {
    fn expires(&self) -> u64;
}
impl Expires for Session {
    fn expires(&self) -> u64 {
        self.expires
    }
}
impl Expires for Flow {
    fn expires(&self) -> u64 {
        self.expires
    }
}
impl Expires for Handoff {
    fn expires(&self) -> u64 {
        self.expires
    }
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

impl Login {
    /// `group`: the one a user must be in. `key`: the file with the signing
    /// key, made when it is missing. `days`: how long a sign-in lasts.
    pub fn new(
        issuer: &str,
        client: String,
        group: String,
        group_scope: String,
        key: &Path,
        days: u16,
    ) -> Result<Arc<Self>, Failure> {
        let issuer = IssuerUrl::new(issuer.into())?;
        let loopback = matches!(issuer.url().host_str(), Some("localhost" | "127.0.0.1"));
        if issuer.url().scheme() != "https" && !loopback {
            return Err("the issuer must be https".into());
        }
        if client.is_empty() || group.is_empty() {
            return Err("the client and the group must not be empty".into());
        }
        Ok(Arc::new(Self {
            issuer,
            client: ClientId::new(client),
            group,
            group_scope,
            key: signing_key(key).map_err(|e| format!("{}: {e}", key.display()))?,
            session_age: u64::from(days) * 24 * 3600,
            // The provider's endpoints answer themselves; a redirect could lead anywhere
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()?,
            provider: Mutex::new(None),
            used: Default::default(),
        }))
    }

    /// Tells whether another gateway signs with the same key, and nothing of the key.
    pub fn fingerprint(&self) -> String {
        let mac = self.mac("same key", "").finalize().into_bytes();
        URL_SAFE_NO_PAD.encode(mac)
    }

    fn mac(&self, name: &str, payload: &str) -> Hmac<Sha256> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC takes any key");
        // With the cookie's name, so that one cannot pass for the other
        mac.update(name.as_bytes());
        mac.update(b"=");
        mac.update(payload.as_bytes());
        mac
    }

    fn seal(&self, name: &str, value: &impl Serialize) -> String {
        let json = serde_json::to_vec(value).expect("plain data");
        let payload = URL_SAFE_NO_PAD.encode(json);
        let mac = self.mac(name, &payload).finalize().into_bytes();
        format!("{payload}.{}", URL_SAFE_NO_PAD.encode(mac))
    }

    fn unseal<T: DeserializeOwned + Expires>(&self, name: &str, sealed: &str) -> Option<T> {
        let (payload, mac) = sealed.split_once('.')?;
        let mac = URL_SAFE_NO_PAD.decode(mac).ok()?;
        self.mac(name, payload).verify_slice(&mac).ok()?;
        let value: T = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()?;
        (value.expires() > now()).then_some(value)
    }

    fn cookie<T: DeserializeOwned + Expires>(&self, headers: &HeaderMap, name: &str) -> Option<T> {
        let full = full_name(name, https(headers));
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|pair| pair.trim().split_once('='))
            .filter(|(n, _)| *n == full)
            .find_map(|(_, value)| self.unseal(name, value))
    }

    /// Endpoints and keys. `fresh`: not those from before, as keys change.
    async fn provider(&self, fresh: bool) -> Result<CoreProviderMetadata, Failure> {
        let mut known = self.provider.lock().await;
        if let Some((metadata, since)) = &*known {
            let limit = if fresh {
                Duration::from_secs(30)
            } else {
                PROVIDER_AGE
            };
            if since.elapsed() < limit {
                return Ok(metadata.clone());
            }
        }
        let metadata = CoreProviderMetadata::discover_async(self.issuer.clone(), &self.http)
            .await
            .map_err(|e| format!("the provider's configuration: {}", chain(&e)))?;
        *known = Some((metadata.clone(), Instant::now()));
        Ok(metadata)
    }

    async fn begin(&self, callback: RedirectUrl) -> Result<(String, Flow), Failure> {
        let client = CoreClient::from_provider_metadata(
            self.provider(false).await?,
            self.client.clone(),
            None,
        )
        .set_redirect_uri(callback);
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .add_scope(Scope::new("profile".into()))
            .add_scope(Scope::new(self.group_scope.clone()))
            .url();
        let flow = Flow {
            state: state.into_secret(),
            nonce: nonce.secret().clone(),
            verifier: verifier.into_secret(),
            expires: now() + FLOW_AGE,
            app: None,
            name: String::new(),
        };
        Ok((url.into(), flow))
    }

    /// The user of a handoff, once, and only for the one with the secret.
    fn redeem(&self, code: &str, verifier: &str) -> Option<String> {
        let handoff: Handoff = self.unseal(HANDOFF, code)?;
        if hash(verifier) != handoff.challenge {
            return None;
        }
        let mut used = self.used.lock().unwrap_or_else(|e| e.into_inner());
        used.retain(|(_, expires)| *expires > now());
        if used.iter().any(|(id, _)| *id == handoff.id) {
            return None;
        }
        used.push((handoff.id, handoff.expires));
        Some(handoff.user)
    }

    /// The cookie of a new session.
    fn start(&self, user: String, headers: &HeaderMap) -> HeaderValue {
        let expires = now() + self.session_age;
        let id = crate::apps::random::<9>().unwrap_or_default();
        let sealed = self.seal(SESSION, &Session { user, expires, id });
        set_cookie(SESSION, &sealed, self.session_age, headers)
    }

    /// The user the code stands for, and their groups.
    async fn finish(
        &self,
        callback: RedirectUrl,
        code: String,
        flow: Flow,
    ) -> Result<(String, Vec<String>), Failure> {
        let client = CoreClient::from_provider_metadata(
            self.provider(false).await?,
            self.client.clone(),
            None,
        )
        .set_redirect_uri(callback);
        let answer = client
            .exchange_code(AuthorizationCode::new(code))?
            .set_pkce_verifier(PkceCodeVerifier::new(flow.verifier))
            .request_async(&self.http)
            .await
            .map_err(|e| format!("the code: {}", chain(&e)))?;
        let token = answer.id_token().ok_or("the provider sent no ID token")?;
        let nonce = Nonce::new(flow.nonce);
        // A code works once, so with keys that changed only the check is done again
        let claims = match token.claims(&client.id_token_verifier(), &nonce) {
            Ok(claims) => claims.clone(),
            Err(_) => {
                let fresh = self.provider(true).await?;
                let client = CoreClient::from_provider_metadata(fresh, self.client.clone(), None);
                token
                    .claims(&client.id_token_verifier(), &nonce)
                    .map_err(|e| format!("the ID token: {}", chain(&e)))?
                    .clone()
            }
        };
        let user = claims
            .preferred_username()
            .ok_or("the ID token names no user")?
            .to_string();
        Ok((user, groups(&token.to_string())))
    }
}

/// The session of a request, if its user is still one of those let in.
pub fn session(config: &Config, headers: &HeaderMap) -> Option<Session> {
    let session: Session = config.login.as_ref()?.cookie(headers, SESSION)?;
    allowed(config, &session.user).then_some(session)
}

pub fn allowed(config: &Config, user: &str) -> bool {
    config.users.is_empty() || config.users.iter().any(|u| u == user)
}

/// What is served to those who are not signed in.
pub fn public(path: &str) -> bool {
    const ICONS: [&str; 6] = [
        "/favicon.svg",
        "/logo.svg",
        "/icon-192.png",
        "/icon-512.png",
        "/icon-maskable.png",
        "/apple-touch-icon.png",
    ];
    // A browser fetches what installs the page without the session
    path.starts_with("/auth/") || path == "/app.webmanifest" || ICONS.contains(&path)
}

/// The answer to a request without a session: a page goes to the sign-in.
pub fn challenge(req: &Request) -> Response {
    let page = req.method() == Method::GET && req.uri().path() == "/";
    if page {
        return go("/auth/login", []);
    }
    (StatusCode::UNAUTHORIZED, "Signed out.").into_response()
}

pub async fn login(State(config): State<Arc<Config>>, headers: HeaderMap) -> Response {
    let Some(login) = &config.login else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if session(&config, &headers).is_some() {
        return go("/", []);
    }
    begin(login, &headers, None).await
}

#[derive(Deserialize)]
pub struct FromApp {
    #[serde(default)]
    challenge: String,
    #[serde(default)]
    app: String,
}

/// The sign-in of the Android app, in the phone's browser: a WebView has none of its
/// passwords and passkeys. It always goes to the provider, whoever is signed in here,
/// so that no session can prolong itself this way.
pub async fn app(
    State(config): State<Arc<Config>>,
    Query(FromApp { challenge, app }): Query<FromApp>,
    headers: HeaderMap,
) -> Response {
    let Some(login) = config.login.as_ref().filter(|_| config.app_sign_in) else {
        return page(
            StatusCode::NOT_FOUND,
            "The app cannot sign in here",
            "Its server has to allow that first: start tmux-harness-web with --app-sign-in.",
        );
    };
    // 32 bytes, as `hash` writes them
    let fine = challenge.len() == 43 && URL_SAFE_NO_PAD.decode(&challenge).is_ok();
    if !fine || known(&app).is_none() {
        return page(
            StatusCode::BAD_REQUEST,
            "This is not how the app signs in",
            "Start again in the app.",
        );
    }
    begin(login, &headers, Some((challenge, app))).await
}

fn known(name: &str) -> Option<(&'static str, &'static str)> {
    let (_, title, address) = APPS.iter().find(|(known, ..)| *known == name)?;
    Some((title, address))
}

/// `app`: the challenge and the name of the app that signs in.
async fn begin(login: &Login, headers: &HeaderMap, app: Option<(String, String)>) -> Response {
    let started = match callback_url(headers) {
        Ok(url) => login.begin(url).await,
        Err(e) => Err(e),
    };
    match started {
        Ok((url, mut flow)) => {
            if let Some((challenge, name)) = app {
                flow.app = Some(challenge);
                flow.name = name;
            }
            let sealed = login.seal(FLOW, &flow);
            go(&url, [set_cookie(FLOW, &sealed, FLOW_AGE, headers)])
        }
        Err(error) => {
            tracing::warn!(%error, "sign-in could not start");
            page(
                StatusCode::BAD_GATEWAY,
                "The sign-in service does not answer",
                "Try again in a moment.",
            )
        }
    }
}

#[derive(Deserialize)]
pub struct Answer {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

pub async fn callback(
    State(config): State<Arc<Config>>,
    Query(answer): Query<Answer>,
    headers: HeaderMap,
) -> Response {
    let Some(login) = &config.login else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let flow = login
        .cookie::<Flow>(&headers, FLOW)
        .filter(|flow| answer.state.as_ref() == Some(&flow.state));
    let Some(flow) = flow else {
        // Another tab may have signed in meanwhile
        if session(&config, &headers).is_some() {
            return go("/", []);
        }
        return page(
            StatusCode::BAD_REQUEST,
            "This sign-in has expired",
            "It was started too long ago, or in another tab.",
        );
    };
    let refused = || {
        page(
            StatusCode::FORBIDDEN,
            "This account has no access",
            "Whoever gets in can run commands on this machine, so only its owner may.",
        )
    };
    let app = flow.app.clone().zip(known(&flow.name));
    let code = match (answer.code, answer.error) {
        (Some(code), None) => code,
        (_, error) => {
            tracing::warn!(?error, "the provider refused the sign-in");
            return refused();
        }
    };
    let signed_in = match callback_url(&headers) {
        Ok(url) => login.finish(url, code, flow).await,
        Err(e) => Err(e),
    };
    let (user, groups) = match signed_in {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(%error, "sign-in failed");
            return page(
                StatusCode::BAD_GATEWAY,
                "The sign-in did not work",
                "The answer of the sign-in service could not be checked.",
            );
        }
    };
    if !is_in(&login.group, &groups) || !allowed(&config, &user) {
        tracing::warn!(user, ?groups, "sign-in refused");
        return refused();
    }
    let over = set_cookie(FLOW, "", 0, &headers);
    if let Some((challenge, app)) = app {
        return hand_over(login, user, challenge, app, over);
    }
    tracing::info!(user, "signed in");
    let session = login.start(user, &headers);
    go("/", [session, over])
}

/// Asks before the app gets in: with a session at the provider all before this happens
/// without a tap, and another app could have started it. The browser itself stays as it is.
fn hand_over(
    login: &Login,
    user: String,
    challenge: String,
    (title, address): (&str, &str),
    over: HeaderValue,
) -> Response {
    let Ok(id) = crate::apps::random::<16>() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let handoff = Handoff {
        user,
        challenge,
        id,
        expires: now() + HANDOFF_AGE,
    };
    let to = format!("{address}?code={}", login.seal(HANDOFF, &handoff));
    let mut response = page_with(
        StatusCode::OK,
        "Sign in to the app?",
        &format!(
            "Go on only if you have just started this in {title}. It can then do all that this page can, and run commands on your computers."
        ),
        (&to, "Continue in the app"),
    );
    response.headers_mut().append(header::SET_COOKIE, over);
    response
}

#[derive(Deserialize)]
pub struct Redeem {
    code: String,
    verifier: String,
}

/// The app fetches its session: with the code that came through the browser, and the
/// secret that never left the app.
pub async fn app_session(
    State(config): State<Arc<Config>>,
    headers: HeaderMap,
    axum::Json(ask): axum::Json<Redeem>,
) -> Response {
    let Some(login) = config.login.as_ref().filter(|_| config.app_sign_in) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let user = login
        .redeem(&ask.code, &ask.verifier)
        .filter(|user| allowed(&config, user));
    let Some(user) = user else {
        tracing::warn!("an app's sign-in was refused");
        return (StatusCode::FORBIDDEN, "This sign-in has expired.").into_response();
    };
    tracing::info!(user, "signed in to the app");
    let cookie = login.start(user, &headers);
    let headers = [
        (header::SET_COOKIE, cookie),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
    ];
    (StatusCode::NO_CONTENT, headers).into_response()
}

/// Who is signed in, for the page. 204: there is no sign-in here.
pub async fn who(State(config): State<Arc<Config>>, headers: HeaderMap) -> Response {
    if config.login.is_none() {
        return StatusCode::NO_CONTENT.into_response();
    }
    match session(&config, &headers) {
        Some(session) => axum::Json(serde_json::json!({ "user": session.user })).into_response(),
        None => (StatusCode::UNAUTHORIZED, "Signed out.").into_response(),
    }
}

/// Ends the session of this browser; the provider's own goes on.
pub async fn logout(State(config): State<Arc<Config>>, headers: HeaderMap) -> Response {
    if let (Some(push), Some(session)) = (&config.push, session(&config, &headers)) {
        push.end(&session.sign_in());
    }
    let cookie = set_cookie(SESSION, "", 0, &headers);
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

pub async fn signed_out() -> Response {
    page(StatusCode::OK, "Signed out", "The agents keep running.")
}

pub async fn style() -> Response {
    let css = include_str!("auth.css");
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], css).into_response()
}

fn page(status: StatusCode, title: &str, text: &str) -> Response {
    page_with(status, title, text, ("/auth/login", "Sign in"))
}

fn page_with(status: StatusCode, title: &str, text: &str, (to, act): (&str, &str)) -> Response {
    let html = format!(
        "<!doctype html><html lang=en><meta charset=utf-8>\
         <meta name=viewport content=\"width=device-width,initial-scale=1\">\
         <title>{title}</title><link rel=icon href=/favicon.svg?3><link rel=stylesheet href=/auth/style.css>\
         <main><img src=/logo.svg alt=\"\" width=72 height=72><h1>{title}</h1><p>{text}</p>\
         <a href=\"{to}\">{act}</a></main>"
    );
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (status, headers, html).into_response()
}

fn go<const N: usize>(to: &str, cookies: [HeaderValue; N]) -> Response {
    let mut response = StatusCode::SEE_OTHER.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(to) = to.parse() {
        headers.insert(header::LOCATION, to);
    }
    for cookie in cookies {
        headers.append(header::SET_COOKIE, cookie);
    }
    response
}

/// `Host` is one we serve: the guard has checked it.
fn callback_url(headers: &HeaderMap) -> Result<RedirectUrl, Failure> {
    let host = headers.get(header::HOST).ok_or("no host")?.to_str()?;
    let scheme = if https(headers) { "https" } else { "http" };
    Ok(RedirectUrl::new(format!("{scheme}://{host}{CALLBACK}"))?)
}

fn https(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .is_some_and(|proto| proto == "https")
}

/// Browsers take a `__Host-` cookie only from this very host, over HTTPS.
fn full_name(name: &str, https: bool) -> String {
    format!("{}{name}", if https { "__Host-" } else { "" })
}

/// `Lax`: the way back from the provider is a navigation from another site.
fn set_cookie(name: &str, value: &str, age: u64, headers: &HeaderMap) -> HeaderValue {
    let https = https(headers);
    let name = full_name(name, https);
    let secure = if https { "; Secure" } else { "" };
    format!("{name}={value}; Max-Age={age}; Path=/; HttpOnly; SameSite=Lax{secure}")
        .parse()
        .expect("base64 and names of ours")
}

/// The `groups` of an ID token whose signature was checked.
fn groups(jwt: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct Claims {
        #[serde(default)]
        groups: Vec<String>,
    }
    jwt.split('.')
        .nth(1)
        .and_then(|payload| URL_SAFE_NO_PAD.decode(payload).ok())
        .and_then(|json| serde_json::from_slice::<Claims>(&json).ok())
        .map_or(Vec::new(), |claims| claims.groups)
}

/// Kanidm names a group with its domain (`name@id.example.org`) or without.
fn is_in(group: &str, groups: &[String]) -> bool {
    groups.iter().any(|g| {
        g == group || (!group.contains('@') && g.split_once('@').is_some_and(|(g, _)| g == group))
    })
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn chain(error: &dyn std::error::Error) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(error) = source {
        text = format!("{text}: {error}");
        source = error.source();
    }
    text
}

fn signing_key(path: &Path) -> io::Result<[u8; 32]> {
    let mut key = [0; 32];
    match std::fs::read(path) {
        Ok(bytes) => {
            key = bytes
                .try_into()
                .map_err(|_| io::Error::other("not a key of 32 bytes"))?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            std::fs::File::open("/dev/urandom")?.read_exact(&mut key)?;
            let new = path.with_extension("new");
            let _ = std::fs::remove_file(&new);
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&new)?;
            file.write_all(&key)?;
            file.sync_all()?;
            std::fs::rename(&new, path)?;
        }
        Err(e) => return Err(e),
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_group_counts_with_its_domain_or_without() {
        let groups = |list: &[&str]| list.iter().map(|g| g.to_string()).collect::<Vec<_>>();
        assert!(is_in("agents", &groups(&["others", "agents"])));
        assert!(is_in("agents", &groups(&["agents@id.example.org"])));
        assert!(!is_in("agents", &groups(&["agents-guests", "x@agents"])));
        assert!(!is_in("agents", &[]));
        let full = "agents@id.example.org";
        assert!(!is_in(full, &groups(&["agents@evil.example"])));
    }

    #[test]
    fn cookies_hold_only_what_we_signed() {
        let dir = tempfile::tempdir().unwrap();
        let login = |file: &str| {
            let name = || "agents".to_string();
            let issuer = "https://id.example.org/agents";
            Login::new(issuer, name(), name(), name(), &dir.path().join(file), 30).unwrap()
        };
        let ours = login("key");
        let session = |expires| Session {
            user: "alice".into(),
            expires,
            id: String::new(),
        };
        let sealed = ours.seal(SESSION, &session(now() + 60));
        let user = |login: &Login, name, sealed: &str| {
            login.unseal::<Session>(name, sealed).map(|s| s.user)
        };
        assert_eq!(user(&ours, SESSION, &sealed), Some("alice".into()));
        // The key outlives a restart
        assert_eq!(user(&login("key"), SESSION, &sealed), Some("alice".into()));
        assert_eq!(user(&login("other"), SESSION, &sealed), None);
        assert_eq!(user(&ours, FLOW, &sealed), None);
        let (_, mac) = sealed.split_once('.').unwrap();
        let forged = URL_SAFE_NO_PAD.encode(r#"{"user":"bob","expires":99999999999}"#);
        assert_eq!(user(&ours, SESSION, &format!("{forged}.{mac}")), None);
        assert_eq!(user(&ours, SESSION, &format!("{forged}.")), None);
        let old = ours.seal(SESSION, &session(now() - 1));
        assert_eq!(user(&ours, SESSION, &old), None);
        // The browser keeps the cookie for as long as it counts here
        let cookie = ours.start("alice".into(), &HeaderMap::new());
        let cookie = cookie.to_str().unwrap();
        assert!(cookie.contains("; Max-Age=2592000;"), "{cookie}");
        let value = cookie.split_once('=').unwrap().1.split(';').next().unwrap();
        let left = ours.unseal::<Session>(SESSION, value).unwrap().expires - now();
        assert!((2_591_990..=2_592_000).contains(&left), "{left}");
    }
}
