//! End-to-end tests of the `tmux-harness hook` binary.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tmuxh-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run_hook(envs: &[(&str, &str)], stdin: &str) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-harness"));
    cmd.arg("hook")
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
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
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

fn tmux(socket: &Path, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .arg("-S")
        .arg(socket)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "tmux {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn writes_pane_options_on_an_isolated_tmux_server() {
    let dir = scratch("tmux");
    let socket = dir.join("t.sock");
    tmux(
        &socket,
        &[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "t",
            "-x",
            "80",
            "-y",
            "24",
            "sleep 60",
        ],
    );
    let pane = tmux(&socket, &["display-message", "-p", "#{pane_id}"]);
    // The global option runs for the pane after every change
    tmux(
        &socket,
        &[
            "set-option",
            "-g",
            "@agb-on-state-change",
            "set-option -gq @test_ran #{@agb_state}",
        ],
    );
    let tmux_env = format!("{},1,0", socket.display());
    let hook = |json: &str| {
        let out = run_hook(&[("TMUX", &tmux_env), ("TMUX_PANE", &pane)], json);
        assert!(out.status.success());
        assert!(out.stdout.is_empty(), "stdout must stay empty");
    };
    let opt = |name: &str| {
        tmux(
            &socket,
            &[
                "display-message",
                "-p",
                "-t",
                &pane,
                &format!("#{{{name}}}"),
            ],
        )
    };

    hook(r#"{"hook_event_name":"UserPromptSubmit","prompt":"fix\n the bug;"}"#);
    assert_eq!(opt("@agb_state"), "working");
    assert_eq!(opt("@agb_prompt"), "fix the bug");
    assert!(opt("@agb_since").parse::<u64>().unwrap() > 0);
    assert_eq!(
        tmux(&socket, &["show-options", "-gv", "@test_ran"]),
        "working"
    );

    hook(r#"{"hook_event_name":"Notification","notification_type":"permission_prompt"}"#);
    assert_eq!(opt("@agb_state"), "waiting");
    // A tool ran: back to working
    hook(r#"{"hook_event_name":"PostToolUse"}"#);
    assert_eq!(opt("@agb_state"), "working");
    // Nobody attached to the session: done rather than idle
    hook(r#"{"hook_event_name":"Stop"}"#);
    assert_eq!(opt("@agb_state"), "done");
    // Begin (agy) from done sets working and the prompt
    hook(r#"{"hookEventName":"PreInvocation","lastUserInput":"hello"}"#);
    assert_eq!(opt("@agb_state"), "working");
    assert_eq!(opt("@agb_prompt"), "hello");
    // Ignored events change nothing
    hook(r#"{"hook_event_name":"Notification","notification_type":"idle_prompt"}"#);
    assert_eq!(opt("@agb_state"), "working");
    hook(r#"{"hook_event_name":"SessionEnd"}"#);
    assert_eq!(opt("@agb_state"), "");
    assert_eq!(opt("@agb_since"), "");
    assert_eq!(opt("@agb_prompt"), "");

    let _ = Command::new("tmux")
        .arg("-S")
        .arg(&socket)
        .arg("kill-server")
        .output();
    let _ = std::fs::remove_dir_all(dir);
}
