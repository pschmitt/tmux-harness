//! `tmux-harness hook`: reports an agent hook event to the daemon, which owns
//! the agent state. A hook must never fail or slow the agent's turn and some
//! agents interpret a hook's stdout: every error is ignored, nothing is
//! printed and tmux is not touched.

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

const MAX_INPUT: u64 = 4 << 20;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(300);

pub fn run() {
    let Some(pane) = env::var("TMUX_PANE").ok().filter(|p| !p.is_empty()) else {
        return;
    };
    let mut input = String::new();
    let _ = std::io::stdin().take(MAX_INPUT).read_to_string(&mut input);
    let event: Value = serde_json::from_str(&input).unwrap_or_default();

    if let Some(socket) = socket_path(
        env::var("TMUX_HARNESS_SOCKET").ok().as_deref(),
        env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        env::var("TMUX").ok().as_deref(),
    ) {
        let _ = report(&socket, &pane, &event);
    }
}

// --- the daemon -------------------------------------------------------------

/// `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock`
/// with the tmux socket's basename (first field of `$TMUX`) as the name.
fn socket_path(
    explicit: Option<&str>,
    runtime: Option<&str>,
    tmux: Option<&str>,
) -> Option<PathBuf> {
    if let Some(p) = explicit.filter(|p| !p.is_empty()) {
        return Some(PathBuf::from(p));
    }
    let tmux_socket = tmux?.split(',').next().filter(|s| !s.is_empty())?;
    let name = Path::new(tmux_socket).file_name()?.to_str()?;
    let runtime = runtime.filter(|r| !r.is_empty())?;
    Some(
        PathBuf::from(runtime)
            .join("tmux-harness")
            .join(format!("{name}.sock")),
    )
}

/// The bytes of `POST /v1/hook`.
fn http_request(pane: &str, event: &Value) -> Vec<u8> {
    let body = json!({ "pane_id": pane, "event": event }).to_string();
    let mut req = format!(
        "POST /v1/hook HTTP/1.1\r\nHost: tmux-harness\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body.as_bytes());
    req
}

fn report(socket: &Path, pane: &str, event: &Value) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(&http_request(pane, event))?;
    // Wait for the status line so the daemon has the event before we exit;
    // its value is ignored
    let mut status = [0u8; 12];
    stream.read_exact(&mut status)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_from_tmux_env() {
        let p = socket_path(
            None,
            Some("/run/user/1000"),
            Some("/tmp/tmux-1000/default,123,0"),
        );
        assert_eq!(p, Some("/run/user/1000/tmux-harness/default.sock".into()));
        let p = socket_path(
            None,
            Some("/run/user/1000"),
            Some("/tmp/tmux-1000/work,9,2"),
        );
        assert_eq!(p, Some("/run/user/1000/tmux-harness/work.sock".into()));
    }

    #[test]
    fn socket_override_and_missing() {
        assert_eq!(
            socket_path(Some("/x/y.sock"), None, None),
            Some("/x/y.sock".into())
        );
        assert_eq!(socket_path(None, Some("/run"), None), None);
        assert_eq!(socket_path(None, None, Some("/tmp/t/default,1,0")), None);
        assert_eq!(
            socket_path(Some(""), Some("/run"), Some("/t/a,1,0")),
            Some("/run/tmux-harness/a.sock".into())
        );
    }

    #[test]
    fn request_bytes() {
        let req = http_request("%3", &json!({"hook_event_name": "Stop"}));
        let text = String::from_utf8(req).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/hook HTTP/1.1\r\n"));
        assert!(head.contains("\r\nConnection: close"));
        assert!(head.contains(&format!("\r\nContent-Length: {}", body.len())));
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["pane_id"], "%3");
        assert_eq!(v["event"]["hook_event_name"], "Stop");
    }
}
