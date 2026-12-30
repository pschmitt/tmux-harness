mod agy;
mod agy_log;
mod agy_server;
mod arrival;
mod claude;
mod clients;
mod codex;
mod complete_commands;
mod complete_files;
mod events_api;
mod failure_log;
mod fallback;
mod followers;
mod highlight;
mod history;
mod homeassistant;
mod hooks;
mod hub;
mod labels;
mod modes;
mod moving;
mod opencode;
mod operations;
mod order;
mod overlay;
mod panels;
mod permissions;
mod quick;
mod reaper;
mod registry;
mod resets;
mod screens;
mod sending;
mod server;
mod shelf;
mod shutdown;
mod socket;
mod status;
mod summaries;
mod supervise;
mod tasks;
mod transfer;
mod tree;
mod usage_pace;
mod watchdog;
mod wire;
#[cfg(test)]
mod ws_tests;

// The core modules, reachable as `crate::images` and so on from `server`.
use tmux_harness_core::{activity, branch, images, model, resume, tmux, transcript};

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::followers::{Followers, PaneWatchers};
use crate::images::ImageStore;
use crate::server::AppState;

#[derive(Parser, Debug)]
#[command(name = "tmux-harnessd", version, about)]
struct Args {
    /// Unix socket to listen on (mode 0600); clients elsewhere reach it through
    /// SSH socket forwarding. Default: $XDG_RUNTIME_DIR/tmux-harness/default.sock.
    #[arg(long, env = "TMUX_HARNESS_SOCKET")]
    socket: Option<PathBuf>,

    /// Directory for storing uploaded images from the phone.
    #[arg(long, env = "TMUX_HARNESS_UPLOAD_DIR")]
    upload_dir: Option<PathBuf>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // glibc gives every thread of the blocking pool a heap of its own, and each keeps what a
    // long transcript once needed. Must come before the first other thread.
    #[cfg(target_env = "gnu")]
    // SAFETY: only sets a number of the allocator, with no other thread running
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    run()
}

// Two workers are plenty: the daemon is I/O bound, and blocking work (tmux, /proc) goes
// to the blocking pool, which only grows when something runs.
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .with(failure_log::Limit)
        .with(filter)
        .init();

    let args = Args::parse();
    let private_dir = args.socket.is_none();
    let socket_path = match args.socket {
        Some(path) => path,
        None => {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR")
                .ok_or("XDG_RUNTIME_DIR is not set; pass --socket")?;
            PathBuf::from(runtime)
                .join("tmux-harness")
                .join("default.sock")
        }
    };

    // Claim ownership before starting any agent discovery or other background work.
    let (listener, _socket_lock) = socket::bind(&socket_path, private_dir).await?;
    // The agents' model lists, so the first client asking need not wait for their CLIs
    tmux_harness_core::model_lists::prefetch(tmux_harness_core::config::current().asked());
    let upload_dir = args.upload_dir.unwrap_or_else(|| {
        let base = std::env::var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
                PathBuf::from(home).join(".cache")
            });
        base.join("tmux-harness").join("uploads")
    });

    let host = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "localhost".to_string());

    let images = ImageStore::new(upload_dir);
    let hub = Arc::new(hub::Hub::new());
    hub.labels.open(resume::state_dir().join("labels.json"));
    hub.shelf.open(resume::state_dir().join("shelf.json"));
    let state = AppState {
        host: host.clone(),
        images: images.clone(),
        usage_cache: Arc::new(std::sync::Mutex::new(server::UsageCache::default())),
        followers: Followers::new(images.clone()),
        panes: PaneWatchers::new(images, hub.clone()),
        hub,
    };

    let _ = state.hub.socket.set(socket_path.clone());
    // Before anybody can write into one
    moving::take_up(&state.hub).await;
    transfer::forget_leftovers();
    tmux_harness_core::quick::forget_prompts();
    let registry = registry::spawn(state.hub.clone());
    watchdog::spawn()?;
    let (hub, followers) = (state.hub.clone(), state.followers.clone());
    let shelf = state.hub.clone();
    supervise::keep(&state.hub, "shelf", move || {
        tokio::spawn(shelf::watch(shelf.clone()))
    });
    let quick = state.clone();
    supervise::keep(&state.hub, "quick", move || {
        tokio::spawn(quick::watch(quick.clone()))
    });
    supervise::keep(&state.hub, "summaries", move || {
        summaries::spawn(hub.clone(), followers.clone())
    });
    for (name, spawn) in [
        ("codex", codex::spawn as fn(Arc<hub::Hub>) -> _),
        ("opencode", opencode::spawn),
        ("agy", agy_server::spawn),
    ] {
        let hub = state.hub.clone();
        supervise::keep(&state.hub, name, move || spawn(hub.clone()));
    }
    agy_log::spawn(state.hub.clone());
    let app = server::router(state);
    tracing::info!(%host, socket = %socket_path.display(), "tmux-harnessd listening");
    let app = app.layer(axum::middleware::from_fn(shutdown::count));
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<clients::PeerPid>(),
    )
    .with_graceful_shutdown(shutdown::requested());
    tokio::select! {
        result = serve => result?,
        () = shutdown::finished() => {}
        result = registry => {
            // Without it every answer is old: better a new daemon than that
            tracing::error!(?result, "the registry ended, and the daemon with it");
            shutdown::drained().await;
            std::process::exit(1)
        }
        () = watchdog::stuck() => {
            shutdown::drained().await;
            std::process::exit(1)
        }
    }
    tracing::info!("tmux-harnessd ends");
    // Not by returning: that would wait for every background query
    std::process::exit(0)
}
