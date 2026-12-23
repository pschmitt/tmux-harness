//! The web gateway of tmux-harness: a page, and the part of the daemon's API
//! that the page uses, and terminals. See `docs/web.md`.
//!
//! Who reaches this API can type into the user's terminals, so the gateway
//! adds the checks the daemon's socket does not need: the request must name a
//! host we serve, come from our own page and be signed in: with OpenID
//! Connect here, or at a login proxy that names the user.

mod assets;
pub mod auth;
pub mod font;
mod guard;
pub mod listen;
mod proxy;
pub mod remote;
mod term;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, get, post};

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
    /// Other hosts whose agents and terminals the page shows too.
    pub remotes: Vec<Arc<remote::Remote>>,
    /// The font of the terminals; empty: the page's own.
    pub font: Vec<font::Face>,
}

pub fn router(config: Config) -> Router {
    let config = Arc::new(config);
    let routes = Router::new()
        .route("/hosts", get(remote::list))
        .route("/v1/{*rest}", any(proxy::forward))
        .route("/term/windows", get(term::list).post(term::create))
        .route("/term/{window}/ws", any(term::attach))
        .route("/fonts", get(font::list))
        .route("/fonts/{name}", get(font::file))
        .route("/auth/login", get(auth::login))
        .route("/auth/callback", get(auth::callback))
        .route("/auth/session", get(auth::who))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/signed-out", get(auth::signed_out))
        .route("/auth/style.css", get(auth::style))
        .fallback(get(assets::serve))
        .layer(from_fn_with_state(config.clone(), guard::check))
        .with_state(config.clone());
    // Around the routes, which are chosen by what this leaves of the path
    Router::new()
        .fallback_service(routes)
        .layer(from_fn_with_state(config, remote::route))
}
