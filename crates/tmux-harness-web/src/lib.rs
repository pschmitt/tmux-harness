//! The web gateway of tmux-harness: a page, and the part of the daemon's API
//! that the page uses, and terminals. See `docs/web.md`.
//!
//! Who reaches this API can type into the user's terminals, so the gateway
//! adds the checks the daemon's socket does not need: the request must name a
//! host we serve, come from our own page and be signed in: with OpenID
//! Connect here, or at a login proxy that names the user.

pub mod apps;
mod assets;
pub mod auth;
mod feed;
pub mod font;
mod guard;
pub mod listen;
pub mod looks;
pub mod peer;
mod proxy;
pub mod push;
pub mod remote;
pub mod speech;
mod stream;
mod term;
mod transfer;
mod world;

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, get, post};
use axum::{Extension, Json, Router};

#[derive(Clone)]
pub struct Config {
    /// The daemon's Unix socket.
    pub daemon: PathBuf,
    /// The tmux server's socket; `None`: the one tmux takes by itself.
    pub tmux: Option<PathBuf>,
    /// Host names the page is served under, besides the loopback ones.
    pub hosts: Vec<String>,
    /// The users let in; empty: all that the sign-in lets through. Without
    /// `login`, a login proxy names them in `Remote-User`.
    pub users: Vec<String>,
    pub login: Option<Arc<auth::Login>>,
    /// The Android app may sign in through the phone's browser. Needs `login`.
    pub app_sign_in: bool,
    /// Apps that signed in with a code; none without `login`.
    pub apps: Option<Arc<apps::Apps>>,
    /// Notifications for browsers whose page is closed; `None`: there are none.
    pub push: Option<Arc<push::Push>>,
    /// Other hosts whose agents and terminals the page shows too.
    pub remotes: Vec<Arc<remote::Remote>>,
    /// What this host is called; `None`: only its daemon knows.
    pub name: Option<String>,
    /// The host whose ids are bare; `None`: this one. The same one on all
    /// gateways that share an address, so that an id means the same on each.
    pub unnamed: Option<String>,
    /// The icons and colours of the hosts, by their names.
    pub looks: looks::Looks,
    /// The other gateway under the same address.
    pub peer: Option<Arc<peer::Peer>>,
    /// The font of the terminals; empty: the page's own.
    pub font: Vec<font::Face>,
    /// The keys below a terminal on a touch screen, as TermuxPP's
    /// `extra-keys`; `None`: the page's own.
    pub keys: Option<serde_json::Value>,
    /// Turns speech into text; `None`: that is not offered, and has no route.
    pub speech: Option<Arc<speech::Speech>>,
    /// Where the moves to other hosts are noted; `None`: they end with us.
    pub moves: Option<PathBuf>,
}

pub fn router(config: Config) -> Router {
    let config = Arc::new(config);
    let feed = feed::Feed::new(config.clone());
    if let Some(push) = &config.push {
        tokio::spawn(push::watch(config.clone(), push.clone(), feed.clone()));
    }
    let moves = transfer::Moves::load(config.moves.clone(), config.peer.clone());
    if config.peer.is_some() {
        tokio::spawn(peer::run(config.clone(), moves.clone()));
    }
    transfer::take_up(&config, &moves);
    let speech = match config.speech {
        Some(_) => Router::new().route("/speech/ws", any(speech::open)),
        None => Router::new(),
    };
    let routes = speech
        .route("/hosts", get(remote::list))
        .route("/v1/{*rest}", any(proxy::forward))
        .route("/term/windows", get(term::list).post(term::create))
        .route("/term/{window}/ws", any(term::attach))
        .route("/term/{window}/close", post(term::close))
        .route("/moves", get(transfer::list).post(transfer::start))
        .route("/moves/plan", post(transfer::plan))
        .route("/moves/{id}/cancel", post(transfer::cancel))
        .route("/moves/{id}/again", post(transfer::again))
        .route("/moves/{id}/dismiss", post(transfer::dismiss))
        .route("/fonts", get(font::list))
        .route("/fonts/{name}", get(font::file))
        .route("/keys", get(keys))
        .route("/push", get(push::about))
        .route("/push/subscribe", post(push::subscribe))
        .route("/push/unsubscribe", post(push::unsubscribe))
        .route("/push/test", post(push::test))
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/session", get(auth::who))
        .route("/auth/app", get(auth::app))
        .route("/auth/app/session", post(auth::app_session))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/signed-out", get(auth::signed_out))
        .route("/auth/style.css", get(auth::style))
        .route("/auth/apps", get(apps::list))
        .route("/auth/apps/code", post(apps::code))
        .route("/auth/apps/{id}/revoke", post(apps::revoke))
        .route("/app/v1", get(apps::about))
        .route("/app/v1/pair", post(apps::pair))
        .route("/app/v1/unpair", post(apps::unpair))
        .route("/app/v1/stream", any(stream::open))
        .route("/app/v1/moves", get(transfer::list).post(transfer::start))
        .route("/app/v1/moves/plan", post(transfer::plan))
        .route("/app/v1/moves/{id}/cancel", post(transfer::cancel))
        .route("/app/v1/moves/{id}/again", post(transfer::again))
        .route("/app/v1/moves/{id}/dismiss", post(transfer::dismiss))
        .fallback(get(assets::serve))
        .layer(Extension(moves))
        .layer(Extension(feed))
        .layer(from_fn_with_state(config.clone(), guard::check))
        .with_state(config.clone());
    // Around the routes, which are chosen by what this leaves of the path
    Router::new()
        .fallback_service(routes)
        .layer(from_fn_with_state(config, remote::route))
}

async fn keys(State(config): State<Arc<Config>>) -> Json<Option<serde_json::Value>> {
    Json(config.keys.clone())
}
