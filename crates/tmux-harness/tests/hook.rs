//! End-to-end tests of the `tmux-harness hook` binary.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tmuxh-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_hook(envs: &[(&str, &str)], stdin: &str) -> Output {
    run_hook_args(&[], envs, stdin)
}

fn run_hook_args(args: &[&str], envs: &[(&str, &str)], stdin: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-harness"));
    cmd.arg("hook")
        .args(args)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("TMUX_HARNESS_SOCKET")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    // The hook may exit before it reads its input (no pane, no daemon): a
    // broken pipe here is that, not a failure.
    if let Err(e) = child.stdin.take().unwrap().write_all(stdin.as_bytes()) {
        assert_eq!(e.kind(), std::io::ErrorKind::BrokenPipe, "{e}");
    }
    child.wait_with_output().unwrap()
}

#[test]
fn posts_event_to_the_socket() {
    let dir = scratch("sock");
    let sock = dir.join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        // Read until the full body (Content-Length) arrived
        loop {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if body.len() >= len || n == 0 {
                    break;
                }
            }
        }
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        String::from_utf8(buf).unwrap()
    });
    // TMUX_TMPDIR points at an empty dir: no tmux server, so the tmux step
    // fails silently
    let out = run_hook(
        &[
            ("TMUX_PANE", "%7"),
            ("TMUX_HARNESS_SOCKET", sock.to_str().unwrap()),
            ("TMUX_TMPDIR", dir.to_str().unwrap()),
        ],
        r#"{"hook_event_name":"Stop"}"#,
    );
    assert!(out.status.success());
    assert!(out.stdout.is_empty());
    let req = server.join().unwrap();
    assert!(req.starts_with("POST /v1/hook HTTP/1.1\r\n"), "{req}");
    let body = req.split_once("\r\n\r\n").unwrap().1;
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(v["pane_id"], "%7");
    assert_eq!(v["event"]["hook_event_name"], "Stop");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn no_pane_or_no_daemon_is_silent_success() {
    let out = run_hook(&[], "{}");
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    let dir = scratch("nodaemon");
    let out = run_hook(
        &[
            ("TMUX_PANE", "%1"),
            (
                "TMUX_HARNESS_SOCKET",
                dir.join("none.sock").to_str().unwrap(),
            ),
            ("TMUX_TMPDIR", dir.to_str().unwrap()),
        ],
        "not json",
    );
    assert!(out.status.success() && out.stdout.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

// --- hook --wait -----------------------------------------------------------

const REQUEST: &str =
    r#"{"hook_event_name":"PermissionRequest","tool_name":"Bash","tool_input":{"command":"ls"}}"#;
const ALLOW: &str = r#"{"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}}"#;

/// A daemon that reads one request and answers it with `response` after
/// `delay`; `None` keeps the connection open without answering. Returns the
/// request it got.
fn daemon(
    sock: &std::path::Path,
    delay: Duration,
    response: Option<&'static str>,
) -> std::thread::JoinHandle<String> {
    let listener = UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = s.read(&mut chunk).unwrap();
            buf.extend_from_slice(&chunk[..n]);
            let text = String::from_utf8_lossy(&buf).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let len: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                if body.len() >= len {
                    break;
                }
            }
        }
        std::thread::sleep(delay);
        match response {
            Some(r) => {
                let _ = s.write_all(r.as_bytes());
            }
            // Hold the connection until the hook hangs up
            None => {
                let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                let _ = s.read(&mut chunk);
            }
        }
        String::from_utf8(buf).unwrap()
    })
}

fn wait_envs(sock: &std::path::Path) -> [(&'static str, &str); 2] {
    [
        ("TMUX_PANE", "%7"),
        ("TMUX_HARNESS_SOCKET", sock.to_str().unwrap()),
    ]
}

#[test]
fn wait_prints_the_decision() {
    let dir = scratch("wait-allow");
    let sock = dir.join("d.sock");
    let body = ALLOW.to_string();
    let response: &'static str = Box::leak(
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_boxed_str(),
    );
    let server = daemon(&sock, Duration::from_millis(200), Some(response));
    let out = run_hook_args(&["--wait"], &wait_envs(&sock), REQUEST);
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), ALLOW);
    let req = server.join().unwrap();
    assert!(req.contains("\"wait\":true"), "{req}");
    assert!(req.contains("\"pane_id\":\"%7\""), "{req}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bash_in_bypass_mode_is_allowed_when_asked_to() {
    let request = |command: &str| {
        format!(
            r#"{{"hook_event_name":"PermissionRequest","permission_mode":"bypassPermissions","tool_name":"Bash","cwd":"/srv/app","tool_input":{{"command":"{command}"}}}}"#
        )
    };
    let args = ["--wait", "--allow-bash-in-bypass"];
    let envs = [("HOME", "/home/me")];
    let out = run_hook_args(&args, &envs, &request("rm -f repro/*"));
    assert!(out.status.success());
    let json = |b: &[u8]| serde_json::from_slice::<serde_json::Value>(b).unwrap();
    assert_eq!(json(&out.stdout), json(ALLOW.as_bytes()));
    let out = run_hook_args(&args, &envs, &request("for l in ${(f)L}; do echo $l; done"));
    assert!(out.status.success());
    assert_eq!(json(&out.stdout), json(ALLOW.as_bytes()));
    // An obvious wipe, and any rm without the flag, are left to the user
    let out = run_hook_args(&args, &envs, &request("rm -rf ~"));
    assert!(out.status.success() && out.stdout.is_empty());
    let out = run_hook_args(&["--wait"], &envs, &request("rm -f repro/*"));
    assert!(out.status.success() && out.stdout.is_empty());
}

