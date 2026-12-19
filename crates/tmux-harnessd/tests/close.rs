//! Closing an agent and resuming it, against an isolated tmux server and
//! stub agents: the daemon runs as a real process, pointed at the server
//! through `$TMUX`. The user's own tmux server is never involved.
//!
//! The stubs are shell scripts named like the agents (the shell keeps the
//! script's name as its process name, so detection finds them). They record
//! their conversation the way the real agents do (Claude: a session file and
//! a transcript, Codex: an open rollout file, Antigravity: an open
//! conversation file) and log their arguments.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

const CLAUDE_ID: &str = "0b6d4a52-1111-4222-8333-444455556666";
const CODEX_ID: &str = "019a0000-0000-7000-8000-000000000002";
const AGY_ID: &str = "agy-conv-3";

struct Env {
    dir: PathBuf,
    tmux_socket: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let d = dir.display();
        let stubs = [
            (
                "claude",
                format!(
                    "#!/bin/sh\nid={CLAUDE_ID}\n[ \"$1\" = --resume ] && id=$2\n\
                     c={d}/.claude\nmkdir -p $c/sessions $c/projects/p\n\
                     printf '{{\"sessionId\":\"%s\"}}' \"$id\" > $c/sessions/$$.json\n\
                     touch $c/projects/p/$id.jsonl\necho \"claude $*\" >> {d}/args.log\nsleep 600\n"
                ),
            ),
            (
                "codex",
                format!(
                    "#!/bin/sh\nid={CODEX_ID}\n[ \"$1\" = resume ] && id=$2\n\
                     mkdir -p {d}/codex\nexec 3>>{d}/codex/rollout-2026-01-01T00-00-00-$id.jsonl\n\
                     echo \"codex $*\" >> {d}/args.log\nsleep 600\n"
                ),
            ),
            (
                "agy",
                format!(
                    "#!/bin/sh\nid={AGY_ID}\n[ \"$1\" = --conversation ] && id=$2\n\
                     mkdir -p {d}/agy/conversations\nexec 3>>{d}/agy/conversations/$id.db\n\
                     echo \"agy $*\" >> {d}/args.log\nsleep 600\n"
                ),
            ),
            // No conversation of its own: the daemon only knows the pane.
            ("opencode", "#!/bin/sh\nsleep 600\n".to_string()),
        ];
        for (name, script) in stubs {
            let path = dir.join("bin").join(name);
            std::fs::write(&path, script).unwrap();
            Command::new("chmod").arg("+x").arg(&path).status().unwrap();
        }
        Self {
            tmux_socket: dir.join("tmux.sock"),
            dir,
            daemon: None,
        }
    }

    /// `$PATH` with the stub agents first, for tmux (which looks the command up
    /// with its client's `$PATH`) and the daemon.
    fn path(&self) -> String {
        format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    fn tmux(&self, args: &[&str]) -> std::process::Output {
        let path = self.path();
        Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux_socket)
            .args(args)
            .env_remove("TMUX")
            .env("PATH", path)
            .env("SHELL", "/bin/sh")
            .output()
            .unwrap()
    }

    fn tmux_ok(&self, args: &[&str]) -> String {
        let out = self.tmux(args);
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn start_daemon(&mut self) -> PathBuf {
        let sock = self.dir.join("harness.sock");
        let _ = std::fs::remove_file(&sock);
        self.daemon = Some(
            Command::new(env!("CARGO_BIN_EXE_tmux-harnessd"))
                .arg("--socket")
                .arg(&sock)
                .env("TMUX", format!("{},0,0", self.tmux_socket.display()))
                .env("HOME", &self.dir)
                .env("PATH", self.path())
                .env("XDG_STATE_HOME", self.dir.join("state"))
                .env("XDG_CACHE_HOME", self.dir.join("cache"))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_until("the daemon socket", Duration::from_secs(10), || {
            sock.exists()
        });
        sock
    }

    fn stop_daemon(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }

    fn args_log(&self) -> String {
        std::fs::read_to_string(self.dir.join("args.log")).unwrap_or_default()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        self.stop_daemon();
        let _ = self.tmux(&["kill-server"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One request; the status code and the body.
async fn http(sock: &Path, method: &str, path: &str, body: &str) -> (u16, String) {
    let mut stream = UnixStream::connect(sock).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn sessions(sock: &Path) -> Vec<Value> {
    let (_, body) = http(sock, "GET", "/v1/sessions", "").await;
    serde_json::from_str::<Value>(&body).unwrap()["sessions"]
        .as_array()
        .unwrap()
        .clone()
}

/// The session of a pane once its id is the agent's own, not `pane-N`.
async fn session_with_id(sock: &Path, pane: &str) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(s) = sessions(sock)
            .await
            .into_iter()
            .find(|s| s["paneId"] == pane && !s["id"].as_str().unwrap().contains(":pane-"))
        {
            return s;
        }
        assert!(Instant::now() < end, "no session with an id for {pane}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

type Ws = tokio_tungstenite::WebSocketStream<UnixStream>;

async fn connect_events(sock: &Path) -> Ws {
    let stream = UnixStream::connect(sock).await.unwrap();
    let (ws, _) = tokio_tungstenite::client_async("ws://localhost/v1/events", stream)
        .await
        .unwrap();
    ws
}

async fn next_event(ws: &mut Ws, what: &str, want: impl Fn(&Value) -> bool) -> Value {
    let wait = async {
        while let Some(msg) = ws.next().await {
            if let Message::Text(text) = msg.unwrap() {
                let event: Value = serde_json::from_str(&text).unwrap();
                if want(&event) {
                    return event;
                }
            }
        }
        panic!("stream ended while waiting for {what}");
    };
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

fn window_of(env: &Env, pane: &str) -> String {
    env.tmux_ok(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{session_name}:#{window_index}:#{window_name}:#{pane_current_path}",
    ])
}

#[tokio::test(flavor = "multi_thread")]
async fn close_kills_the_window_and_resume_reopens_it() {
    let mut env = Env::new();
    let work = env.dir.join("work");
    let work_s = work.to_string_lossy().into_owned();
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "sleep 600",
    ]);
    let sock = env.start_daemon();
    let mut ws = connect_events(&sock).await;
    next_event(&mut ws, "snapshot", |e| e["type"] == "snapshot").await;

    // (agent, window index, the argument line its resume must log)
    let cases = [
        ("claude", 7, format!("claude --resume {CLAUDE_ID}")),
        ("codex", 8, format!("codex resume {CODEX_ID}")),
        ("agy", 9, format!("agy --conversation {AGY_ID}")),
    ];
    for (agent, index, resumed) in cases {
        let pane = env.tmux_ok(&[
            "new-window",
            "-d",
            "-t",
            &format!("main:{index}"),
            "-n",
            &format!("{agent}-win"),
            "-c",
            &work_s,
            "-P",
            "-F",
            "#{pane_id}",
            agent,
        ]);
        let session = session_with_id(&sock, &pane).await;
        let id = session["id"].as_str().unwrap().to_string();
        assert_eq!(session["agent"], agent);

        // Close: the pane and its window are gone, the event stream says so.
        let (status, body) = http(&sock, "POST", &format!("/v1/sessions/{id}/close"), "").await;
        assert_eq!(status, 200, "{body}");
        let closed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(closed["resumable"], true, "{body}");
        assert_eq!(closed["label"], format!("{agent}-win"));
        let token = closed["resume"].as_str().unwrap().to_string();
        next_event(&mut ws, "session.removed", |e| {
            e["type"] == "session.removed" && e["paneId"] == pane.as_str()
        })
        .await;
        assert!(
            !env.tmux_ok(&["list-panes", "-a", "-F", "#{pane_id}"])
                .lines()
                .any(|l| l == pane)
        );
        assert!(
            !env.tmux_ok(&["list-windows", "-t", "main", "-F", "#{window_index}"])
                .lines()
                .any(|l| l == index.to_string())
        );
        assert!(
            sessions(&sock)
                .await
                .iter()
                .all(|s| s["paneId"] != pane.as_str()),
            "still listed"
        );

        // A daemon restart does not lose the record.
        if agent == "agy" {
            env.stop_daemon();
            env.start_daemon();
        }

        // Resume: same tmux session, index and name, in the old directory.
        let (status, body) = http(
            &sock,
            "POST",
            "/v1/sessions/resume",
            &serde_json::json!({ "token": token }).to_string(),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let back: Value = serde_json::from_str(&body).unwrap();
        let new_pane = back["paneId"].as_str().unwrap().to_string();
        assert_eq!(
            window_of(&env, &new_pane),
            format!("main:{index}:{agent}-win:{work_s}")
        );
        wait_until("the resume command", Duration::from_secs(10), || {
            env.args_log().contains(&resumed)
        });
        let again = session_with_id(&sock, &new_pane).await;
        assert_eq!(again["id"], id.as_str(), "the same conversation");

        // A token works once.
        let (status, _) = http(
            &sock,
            "POST",
            "/v1/sessions/resume",
            &serde_json::json!({ "token": token }).to_string(),
        )
        .await;
        assert_eq!(status, 404);
    }

    // The index is taken meanwhile: the window opens at the next free one.
    let first = sessions(&sock)
        .await
        .into_iter()
        .find(|s| s["agent"] == "claude")
        .unwrap();
    let (_, body) = http(
        &sock,
        "POST",
        &format!("/v1/sessions/{}/close", first["id"].as_str().unwrap()),
        "",
    )
    .await;
    let token = serde_json::from_str::<Value>(&body).unwrap()["resume"]
        .as_str()
        .unwrap()
        .to_string();
    env.tmux_ok(&["new-window", "-d", "-t", "main:7", "sleep 600"]);
    let (status, body) = http(
        &sock,
        "POST",
        "/v1/sessions/resume",
        &serde_json::json!({ "token": token }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let pane = serde_json::from_str::<Value>(&body).unwrap()["paneId"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(window_of(&env, &pane).starts_with("main:"));
    assert!(!window_of(&env, &pane).starts_with("main:7:"));

    // An agent without a conversation of its own can be closed, not resumed.
    let pane = env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main",
        "-P",
        "-F",
        "#{pane_id}",
        "opencode",
    ]);
    let end = Instant::now() + Duration::from_secs(15);
    let id = loop {
        if let Some(s) = sessions(&sock)
            .await
            .iter()
            .find(|s| s["paneId"] == pane.as_str())
        {
            break s["id"].as_str().unwrap().to_string();
        }
        assert!(Instant::now() < end);
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let (status, body) = http(&sock, "POST", &format!("/v1/sessions/{id}/close"), "").await;
    assert_eq!(status, 200, "{body}");
    let closed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(closed["resumable"], false);
    assert!(closed.get("resume").is_none());
    assert!(
        !env.tmux_ok(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .any(|l| l == pane)
    );

    // Unknown sessions and tokens.
    let (status, _) = http(&sock, "POST", "/v1/sessions/claude:nope/close", "").await;
    assert_eq!(status, 404);
    let (status, _) = http(&sock, "POST", "/v1/sessions/resume", r#"{"token":"nope"}"#).await;
    assert_eq!(status, 404);
}
