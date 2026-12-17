mod images;
mod model;
mod server;
mod tmux;
mod transcript;

use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use crate::images::ImageStore;
use crate::server::AppState;

#[derive(Parser, Debug)]
#[command(name = "tpp-chatd", version, about)]
struct Args {
    /// Address to listen on (e.g. 127.0.0.1:7502 or 0.0.0.0:7502). Ignored when --socket is set.
    #[arg(long, env = "TPP_CHATD_LISTEN", default_value = "127.0.0.1:7502")]
    listen: SocketAddr,

    /// Optional Unix domain socket path to listen on instead of TCP (mode 0600, no token needed).
    #[arg(long, env = "TPP_CHATD_SOCKET")]
    socket: Option<PathBuf>,

    /// Shared bearer token for API authentication.
    #[arg(long, env = "TPP_CHATD_TOKEN")]
    token: Option<String>,

    /// Path to a file containing the shared bearer token.
    #[arg(long, env = "TPP_CHATD_TOKEN_FILE")]
    token_file: Option<PathBuf>,

    /// Directory for storing uploaded images from the phone.
    #[arg(long, env = "TPP_CHATD_UPLOAD_DIR")]
    upload_dir: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let token = match (args.token, args.token_file) {
        (Some(t), _) if !t.trim().is_empty() => Some(Arc::new(t.trim().to_string())),
        (_, Some(path)) => {
            let content = fs::read_to_string(&path)?;
            let trimmed = content.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(Arc::new(trimmed.to_string()))
            }
        }
        _ => None,
    };

    if args.socket.is_none() && !args.listen.ip().is_loopback() && token.is_none() {
        return Err(
            "refusing to listen on a non-loopback address without --token or --token-file".into(),
        );
    }

    let upload_dir = args.upload_dir.unwrap_or_else(|| {
        let base = std::env::var("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|_| {
                let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
                PathBuf::from(home).join(".cache")
            });
        base.join("tpp-chatd").join("uploads")
    });

    let host = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "localhost".to_string());

    let state = AppState {
        host: host.clone(),
        token,
        images: ImageStore::new(upload_dir),
        usage_cache: Arc::new(std::sync::Mutex::new(server::UsageCache::default())),
    };

    let app = server::router(state);
    if let Some(socket_path) = args.socket {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let _ = fs::remove_file(&socket_path);
        let listener = tokio::net::UnixListener::bind(&socket_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600));
        }
        tracing::info!(%host, socket = %socket_path.display(), "tpp-chatd listening on unix socket");
        axum::serve(listener, app).await?;
    } else {
        let listener = tokio::net::TcpListener::bind(args.listen).await?;
        tracing::info!(%host, listen = %args.listen, "tpp-chatd listening");
        axum::serve(listener, app).await?;
    }
    Ok(())
}
