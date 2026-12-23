use std::error::Error;
use std::path::PathBuf;

use clap::Parser;
use tmux_harness_web::auth::Login;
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
    /// Let in only this user (repeatable). Without --oidc-issuer, a login proxy
    /// names the user in Remote-User
    #[arg(long = "user", value_name = "NAME")]
    users: Vec<String>,
    /// Sign in with this OpenID Connect provider
    #[arg(long, value_name = "URL", requires_all = ["oidc_client", "oidc_group"])]
    oidc_issuer: Option<String>,
    /// The client id there: a public client with PKCE and the redirect URI
    /// https://HOST/auth/callback
    #[arg(long, value_name = "ID", requires = "oidc_issuer")]
    oidc_client: Option<String>,
    /// The group a user must be in
    #[arg(long, value_name = "NAME", requires = "oidc_issuer")]
    oidc_group: Option<String>,
    /// The scope that puts the groups into the ID token
    #[arg(long, value_name = "SCOPE", default_value = "groups")]
    oidc_group_scope: String,
    /// The key that signs the sessions, made if missing [default: $STATE_DIRECTORY/session.key]
    #[arg(long, value_name = "PATH")]
    session_key: Option<PathBuf>,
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
    let login = match (args.oidc_issuer, args.oidc_client, args.oidc_group) {
        (Some(issuer), Some(client), Some(group)) => {
            let key = args
                .session_key
                .or_else(|| {
                    let dir = std::env::var_os("STATE_DIRECTORY")?;
                    Some(PathBuf::from(dir).join("session.key"))
                })
                .ok_or("STATE_DIRECTORY is not set; pass --session-key")?;
            let scope = args.oidc_group_scope;
            let login = Login::new(&issuer, client, group, scope, &key);
            Some(login.map_err(|e| e as Box<dyn Error>)?)
        }
        _ => None,
    };
    let config = Config {
        daemon: match args.daemon {
            Some(path) => path,
            None => runtime("tmux-harness/default.sock", "--daemon")?,
        },
        tmux: args.tmux,
        hosts: args.hosts,
        users: args.users,
        login,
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
