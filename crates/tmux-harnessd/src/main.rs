mod agy;
mod agy_log;
mod agy_server;
mod claude;
mod clients;
mod codex;
mod complete_commands;
mod complete_files;
mod events_api;
mod fallback;
mod followers;
mod highlight;
mod homeassistant;
mod hooks;
mod hub;
mod modes;
mod opencode;
mod overlay;
mod panels;
mod permissions;
mod reaper;
mod registry;
mod screens;
mod sending;
mod server;
mod shutdown;
mod socket;
mod summaries;
mod usage_pace;
#[cfg(test)]
mod ws_tests;

// The core modules, reachable as `crate::images` and so on from `server`.
use tmux_harness_core::{activity, images, model, resume, tmux, transcript};

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use tracing_subscriber::EnvFilter;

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

// Two workers are plenty: the daemon is I/O bound, and blocking work (tmux, /proc) goes
// to the blocking pool, which only grows when something runs.
#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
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
    tmux_harness_core::model_lists::prefetch(tmux_harness_core::config::current().without_models());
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
    let state = AppState {
        host: host.clone(),
        images: images.clone(),
        usage_cache: Arc::new(std::sync::Mutex::new(server::UsageCache::default())),
        followers: Followers::new(images.clone()),
        panes: PaneWatchers::new(images, hub.clone()),
        hub,
    };

    let _ = state.hub.socket.set(socket_path.clone());
    supervise(&state.hub, "registry", registry::spawn(state.hub.clone()));
    supervise(
        &state.hub,
        "summaries",
        summaries::spawn(state.hub.clone(), state.followers.clone()),
    );
    supervise(&state.hub, "codex", codex::spawn(state.hub.clone()));
    supervise(&state.hub, "opencode", opencode::spawn(state.hub.clone()));
    agy_log::spawn(state.hub.clone());
    supervise(&state.hub, "agy", agy_server::spawn(state.hub.clone()));
    let app = server::router(state);
    tracing::info!(%host, socket = %socket_path.display(), "tmux-harnessd listening");
    let requests = shutdown::InFlight::new();
    let app = app.layer(axum::middleware::from_fn_with_state(
        requests.clone(),
        shutdown::count,
    ));
    let serve = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<clients::PeerPid>(),
    )
    .with_graceful_shutdown(shutdown::requested());
    tokio::select! {
        result = serve => result?,
        () = shutdown::finished(requests) => {}
    }
    tracing::info!("tmux-harnessd ends");
    // Not by returning: that would wait for every background query
    std::process::exit(0)
}

/// Record unexpected exits without taking down unrelated agent backends. The
/// health check reports the failure; recovery of manager-owned state is separate.
fn supervise(hub: &Arc<hub::Hub>, name: &'static str, worker: tokio::task::JoinHandle<()>) {
    let hub = hub.clone();
    tokio::spawn(async move {
        let result = worker.await;
        tracing::error!(
            worker = name,
            ?result,
            "background worker exited unexpectedly"
        );
        hub.note_worker_failure(name);
    });
}

#[cfg(test)]
mod supervision_tests {
    use super::*;

    #[tokio::test]
    async fn unexpected_worker_exit_is_visible_without_stopping_the_daemon() {
        let hub = Arc::new(hub::Hub::new());
        supervise(&hub, "test", tokio::spawn(async {}));
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            while hub.failed_workers().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(hub.failed_workers(), ["test"]);
    }
}
