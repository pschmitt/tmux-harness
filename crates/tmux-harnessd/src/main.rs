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
mod summaries;
mod usage_pace;
#[cfg(test)]
mod ws_tests;

// The core modules, reachable as `crate::images` and so on from `server`.
use tmux_harness_core::{activity, images, model, resume, tmux, transcript};

use std::fs;
use std::os::unix::fs::PermissionsExt;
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
    // The agents' model lists, so the first client asking need not wait for their CLIs
    tmux_harness_core::model_lists::prefetch(tmux_harness_core::config::current().without_models());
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
    registry::spawn(state.hub.clone());
    summaries::spawn(state.hub.clone(), state.followers.clone());
    codex::spawn(state.hub.clone());
    opencode::spawn(state.hub.clone());
    agy_log::spawn(state.hub.clone());
    agy_server::spawn(state.hub.clone());
    let app = server::router(state);
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent)?;
        fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;
    }
    let _ = fs::remove_file(&socket_path);
    let listener = tokio::net::UnixListener::bind(&socket_path)?;
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;
    tracing::info!(%host, socket = %socket_path.display(), "tmux-harnessd listening");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<clients::PeerPid>(),
    )
    .await?;
    Ok(())
}