#[test]
fn wait_without_decision_is_silent() {
    // Cancelled: 204
    let dir = scratch("wait-204");
    let sock = dir.join("d.sock");
    let server = daemon(
        &sock,
        Duration::ZERO,
        Some("HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
    );
    let out = run_hook_args(&["--wait"], &wait_envs(&sock), REQUEST);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    server.join().unwrap();

    // No daemon
    let out = run_hook_args(&["--wait"], &wait_envs(&dir.join("none.sock")), REQUEST);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wait_gives_up_at_its_own_deadline() {
    let dir = scratch("wait-timeout");
    let sock = dir.join("d.sock");
    let server = daemon(&sock, Duration::ZERO, None);
    let started = std::time::Instant::now();
    let out = run_hook_args(&["--wait", "--timeout", "1"], &wait_envs(&sock), REQUEST);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    assert!(started.elapsed() < Duration::from_secs(5));
    // It hung up, which is how the daemon learns the request is abandoned
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wait_exits_zero_on_sigterm() {
    let dir = scratch("wait-term");
    let sock = dir.join("d.sock");
    let server = daemon(&sock, Duration::ZERO, None);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-harness"));
    cmd.args(["hook", "--wait"])
        .env("TMUX_PANE", "%7")
        .env("TMUX_HARNESS_SOCKET", &sock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(REQUEST.as_bytes())
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{:?}", out.status);
    assert!(out.stdout.is_empty());
    server.join().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn wait_only_holds_permission_requests() {
    // Any other event is just reported, even with --wait
    let dir = scratch("wait-other");
    let sock = dir.join("d.sock");
    let server = daemon(
        &sock,
        Duration::ZERO,
        Some("HTTP/1.1 204 No Content\r\n\r\n"),
    );
    let out = run_hook_args(
        &["--wait"],
        &wait_envs(&sock),
        r#"{"hook_event_name":"PostToolUse"}"#,
    );
    assert!(out.status.success() && out.stdout.is_empty());
    let req = server.join().unwrap();
    assert!(!req.contains("\"wait\""), "{req}");
    let _ = std::fs::remove_dir_all(dir);
}

// --- panel nudge ------------------------------------------------------------

fn tmux(sock: &str, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .args(["-L", sock])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "tmux {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

const LONG: &str = r#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"nix build .#apk"}}"#;

#[test]
fn nudges_once_per_turn_and_not_with_a_panel() {
    if Command::new("tmux").arg("-V").output().is_err() {
        eprintln!("no tmux, skipped");
        return;
    }
    let dir = scratch("nudge");
    let name = format!("tmuxh-nudge-{}", std::process::id());
    tmux(
        &name,
        &[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "t",
            "sleep 600",
        ],
    );
    let tmux_env = format!("{},1,0", tmux(&name, &["display", "-p", "#{socket_path}"]));
    let pane = tmux(&name, &["display", "-p", "#{pane_id}"]);
    let none = dir.join("none.sock");
    let envs = [
        ("TMUX", tmux_env.as_str()),
        ("TMUX_PANE", pane.as_str()),
        ("TMUX_HARNESS_SOCKET", none.to_str().unwrap()),
    ];
    let hook = |input: &str| String::from_utf8(run_hook(&envs, input).stdout).unwrap();

    let first = hook(LONG);
    let v: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    assert!(
        v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains("panel open")
    );
    // once per turn
    assert_eq!(hook(LONG), "");
    // a short command never nudges
    assert_eq!(
        hook(
            r#"{"hook_event_name":"PostToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}"#
        ),
        ""
    );
    // a new turn clears it
    assert_eq!(hook(r#"{"hook_event_name":"UserPromptSubmit"}"#), "");
    assert!(hook(LONG).contains("additionalContext"));
    // with a panel (any kind), no nudge
    assert_eq!(hook(r#"{"hook_event_name":"UserPromptSubmit"}"#), "");
    let panel = tmux(
        &name,
        &["split-window", "-d", "-P", "-F", "#{pane_id}", "sleep 600"],
    );
    tmux(
        &name,
        &["set-option", "-p", "-t", &panel, "@follow_owner", &pane],
    );
    assert_eq!(hook(LONG), "");
    // the switch turns it off
    tmux(&name, &["kill-pane", "-t", &panel]);
    let mut off = envs.to_vec();
    off.push(("TMUX_HARNESS_NO_PANEL_NUDGE", "1"));
    let out = run_hook(&off, LONG);
    assert!(out.status.success() && out.stdout.is_empty());
    let _ = Command::new("tmux")
        .args(["-L", &name, "kill-server"])
        .output();
    let _ = std::fs::remove_dir_all(dir);
}
