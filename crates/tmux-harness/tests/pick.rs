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
        .env(
            "TMUX_HARNESS_CONFIG",
            socket.with_file_name("no-such-config.toml"),
        )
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
    assert_eq!((rows[0][0], rows[0][1]), ("needs input", "codex"));
    assert_eq!((rows[1][0], rows[1][1]), ("working", "claude"));
    assert_eq!(rows[0][5], "snip codex");
    let _ = std::fs::remove_dir_all(dir);
}

// --- remote hosts ----------------------------------------------------------

/// Serves `n` requests on `sock`, answering from `answer(request line, body)`
/// and returning the requests it saw.
fn serve(
    sock: &std::path::Path,
    n: usize,
    answer: impl Fn(&str, &str) -> String + Send + 'static,
) -> std::thread::JoinHandle<Vec<(String, String)>> {
    let listener = UnixListener::bind(sock).unwrap();
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        for _ in 0..n {
            let (mut s, _) = listener.accept().unwrap();
            let mut raw = Vec::new();
            let mut buf = [0u8; 4096];
            loop {
                let k = s.read(&mut buf).unwrap();
                raw.extend_from_slice(&buf[..k]);
                let text = String::from_utf8_lossy(&raw).into_owned();
                if let Some((head, body)) = text.split_once("\r\n\r\n") {
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: "))
                        .map_or(0, |v| v.parse().unwrap());
                    if body.len() >= len {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&raw).into_owned();
            let (head, body) = text.split_once("\r\n\r\n").unwrap();
            let line = head.lines().next().unwrap().to_string();
            let reply = answer(&line, body);
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            seen.push((line, body.to_string()));
        }
        seen
    })
}

fn one(pane: &str, agent: &str, state: &str, since: u64) -> String {
    format!(
        r#"{{"id":"{pane}","agent":"{agent}","tmuxSession":"main","windowId":"@1","windowIndex":1,"windowName":"w","paneId":"{pane}","cwd":"/a/b","state":"{state}","since":{since},"transcriptPath":"","lastSnippet":"snip {agent}"}}"#
    )
}

fn answer(sessions: String) -> impl Fn(&str, &str) -> String + Send + 'static {
    move |line, _| {
        if line.contains("/v1/health") {
            r#"{"ok":true}"#.into()
        } else {
            format!(r#"{{"host":"h","sessions":[{sessions}]}}"#)
        }
    }
}

/// An `ssh` that drops its options and the destination and runs the command
/// line locally, as the remote shell would. Returned as the command line
/// `sh SCRIPT`: executing a file the test just wrote races with the forks of
/// other test threads (ETXTBSY).
fn local_ssh(dir: &std::path::Path) -> String {
    let p = dir.join("ssh.sh");
    std::fs::write(
        &p,
        "while [ $# -gt 0 ]; do\n  case \"$1\" in -o) shift 2;; -t|-T|-q) shift;; --) shift; break;; *) break;; esac\ndone\nshift\nexec sh -c \"$*\"\n",
    )
    .unwrap();
    format!("/bin/sh {}", p.display())
}

#[test]
fn list_adds_the_sessions_of_remote_hosts_over_ssh() {
    let dir = scratch("remote-list");
    let local = dir.join("local.sock");
    let remote = dir.join("remote.sock");
    let config = dir.join("config.toml");
    let bin = env!("CARGO_BIN_EXE_tmux-harness");
    std::fs::write(
        &config,
        format!(
            "[[hosts]]\nname = \"far\"\nssh = \"user@far.example\"\nsocket = \"{}\"\ncommand = \"{bin}\"\n\n\
             [[hosts]]\nname = \"down\"\ncommand = \"false\"\n",
            remote.display()
        ),
    )
    .unwrap();
    let l = serve(&local, 2, answer(one("%1", "claude", "idle", 1)));
    // health, then the listing, for the remote `sessions --json`
    let r = serve(&remote, 2, answer(one("%9", "codex", "waiting", 5)));
    let out = Command::new(bin)
        .args(["pick", "--list"])
        .env("TMUX_HARNESS_SOCKET", &local)
        .env("TMUX_HARNESS_CONFIG", &config)
        .env("TMUX_HARNESS_SSH", local_ssh(&dir))
        .env_remove("TMUX")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    l.join().unwrap();
    let seen = r.join().unwrap();
    assert!(
        seen[1].0.starts_with("GET /v1/sessions?summary=1"),
        "{seen:?}"
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let rows: Vec<Vec<&str>> = text.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 2, "{text}");
    assert_eq!((rows[0][1], rows[0].len()), ("claude", 6), "local first");
    assert_eq!((rows[1][1], rows[1][6]), ("codex", "far"), "{text}");
    // the host that fails is reported, not fatal
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("down:"), "{err}");
    let _ = std::fs::remove_dir_all(dir);
}

fn run_cli(args: &[&str], stdin: Option<&str>) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_tmux-harness"))
        .args(args)
        .env_remove("TMUX")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(t) = stdin {
        child.stdin.take().unwrap().write_all(t.as_bytes()).unwrap();
    } else {
        drop(child.stdin.take());
    }
    child.wait_with_output().unwrap()
}

#[test]
fn sessions_send_and_respond_wrap_the_daemon() {
    let dir = scratch("cli");
    let sock = dir.join("d.sock");
    let srv = serve(&sock, 6, |line, _| {
        if line.contains("/v1/sessions?") {
            format!(
                r#"{{"host":"h","sessions":[{}]}}"#,
                one("%1", "claude", "waiting", 3)
            )
        } else {
            "{}".into()
        }
    });
    let s = sock.to_str().unwrap();
    let out = run_cli(&["sessions", "--json", "--socket", s], None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["sessions"][0]["paneId"], "%1");
    // text on stdin; one trailing newline is dropped
    let out = run_cli(&["send", "--socket", s, "id one"], Some("hello 'there'\n"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run_cli(&["respond", "--socket", s, "id one", "option:2"], None);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let seen = srv.join().unwrap();
    assert!(
        seen[1].0.starts_with("GET /v1/sessions?summary=1"),
        "{seen:?}"
    );
    assert!(
        seen[3].0.starts_with("POST /v1/sessions/id%20one/send"),
        "{seen:?}"
    );
    assert_eq!(seen[3].1, r#"{"text":"hello 'there'"}"#);
    assert!(
        seen[5].0.starts_with("POST /v1/sessions/id%20one/respond"),
        "{seen:?}"
    );
    assert!(seen[5].1.contains(r#""action":"option:2""#), "{seen:?}");
    // nothing to send is an error before any request
    let out = run_cli(&["send", "--socket", "/nonexistent.sock", "x", " "], None);
    assert!(!out.status.success());
    let _ = std::fs::remove_dir_all(dir);
}
