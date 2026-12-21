//! `tmux-harness hook`: reports an agent hook event to the daemon, which owns
//! the agent state. A hook must never fail or slow the agent's turn and some
//! agents interpret a hook's stdout: every error is ignored, nothing is
//! printed and tmux is not touched.
//!
//! With `--wait`, a `PermissionRequest` event is held open until the daemon
//! has a decision, which is printed as Claude's hook output. Without one (the
//! daemon is not running, the request was cancelled, the deadline passed, a
//! SIGTERM) the command exits 0 with no output, and the agent's own dialog
//! decides.
//!
//! A `PostToolUse` that starts long-running work in a pane without a panel
//! also prints a reminder to open one (see `nudge`).

use std::env;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const MAX_INPUT: u64 = 4 << 20;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(300);

/// How `hook` runs.
pub struct Options {
    /// Hold a `PermissionRequest` open for the daemon's decision.
    pub wait: bool,
    /// The longest to wait, in seconds: a bit under the hook's configured
    /// `timeout`, so that this command ends, not the agent's kill.
    pub timeout: u64,
}

pub fn run(opts: Options) {
    if opts.wait {
        exit_quietly_on_term();
    }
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
        if opts.wait && event["hook_event_name"] == "PermissionRequest" {
            let timeout = Duration::from_secs(opts.timeout);
            if let Some(output) = wait_for_decision(&socket, &pane, &event, timeout) {
                println!("{output}");
            }
        } else {
            let _ = report(&socket, &pane, &event);
        }
    }
    // After the report, so the nudge's tmux calls never delay the daemon
    if let Some(output) = crate::nudge::handle(&pane, &event) {
        println!("{output}");
    }
}

/// SIGTERM (the agent's timeout) and SIGINT end the command at once, with
/// status 0 and nothing printed.
fn exit_quietly_on_term() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        fn _exit(status: i32) -> !;
    }
    extern "C" fn quit(_: i32) {
        // SAFETY: `_exit` is async-signal-safe
        unsafe { _exit(0) }
    }
    // SAFETY: installs a handler that only calls `_exit`; 2 and 15 are SIGINT
    // and SIGTERM on every platform we run on
    unsafe {
        signal(2, quit);
        signal(15, quit);
    }
}

// --- the daemon -------------------------------------------------------------

/// `$TMUX_HARNESS_SOCKET`, else `$XDG_RUNTIME_DIR/tmux-harness/<name>.sock`
/// with the tmux socket's basename (first field of `$TMUX`) as the name.
pub(crate) fn socket_path(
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

/// The bytes of `POST /v1/hook`; `wait` asks the daemon to hold a
/// `PermissionRequest` until it has a decision.
fn http_request(pane: &str, event: &Value, wait: bool) -> Vec<u8> {
    let mut body = json!({ "pane_id": pane, "event": event });
    if wait {
        body["wait"] = json!(true);
    }
    let body = body.to_string();
    let mut req = format!(
        "POST /v1/hook HTTP/1.1\r\nHost: tmux-harness\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    req.extend_from_slice(body.as_bytes());
    req
}

pub(crate) fn report(socket: &Path, pane: &str, event: &Value) -> std::io::Result<()> {
    let mut stream = UnixStream::connect(socket)?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT))?;
    stream.set_read_timeout(Some(SOCKET_TIMEOUT))?;
    stream.write_all(&http_request(pane, event, false))?;
    // Wait for the status line so the daemon has the event before we exit;
    // its value is ignored
    let mut status = [0u8; 12];
    stream.read_exact(&mut status)?;
    Ok(())
}

/// Posts the request and blocks for the daemon's answer: the hook output to
/// print. `None` for everything else: no daemon, 204 (no decision), an
/// answer that is not a hook output, or `timeout` passing. Closing the
/// connection on the way out tells the daemon the request is abandoned.
fn wait_for_decision(
    socket: &Path,
    pane: &str,
    event: &Value,
    timeout: Duration,
) -> Option<String> {
    let deadline = Instant::now() + timeout;
    let mut stream = UnixStream::connect(socket).ok()?;
    stream.set_write_timeout(Some(SOCKET_TIMEOUT)).ok()?;
    stream.write_all(&http_request(pane, event, true)).ok()?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let left = deadline.checked_duration_since(Instant::now())?;
        stream
            .set_read_timeout(Some(left.max(Duration::from_millis(1))))
            .ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => response.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None,
        }
        if response.len() as u64 > MAX_INPUT {
            return None;
        }
    }
    hook_output(&response)
}

/// The hook output in a `200` response; `None` for any other response.
fn hook_output(response: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(response).ok()?;
    let (head, body) = text.split_once("\r\n\r\n")?;
    if head.lines().next()?.split_whitespace().nth(1)? != "200" {
        return None;
    }
    let output: Value = serde_json::from_str(body.trim()).ok()?;
    output.get("hookSpecificOutput")?.as_object()?;
    Some(body.trim().to_string())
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
        let req = http_request("%3", &json!({"hook_event_name": "Stop"}), false);
        let text = String::from_utf8(req).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("POST /v1/hook HTTP/1.1\r\n"));
        assert!(head.contains("\r\nConnection: close"));
        assert!(head.contains(&format!("\r\nContent-Length: {}", body.len())));
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["pane_id"], "%3");
        assert_eq!(v["event"]["hook_event_name"], "Stop");
        assert!(v.get("wait").is_none());
        let waiting = http_request("%3", &json!({}), true);
        assert!(
            String::from_utf8(waiting)
                .unwrap()
                .ends_with("\"wait\":true}")
        );
    }

    #[test]
    fn only_a_200_with_a_hook_output_is_a_decision() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\r\n{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}";
        assert_eq!(
            hook_output(ok).as_deref(),
            Some("{\"hookSpecificOutput\":{\"decision\":{\"behavior\":\"allow\"}}}")
        );
        assert_eq!(hook_output(b"HTTP/1.1 204 No Content\r\n\r\n"), None);
        assert_eq!(hook_output(b"HTTP/1.1 200 OK\r\n\r\n{}"), None);
        assert_eq!(hook_output(b"HTTP/1.1 200 OK\r\n\r\nnot json"), None);
        assert_eq!(
            hook_output(b"HTTP/1.1 400 Bad\r\n\r\n{\"hookSpecificOutput\":{}}"),
            None
        );
        assert_eq!(hook_output(b""), None);
    }
}
