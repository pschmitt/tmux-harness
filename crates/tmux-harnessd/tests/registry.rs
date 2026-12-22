//! The registry against an isolated tmux server: the daemon is started as a
//! real process, pointed at the server through `$TMUX`, and watched through
//! `GET /v1/events`. The user's own tmux server is never involved.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_tungstenite::tungstenite::Message;

struct Env {
    dir: PathBuf,
    tmux_socket: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        // A "claude" for discovery to find: the shell keeps the script's
        // name as its process name, and sleeps below it.
        let agent = dir.join("bin/claude");
        std::fs::write(&agent, "#!/bin/sh\nsleep 600\n").unwrap();
        Command::new("chmod")
            .arg("+x")
            .arg(&agent)
            .status()
            .unwrap();
        Self {
            tmux_socket: dir.join("tmux.sock"),
            dir,
            daemon: None,
        }
    }

    fn tmux(&self, args: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux_socket)
            .args(args)
            .env_remove("TMUX")
            .output()
            .unwrap()
    }

    fn tmux_ok(&self, args: &[&str]) -> String {
        let out = self.tmux(args);
        assert!(out.status.success(), "tmux {args:?}: {:?}", out);
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn agent(&self) -> String {
        self.dir.join("bin/claude").to_string_lossy().into_owned()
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
                .env("RUST_LOG", "debug")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_until(Duration::from_secs(10), || sock.exists());
        sock
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(d) = &mut self.daemon {
            let _ = d.kill();
            let _ = d.wait();
        }
        let _ = self.tmux(&["kill-server"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(timeout: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while !f() {
        assert!(Instant::now() < end, "timed out");
        std::thread::sleep(Duration::from_millis(50));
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

/// The next event of `ws` for which `want` holds.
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

fn is(event: &Value, kind: &str) -> bool {
    event["type"] == kind
}

async fn post_hook(sock: &Path, pane: &str, event: Value) {
    let body = serde_json::json!({"pane_id": pane, "event": event}).to_string();
    let mut stream = UnixStream::connect(sock).await.unwrap();
    let request = format!(
        "POST /v1/hook HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    assert!(raw.starts_with("HTTP/1.0 204"), "{raw}");
}

/// `POST /v1/windows/new`: the status line and the body.
async fn new_window(sock: &Path, body: Value) -> (String, Value) {
    let body = body.to_string();
    let mut stream = UnixStream::connect(sock).await.unwrap();
    let request = format!(
        "POST /v1/windows/new HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    (
        head.lines().next().unwrap().to_string(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

async fn get_sessions(sock: &Path) -> Value {
    let mut stream = UnixStream::connect(sock).await.unwrap();
    stream
        .write_all(b"GET /v1/sessions HTTP/1.0\r\n\r\n")
        .await
        .unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn registry_follows_tmux_through_the_poll() {
    let mut env = Env::new();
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

    let snapshot = next_event(&mut ws, "snapshot", |e| is(e, "snapshot")).await;
    assert_eq!(snapshot["sessions"].as_array().unwrap().len(), 0);
    assert!(snapshot["host"].is_string());

    // A window that starts as an agent: the next poll finds it.
    let agent = env.agent();
    let pane = env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main",
        "-P",
        "-F",
        "#{pane_id}",
        &agent,
    ]);
    let added = next_event(&mut ws, "session.added", |e| is(e, "session.added")).await;
    assert_eq!(added["session"]["paneId"], pane.as_str());
    assert_eq!(added["session"]["agent"], "claude");

    // The daemon owns the state: hooks move it, the pane options mirror it.
    post_hook(
        &sock,
        &pane,
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt": "fix  it"}),
    )
    .await;
    // (The registry also reports what it learns from the screen: the first
    // update need not be the state's.)
    let working = next_event(&mut ws, "working", |e| {
        is(e, "session.updated") && e["session"]["state"] == "working"
    })
    .await;
    assert_eq!(working["session"]["state"], "working");
    assert_eq!(working["session"]["prompt"], "fix it");
    assert_eq!(
        env.tmux_ok(&["show-options", "-pqv", "-t", &pane, "@harness_state"]),
        "working"
    );
    post_hook(&sock, &pane, serde_json::json!({"hook_event_name": "Stop"})).await;
    let done = next_event(&mut ws, "done", |e| {
        is(e, "session.updated") && e["session"]["state"] == "done"
    })
    .await;
    assert_eq!(done["session"]["state"], "done");
    assert_eq!(
        env.tmux_ok(&["show-options", "-pqv", "-t", &pane, "@agb_state"]),
        ""
    );

    // An agent typed into an existing shell: no tmux structural change at
    // all, only the pane's current command changes.
    let shell_pane = env.tmux_ok(&["new-window", "-d", "-t", "main", "-P", "-F", "#{pane_id}"]);
    std::thread::sleep(Duration::from_millis(500));
    env.tmux_ok(&["send-keys", "-t", &shell_pane, &agent, "Enter"]);
    let typed = next_event(&mut ws, "typed agent", |e| {
        is(e, "session.added") && e["session"]["paneId"] == shell_pane.as_str()
    })
    .await;
    assert_eq!(typed["session"]["agent"], "claude");

    // A shell window goes to the tmux session of the given pane, starts in the
    // given directory and becomes the current window there.
    env.tmux_ok(&["new-session", "-d", "-s", "other", "sleep 600"]);
    let (status, window) = new_window(
        &sock,
        serde_json::json!({"cwd": "~/bin", "pane": pane.as_str()}),
    )
    .await;
    assert!(status.contains("200"), "{status}");
    let id = window["windowId"].as_str().unwrap();
    assert_eq!(
        env.tmux_ok(&["display-message", "-p", "-t", "main:", "#{window_id}"]),
        id
    );
    assert_eq!(
        env.tmux_ok(&["display-message", "-p", "-t", id, "#{pane_start_path}"]),
        env.dir.join("bin").to_string_lossy()
    );
    let (status, _) = new_window(&sock, serde_json::json!({"pane": "%9999"})).await;
    assert!(status.contains("400"), "{status}");
    env.tmux_ok(&["kill-window", "-t", id]);
    env.tmux_ok(&["kill-session", "-t", "other"]);

    // The daemon adds no session of its own to the server.
    let sessions = env.tmux_ok(&["list-sessions", "-F", "#{session_name}"]);
    assert_eq!(sessions, "main");
    let listed = get_sessions(&sock).await;
    let panes: Vec<&str> = listed["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["paneId"].as_str().unwrap())
        .collect();
    assert_eq!(panes.len(), 2, "{panes:?}");
    assert!(panes.contains(&pane.as_str()) && panes.contains(&shell_pane.as_str()));

    // Killing an agent's window removes it.
    env.tmux_ok(&["kill-pane", "-t", &pane]);
    let removed = next_event(&mut ws, "session.removed", |e| is(e, "session.removed")).await;
    assert_eq!(removed["paneId"], pane.as_str());

    // The last session closes: the daemon must not keep the server alive.
    env.tmux_ok(&["kill-session", "-t", "main"]);
    next_event(&mut ws, "last removal", |e| {
        is(e, "session.removed") && e["paneId"] == shell_pane.as_str()
    })
    .await;
    wait_until(Duration::from_secs(10), || {
        !env.tmux(&["list-sessions"]).status.success()
    });
    assert!(
        get_sessions(&sock).await["sessions"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // The daemon does not start a new server in its place, however often it
    // polls.
    std::thread::sleep(Duration::from_secs(5));
    assert!(!env.tmux(&["list-sessions"]).status.success());

    // A new server is picked up again.
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "again",
        &agent,
    ]);
    next_event(&mut ws, "session after restart", |e| is(e, "session.added")).await;
}
