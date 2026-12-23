//! `GET /v1/panes/{pane}/file` against an isolated tmux server: the daemon is
//! a real process pointed at the server through `$TMUX`. The user's own tmux
//! server is never involved.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

struct Env {
    dir: PathBuf,
    tmux_socket: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thr-pf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work/sub")).unwrap();
        Self {
            tmux_socket: dir.join("tmux.sock"),
            dir,
            daemon: None,
        }
    }

    fn tmux_ok(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux_socket)
            .args(args)
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn start_daemon(&mut self) -> PathBuf {
        let sock = self.dir.join("harness.sock");
        self.daemon = Some(
            Command::new(env!("CARGO_BIN_EXE_tmux-harnessd"))
                .arg("--socket")
                .arg(&sock)
                .env("TMUX", format!("{},0,0", self.tmux_socket.display()))
                .env("HOME", &self.dir)
                .env("XDG_CACHE_HOME", self.dir.join("cache"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let end = Instant::now() + Duration::from_secs(10);
        while !sock.exists() {
            assert!(Instant::now() < end, "daemon did not start");
            std::thread::sleep(Duration::from_millis(50));
        }
        sock
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(d) = &mut self.daemon {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux_socket)
            .arg("kill-server")
            .env_remove("TMUX")
            .output();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Status code and body of a GET.
async fn get(sock: &Path, target: &str) -> (u16, String) {
    let mut stream = UnixStream::connect(sock).await.unwrap();
    stream
        .write_all(format!("GET {target} HTTP/1.0\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let status = raw.split(' ').nth(1).unwrap().parse().unwrap();
    (status, raw.split_once("\r\n\r\n").unwrap().1.to_string())
}

#[tokio::test(flavor = "multi_thread")]
async fn pane_file_resolves_against_the_pane_directory() {
    let mut env = Env::new();
    let work = env.dir.join("work");
    std::fs::write(work.join("sub/note.txt"), "hello\nworld\n").unwrap();
    std::fs::write(env.dir.join("home.txt"), "in home").unwrap();
    std::fs::write(work.join("bin.dat"), [0u8, 1, 2]).unwrap();
    // A plain shell pane, not an agent.
    let pane = env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "-c",
        work.to_str().unwrap(),
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 600",
    ]);
    let sock = env.start_daemon();
    let enc = pane.replace('%', "%25");

    // Relative to the pane's directory, with a line suffix.
    let (status, body) = get(&sock, &format!("/v1/panes/{enc}/file?path=sub/note.txt:2")).await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["name"], "note.txt");
    assert_eq!(v["isText"], true);
    assert_eq!(v["content"], "hello\nworld\n");
    assert_eq!(v["size"], 12);

    // Highlighting is opt-in and only for text of a known language.
    std::fs::write(work.join("A.java"), "class A {\n    int x;\n}\n").unwrap();
    let (_, body) = get(&sock, &format!("/v1/panes/{enc}/file?path=A.java")).await;
    assert!(serde_json::from_str::<Value>(&body).unwrap()["highlight"].is_null());
    // On a busy machine the first use of a language can take longer than its time
    // budget; the text then comes without colours, and the next time is faster
    let mut v = Value::Null;
    for _ in 0..50 {
        let (status, body) = get(
            &sock,
            &format!("/v1/panes/{enc}/file?path=A.java:2&highlight=dark"),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        v = serde_json::from_str(&body).unwrap();
        if !v["highlight"].is_null() {
            break;
        }
    }
    assert_eq!(v["content"], "class A {\n    int x;\n}\n");
    assert_eq!(v["highlight"]["language"], "Java");
    assert_eq!(v["highlight"]["lines"].as_array().unwrap().len(), 4);
    let (_, body) = get(
        &sock,
        &format!("/v1/panes/{enc}/file?path=sub/note.txt&highlight=light"),
    )
    .await;
    assert!(serde_json::from_str::<Value>(&body).unwrap()["highlight"].is_null());

    // `~/` is the daemon's home.
    let (status, body) = get(&sock, &format!("/v1/panes/{enc}/file?path=~/home.txt")).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["content"],
        "in home"
    );

    // Absolute.
    let abs = work.join("sub/note.txt");
    let (status, _) = get(
        &sock,
        &format!("/v1/panes/{enc}/file?path={}", abs.display()),
    )
    .await;
    assert_eq!(status, 200);

    // Binary files are listed without content; raw downloads the bytes.
    let (_, body) = get(&sock, &format!("/v1/panes/{enc}/file?path=bin.dat")).await;
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["isText"],
        false
    );
    let (status, body) = get(
        &sock,
        &format!("/v1/panes/{enc}/file?path=sub/note.txt&raw=true"),
    )
    .await;
    assert_eq!((status, body.as_str()), (200, "hello\nworld\n"));

    // Errors: missing file, directory, unknown pane, malformed pane.
    let (status, _) = get(&sock, &format!("/v1/panes/{enc}/file?path=nope.txt")).await;
    assert_eq!(status, 404);
    let (status, _) = get(&sock, &format!("/v1/panes/{enc}/file?path=sub")).await;
    assert_eq!(status, 400);
    let (status, _) = get(&sock, "/v1/panes/%2599/file?path=sub/note.txt").await;
    assert_eq!(status, 404);
    let (status, _) = get(&sock, "/v1/panes/abc/file?path=sub/note.txt").await;
    assert_eq!(status, 400);
}
