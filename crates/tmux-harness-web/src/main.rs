use std::error::Error;
use std::path::PathBuf;

use clap::Parser;
use tmux_harness_web::{Config, listen, router};
use tokio::signal::unix::{SignalKind, signal};
use tracing_subscriber::EnvFilter;

/// Web UI for tmux-harnessd. Listens on a Unix socket only: the one systemd
/// passes, else --socket. See docs/web.md.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// The daemon's socket [default: $XDG_RUNTIME_DIR/tmux-harness/default.sock]
    #[arg(long, env = "TMUX_HARNESS_SOCKET")]
    daemon: Option<PathBuf>,
    /// The tmux server's socket, for terminals [default: tmux's own]
    #[arg(long, value_name = "PATH")]
    tmux: Option<PathBuf>,
    /// Where to listen, for this user alone [default: $XDG_RUNTIME_DIR/tmux-harness-web.sock]
    #[arg(long)]
    socket: Option<PathBuf>,
    /// A host name the page is opened under (repeatable; loopback names always work)
    #[arg(long = "host", value_name = "NAME")]
    hosts: Vec<String>,
    /// Let in only this user, as the login proxy names it in Remote-User (repeatable)
    #[arg(long = "user", value_name = "NAME")]
    users: Vec<String>,
}

fn runtime(name: &str, flag: &str) -> Result<PathBuf, String> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|dir| PathBuf::from(dir).join(name))
        .ok_or(format!("XDG_RUNTIME_DIR is not set; pass {flag}"))
}

fn main() -> Result<(), Box<dyn Error>> {
    // SAFETY: cannot fail, and no other thread runs yet.
    unsafe { libc::umask(0o077) };
    run()
}

#[tokio::main(worker_threads = 2)]
async fn run() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    let args = Args::parse();
    let config = Config {
        daemon: match args.daemon {
            Some(path) => path,
            None => runtime("tmux-harness/default.sock", "--daemon")?,
        },
        tmux: args.tmux,
        hosts: args.hosts,
        users: args.users,
    };
    let listener = match listen::from_systemd()? {
        Some(listener) => listener,
        None => {
            let path = match args.socket {
                Some(path) => path,
                None => runtime("tmux-harness-web.sock", "--socket")?,
            };
            let listener = listen::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            tracing::info!(socket = %path.display(), "listening");
            listener
        }
    };
    let mut term = signal(SignalKind::terminate())?;
    let mut int = signal(SignalKind::interrupt())?;
    // Not a graceful shutdown: open WebSockets would hold it up, and the page reconnects
    tokio::select! {
        served = axum::serve(listener, router(config)) => served?,
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    Ok(())
}
