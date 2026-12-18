//! `tmux-harness hook`. A hook must never fail or slow the agent's turn and
//! stdout of some hooks is interpreted by the agent: every error is ignored
//! and nothing is printed.
//!
//! Order: (1) read the event, (2) write the pane options exactly like
//! `tmux-agentbar hook` and run `@agb-on-state-change`, (3) wake the
//! tmux-agentbar render processes, (4) report the event to the daemon.
//! Events that agentbar ignores are still reported to the daemon.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tmux_harness_core::state::{Action, action_for};

const MAX_INPUT: u64 = 4 << 20;
const SOCKET_TIMEOUT: Duration = Duration::from_millis(300);

pub fn run() {
    let Some(pane) = env::var("TMUX_PANE").ok().filter(|p| !p.is_empty()) else {
        return;
    };
    let mut input = String::new();
    let _ = std::io::stdin().take(MAX_INPUT).read_to_string(&mut input);
    let event: Value = serde_json::from_str(&input).unwrap_or_default();

    update_tmux(&pane, &event);
    poke_agentbar(libc::SIGUSR1);
    if let Some(socket) = socket_path(
        env::var("TMUX_HARNESS_SOCKET").ok().as_deref(),
        env::var("XDG_RUNTIME_DIR").ok().as_deref(),
        env::var("TMUX").ok().as_deref(),
    ) {
        let _ = report(&socket, &pane, &event);
    }
}

// --- tmux: the same options and commands as `tmux-agentbar hook` ------------

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Runs tmux, returning stdout on success. stderr is captured, never shown.
fn tmux<S: AsRef<str>>(args: &[S]) -> Option<String> {
    let out = Command::new("tmux")
        .args(args.iter().map(AsRef::as_ref))
        .stdin(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn update_tmux(pane: &str, event: &Value) {
    let action = action_for(event);
    let current = match action {
        // The state is only read when it matters
        Action::Begin(_) => tmux(&["display-message", "-p", "-t", pane, "#{@agb_state}"]),
        _ => None,
    };
    if let Some(commands) = commands_for(action, pane, now(), current.as_deref()) {
        let _ = tmux(&commands);
    }
}

/// Appends one tmux command to a batch (commands are separated by `;`).
fn push<S: Into<String>, I: IntoIterator<Item = S>>(batch: &mut Vec<String>, cmd: I) {
    if !batch.is_empty() {
        batch.push(";".into());
    }
    batch.extend(cmd.into_iter().map(Into::into));
}

/// The batched tmux command line for an action, `None` when nothing is to do.
/// `current` is the pane's `@agb_state`, read for `Begin` only.
fn commands_for(
    action: Action,
    pane: &str,
    now: u64,
    current: Option<&str>,
) -> Option<Vec<String>> {
    let set = |state: &str| {
        format!(
            "set-option -p -t {pane} @agb_state {state} ; set-option -p -t {pane} @agb_since {now}"
        )
    };
    let mut b = Vec::new();
    match action {
        Action::Ignore => return None,
        Action::Set(s) => push(
            &mut b,
            ["if-shell", "-F", "-t", pane, "1", &set(s.as_str())],
        ),
        Action::Prompt(p) => {
            push(&mut b, ["if-shell", "-F", "-t", pane, "1", &set("working")]);
            push(&mut b, ["set-option", "-p", "-t", pane, "@agb_prompt", &p]);
        }
        Action::Begin(p) => {
            if current.unwrap_or_default().trim() == "working" {
                return None;
            }
            push(&mut b, ["if-shell", "-F", "-t", pane, "1", &set("working")]);
            if !p.is_empty() {
                push(&mut b, ["set-option", "-p", "-t", pane, "@agb_prompt", &p]);
            }
        }
        Action::Resume => push(
            &mut b,
            [
                "if-shell",
                "-F",
                "-t",
                pane,
                "#{!=:#{@agb_state},working}",
                &set("working"),
            ],
        ),
        Action::Finished => push(
            &mut b,
            [
                "if-shell",
                "-F",
                "-t",
                pane,
                "#{&&:#{window_active},#{session_attached}}",
                &set("idle"),
                &set("done"),
            ],
        ),
        Action::Clear => {
            for opt in ["@agb_state", "@agb_since", "@agb_prompt"] {
                push(&mut b, ["set-option", "-p", "-u", "-t", pane, opt]);
            }
        }
    }
    // Runs the global `@agb-on-state-change` (phone notifications) for this pane
    push(
        &mut b,
        ["run-shell", "-C", "-t", pane, "#{E:@agb-on-state-change}"],
    );
    Some(b)
}

// --- tmux-agentbar sidebar --------------------------------------------------

/// The render process of a sidebar pane: the pane's process itself, or its
/// child when a shell runs it.
fn render_pid(pane_pid: u32) -> Option<u32> {
    let is_render = |pid: u32| {
        fs::read(format!("/proc/{pid}/cmdline"))
            .ok()
            .is_some_and(|c| {
                let args: Vec<&[u8]> = c.split(|b| *b == 0).collect();
                args.len() >= 2
                    && args[1] == b"render"
                    && String::from_utf8_lossy(args[0]).contains("agentbar")
            })
    };
    if is_render(pane_pid) {
        return Some(pane_pid);
    }
    let children = fs::read_to_string(format!("/proc/{pane_pid}/task/{pane_pid}/children")).ok()?;
    children
        .split_whitespace()
        .filter_map(|c| c.parse().ok())
        .find(|c| is_render(*c))
}

/// Sends `sig` to every render process of this user (USR1 refreshes the
/// visible ones only).
fn poke_agentbar(sig: i32) {
    let uid = unsafe { libc::getuid() };
    let Ok(dir) = fs::read_dir("/proc") else {
        return;
    };
    for e in dir.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        let owned = match e.metadata() {
            Ok(m) => std::os::unix::fs::MetadataExt::uid(&m) == uid,
            Err(_) => continue,
        };
        if owned && render_pid(pid) == Some(pid) {
            unsafe {
                libc::kill(pid as libc::pid_t, sig);
            }
        }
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

    #[test]
    fn commands_match_agentbar() {
        let c = commands_for(
            action_for(&json!({"hook_event_name": "Stop"})),
            "%1",
            100,
            None,
        )
        .unwrap();
        let set = |s: &str| {
            format!("set-option -p -t %1 @agb_state {s} ; set-option -p -t %1 @agb_since 100")
        };
        let mut want: Vec<String> = [
            "if-shell",
            "-F",
            "-t",
            "%1",
            "#{&&:#{window_active},#{session_attached}}",
        ]
        .map(String::from)
        .into();
        want.extend([set("idle"), set("done"), ";".into()]);
        want.extend(["run-shell", "-C", "-t", "%1", "#{E:@agb-on-state-change}"].map(String::from));
        assert_eq!(c, want);

        assert!(commands_for(Action::Ignore, "%1", 1, None).is_none());
        // Begin while already working changes nothing
        assert!(commands_for(Action::Begin("x".into()), "%1", 1, Some("working\n")).is_none());
        let c = commands_for(Action::Begin("x".into()), "%1", 1, Some("")).unwrap();
        assert!(c.contains(&"@agb_prompt".to_string()));
        let c = commands_for(Action::Clear, "%1", 1, None).unwrap();
        assert_eq!(c.iter().filter(|a| *a == "-u").count(), 3);
    }
}
