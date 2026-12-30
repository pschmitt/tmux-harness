use std::error::Error;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use clap::Parser;
use tmux_harness_web::apps::Apps;
use tmux_harness_web::auth::Login;
use tmux_harness_web::font::Face;
use tmux_harness_web::peer::{Peer, SOCKET};
use tmux_harness_web::push::Push;
use tmux_harness_web::remote::{Remote, Wants};
use tmux_harness_web::speech::{Source, Speech};
use tmux_harness_web::{Config, listen, looks, router};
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
    /// Show the agents and terminals of this host too (repeatable). DESTINATION
    /// is what ssh takes, by default the name
    #[arg(long = "remote", value_name = "NAME[=DESTINATION]")]
    remotes: Vec<String>,
    /// Open the terminals of this --remote through mosh, which has to be
    /// installed on both ends (repeatable). All else still goes through ssh
    #[arg(long, value_name = "NAME")]
    mosh: Vec<String>,
    /// A file of the font for terminals (repeatable). STYLE is regular, bold,
    /// italic or bold-italic; woff2, woff, otf and ttf work
    #[arg(long = "terminal-font", value_name = "STYLE=PATH")]
    font: Vec<Face>,
    /// A JSON file with the keys below a terminal on a touch screen: TermuxPP's
    /// `extra-keys.keys`, or an object with `keys` and `swipe`
    #[arg(long, value_name = "PATH")]
    terminal_keys: Option<PathBuf>,
    /// Offer dictation: the Unix socket of tmux-harness-speech, or of another program
    /// that speaks its protocol (docs/speech.md), here or on a --remote
    #[arg(long, value_name = "[NAME:]PATH")]
    speech: Option<Source>,
    /// The ssh program for them, with arguments, split at spaces
    #[arg(long, value_name = "COMMAND", default_value = "ssh")]
    ssh: String,
    /// What to call this host. Needed when a page served by another gateway shows it too
    #[arg(long, value_name = "NAME")]
    name: Option<String>,
    /// The host whose conversations have no host in their ids: this one [default],
    /// or a --remote. The same on all gateways under one address
    #[arg(long, value_name = "NAME", requires = "name")]
    unnamed: Option<String>,
    /// The --remote with the other gateway under the same address. One of the
    /// two hosts is the --unnamed one, and its gateway the preferred one
    #[arg(long, value_name = "NAME", requires_all = ["name", "unnamed"])]
    peer: Option<String>,
    /// A JSON file with the icons and colours of the hosts, by --name and --remote:
    /// {"NAME": {"color": "#ff8800", "icon": "laptop"}}
    #[arg(long, value_name = "PATH")]
    host_looks: Option<PathBuf>,
    /// Let the Android app sign in through the phone's browser. Whoever uses it there
    /// gets the whole page, like in a browser
    #[arg(long, requires = "oidc_issuer")]
    app_sign_in: bool,
    /// The key that signs the sessions, made if missing [default: $STATE_DIRECTORY/session.key]
    #[arg(long, value_name = "PATH")]
    session_key: Option<PathBuf>,
    /// How long a sign-in lasts
    #[arg(long, value_name = "DAYS", default_value_t = 30, value_parser = clap::value_parser!(u16).range(1..=365))]
    session_days: u16,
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
    // The key may be a secret that others put there, so the state has its own
    // place where there is one. Without any there are no notifications
    let kept = match (std::env::var_os("STATE_DIRECTORY"), &args.session_key) {
        (Some(dir), _) => Some(PathBuf::from(dir).join("push.json")),
        (None, Some(key)) => Some(key.with_file_name("push.json")),
        (None, None) => None,
    };
    let moves = kept.as_ref().map(|path| path.with_file_name("moves.json"));
    let push = match &kept {
        Some(path) => {
            let made = Push::new(path.clone(), None);
            Some(made.map_err(|e| format!("{}: {e}", path.display()))?)
        }
        None => None,
    };
    let mut apps = None;
    let login = match (args.oidc_issuer, args.oidc_client, args.oidc_group) {
        (Some(issuer), Some(client), Some(group)) => {
            let key = args
                .session_key
                .or_else(|| {
                    let dir = std::env::var_os("STATE_DIRECTORY")?;
                    Some(PathBuf::from(dir).join("session.key"))
                })
                .ok_or("STATE_DIRECTORY is not set; pass --session-key")?;
            let list = kept.as_ref().unwrap_or(&key).with_file_name("apps.json");
            apps = Some(Apps::new(list.clone()).map_err(|e| format!("{}: {e}", list.display()))?);
            let scope = args.oidc_group_scope;
            let login = Login::new(&issuer, client, group, scope, &key, args.session_days);
            Some(login.map_err(|e| e as Box<dyn Error>)?)
        }
        _ => None,
    };
    let ssh: Vec<String> = args.ssh.split_whitespace().map(String::from).collect();
    let mut remotes = Vec::new();
    let mut own = PathBuf::new();
    if !args.remotes.is_empty() {
        let dir = match std::env::var_os("RUNTIME_DIRECTORY") {
            Some(dir) => PathBuf::from(dir),
            None => runtime("tmux-harness-web", "RUNTIME_DIRECTORY")?,
        };
        std::fs::create_dir_all(&dir)?;
        std::fs::set_permissions(&dir, Permissions::from_mode(0o700))?;
        for spec in &args.remotes {
            let mosh = args.mosh.iter().any(|m| spec.split('=').next() == Some(m));
            let wants = Wants {
                peer: args.peer.as_deref() == spec.split('=').next(),
                speech: (args.speech.as_ref())
                    .filter(|s| s.host.as_deref() == spec.split('=').next())
                    .map(|s| s.path.clone()),
            };
            remotes.push(Remote::with(spec, &ssh, mosh, dir.clone(), wants)?);
        }
        own = dir;
        if let Some(name) = args
            .mosh
            .iter()
            .find(|m| remotes.iter().all(|r| r.name != **m))
        {
            return Err(format!("--mosh {name}: there is no such --remote").into());
        }
    }
    let keys = match &args.terminal_keys {
        Some(path) => {
            let read = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let keys = serde_json::from_slice(&read);
            Some(keys.map_err(|e| format!("{}: {e}", path.display()))?)
        }
        None => None,
    };
    let daemon = match args.daemon {
        Some(path) => path,
        None => runtime("tmux-harness/default.sock", "--daemon")?,
    };
    let remote = |name: &str| remotes.iter().find(|r| r.name == name).cloned();
    if let Some(name) = &args.name {
        // The same letters as a remote's
        Remote::new(name, &ssh, false, PathBuf::new())?;
        if remote(name).is_some() {
            return Err(format!("--name {name}: a --remote is called that").into());
        }
    }
    if let Some(name) = &args.unnamed
        && args.name.as_ref() != Some(name)
        && remote(name).is_none()
    {
        return Err(format!("--unnamed {name}: neither --name nor a --remote").into());
    }
    let peer = match &args.peer {
        Some(name) => {
            let remote = remote(name).ok_or(format!("--peer {name}: there is no such --remote"))?;
            let preferred = args.unnamed == args.name;
            if !preferred && args.unnamed.as_ref() != Some(name) {
                return Err("--unnamed has to be this host or the --peer".into());
            }
            if kept.is_none() {
                return Err("--peer needs a STATE_DIRECTORY".into());
            }
            Some(Peer::new(preferred, own.join(SOCKET), remote))
        }
        None => None,
    };
    let speech = match args.speech {
        Some(Source { host: None, path }) => Some(Speech::new(path, None)),
        Some(Source {
            host: Some(name), ..
        }) => {
            let Some(remote) = remote(&name) else {
                return Err(format!("--speech {name}: there is no such --remote").into());
            };
            Some(Speech::new(remote.speech_socket(), Some(remote)))
        }
        None => None,
    };
    let looks = match &args.host_looks {
        Some(path) => looks::read(path)?,
        None => Default::default(),
    };
    let config = Config {
        daemon,
        tmux: args.tmux,
        hosts: args.hosts,
        users: args.users,
        login,
        app_sign_in: args.app_sign_in,
        apps,
        push,
        remotes,
        name: args.name,
        unnamed: args.unnamed,
        looks,
        peer,
        font: args.font,
        keys,
        speech,
        moves,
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
