//! End-to-end tests of the `tmux-harness statusline` binary.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const STATUS: &str = r#"{"model":{"id":"claude-x-1"},"rate_limits":{"five_hour":{"used_percentage":10,"resets_at":1}}}"#;

fn run(args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_tmux-harness"));
    cmd.arg("statusline")
        .args(args)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("TMUX_HARNESS_SOCKET")
        .env_remove("TMUX_HARNESS_STATUSLINE_COMMAND")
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
        .write_all(STATUS.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn the_users_command_output_passes_through_and_the_daemon_is_told() {
    let dir = std::env::temp_dir().join(format!("tmuxh-sl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("d.sock");
    let _ = std::fs::remove_file(&sock);
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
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
        s.write_all(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap();
        String::from_utf8(buf).unwrap()
    });
    let out = run(
        &["--", "cat"],
        &[
            ("TMUX_PANE", "%7"),
            ("TMUX_HARNESS_SOCKET", sock.to_str().unwrap()),
        ],
    );
    assert!(out.status.success());
    // The user's own command saw the input and its output is untouched
    assert_eq!(String::from_utf8_lossy(&out.stdout), STATUS);
    let request = server.join().unwrap();
    assert!(request.starts_with("POST /v1/statusline HTTP/1.1"));
    assert!(request.contains("\"pane_id\":\"%7\""));
    assert!(request.contains("claude-x-1"));
}

#[test]
fn a_daemon_that_is_down_costs_nothing() {
    let t = Instant::now();
    let out = run(
        &[],
        &[
            ("TMUX_PANE", "%7"),
            ("TMUX_HARNESS_SOCKET", "/nonexistent/d.sock"),
            ("TMUX_HARNESS_STATUSLINE_COMMAND", "tr a-z A-Z"),
        ],
    );
    assert!(out.status.success());
    // The command line from the environment runs through sh
    assert!(String::from_utf8_lossy(&out.stdout).contains("CLAUDE-X-1"));
    assert!(t.elapsed() < Duration::from_secs(2));
}

#[test]
fn the_exit_status_is_the_users_commands() {
    let out = run(&["--", "sh", "-c", "exit 3"], &[]);
    assert_eq!(out.status.code(), Some(3));
    // No command, no output
    let out = run(&[], &[]);
    assert!(out.status.success() && out.stdout.is_empty());
}
