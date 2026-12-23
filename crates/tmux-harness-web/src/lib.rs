//! The web gateway of tmux-harness: a page, and the part of the daemon's API
//! that the page uses, and terminals. See `docs/web.md`.
//!
//! Who reaches this API can type into the user's terminals, so the gateway
//! adds the checks the daemon's socket does not need: the request must name a
//! host we serve, come from our own page and, behind a login proxy, carry an
//! allowed user.

mod assets;
mod guard;
pub mod listen;
mod proxy;
mod term;

use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::middleware::from_fn_with_state;
use axum::routing::{any, get};

#[derive(Clone, Debug)]
pub struct Config {
    /// The daemon's Unix socket.
    pub daemon: PathBuf,
    /// The tmux server's socket; `None`: the one tmux takes by itself.
    pub tmux: Option<PathBuf>,
    /// Host names the page is served under, besides the loopback ones.
    pub hosts: Vec<String>,
    /// Users the login proxy may name in `Remote-User`; empty: not checked.
    pub users: Vec<String>,
}

pub fn router(config: Config) -> Router {
    let config = Arc::new(config);
    Router::new()
        .route("/v1/{*rest}", any(proxy::forward))
        .route("/term/windows", get(term::list).post(term::create))
        .route("/term/{window}/ws", any(term::attach))
        .fallback(get(assets::serve))
        .layer(from_fn_with_state(config.clone(), guard::check))
        .with_state(config)
}
