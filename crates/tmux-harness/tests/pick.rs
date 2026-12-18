//! End-to-end tests of `tmux-harness pick` against a stand-in daemon.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::Command;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tmuxh-pickit-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn pick(args: &[&str], socket: &std::path::Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tmux-harness"))
        .arg("pick")
        .args(args)
        .env("TMUX_HARNESS_SOCKET", socket)
        .env_remove("TMUX")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn no_daemon_says_so() {
    let dir = scratch("none");
    let out = pick(&["--list"], &dir.join("none.sock"));
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("cannot reach tmux-harnessd"), "{err}");
    assert!(err.contains("none.sock"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn list_sorts_sessions_that_need_you_first() {
    let dir = scratch("list");
    let sock = dir.join("d.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let server = std::thread::spawn(move || {
        // health, then the summary listing
        for _ in 0..2 {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let body = if req.starts_with("GET /v1/health") {
                r#"{"ok":true}"#.to_string()
            } else {
                assert!(req.starts_with("GET /v1/sessions?summary=1"), "{req}");
                let one = |pane: &str, agent: &str, state: &str, since: u64| {
                    format!(
                        r#"{{"id":"{pane}","agent":"{agent}","tmuxSession":"main","windowId":"@1","windowIndex":1,"windowName":"w","paneId":"{pane}","cwd":"/a/b","state":"{state}","since":{since},"transcriptPath":"","lastSnippet":"snip {agent}"}}"#
                    )
                };
                format!(
                    r#"{{"host":"h","sessions":[{},{}]}}"#,
                    one("%1", "claude", "working", 1),
                    one("%2", "codex", "waiting", 2)
                )
            };
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    let out = pick(&["--list"], &sock);
    server.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 2, "{text}");
    assert_eq!((rows[0][0], rows[0][1]), ("needs you", "codex"));
    assert_eq!((rows[1][0], rows[1][1]), ("working", "claude"));
    assert_eq!(rows[0][5], "snip codex");
    let _ = std::fs::remove_dir_all(dir);
}
