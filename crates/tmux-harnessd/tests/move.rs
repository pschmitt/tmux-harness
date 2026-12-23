//! Moving an agent's tmux window (`POST /v1/sessions/{id}/move`), against an
//! isolated tmux server and stub agents: the daemon runs as a real process,
//! pointed at the server through `$TMUX`. The user's own tmux server is never
//! involved.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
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
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "thm-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        // A stub Claude: the shell keeps the script's name as its process
        // name, so detection finds it; it records its conversation the way
        // the real one does.
        let path = dir.join("bin").join("claude");
        std::fs::write(
            &path,
            format!(
                r#"#!/bin/sh
id=0b6d4a52-1111-4222-8333-$(printf %012d $$)
c={d}/.claude
mkdir -p $c/sessions $c/projects/p
printf '{{"sessionId":"%s"}}' "$id" > $c/sessions/$$.json
f=$c/projects/p/$id.jsonl
printf '%s
' '{{"type":"assistant","message":{{"role":"assistant","model":"claude-test-1","content":[{{"type":"text","text":"hi"}}]}}}}' > $f
sleep 600
"#,
                d = dir.display()
            ),
        )
        .unwrap();
        Command::new("chmod").arg("+x").arg(&path).status().unwrap();
        Self {
            tmux_socket: dir.join("tmux.sock"),
            dir,
            daemon: None,
        }
    }

    fn path(&self) -> String {
        format!(
            "{}:{}",
            self.dir.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    fn tmux(&self, args: &[&str]) -> std::process::Output {
        Command::new("tmux")
            .arg("-S")
            .arg(&self.tmux_socket)
            .args(args)
            .env_remove("TMUX")
            .env("PATH", self.path())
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
                .env("XDG_DATA_HOME", self.dir.join("data"))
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

    /// The window names of a tmux session in order, with `*` after the
    /// active one, each as `index:name`.
    fn windows(&self, session: &str) -> Vec<String> {
        self.tmux_ok(&[
            "list-windows",
            "-t",
            session,
            "-F",
            "#{window_index}:#{window_name}#{?window_active,*,}",
        ])
        .lines()
        .map(str::to_string)
        .collect()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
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

type Ws = tokio_tungstenite::WebSocketStream<UnixStream>;

async fn connect_events(sock: &Path) -> Ws {
    let stream = UnixStream::connect(sock).await.unwrap();
    let (ws, _) = tokio_tungstenite::client_async("ws://localhost/v1/events", stream)
        .await
        .unwrap();
    ws
}

/// A tmux session `main` with a shell window `sh` first and the agent windows
/// `a`..`d` after it, a second tmux session `other` with the agent window
/// `x`, and the daemon; the session ids by window name.
struct Setup {
    env: Env,
    sock: PathBuf,
    ids: std::collections::HashMap<&'static str, String>,
}

async fn setup(renumber: bool) -> Setup {
    let mut env = Env::new();
    let work = env.dir.join("work").to_string_lossy().into_owned();
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "-n",
        "sh",
        "sleep 600",
    ]);
    env.tmux_ok(&[
        "set-option",
        "-g",
        "renumber-windows",
        if renumber { "on" } else { "off" },
    ]);
    env.tmux_ok(&["new-session", "-d", "-s", "other", "-n", "sh2", "sleep 600"]);
    let sock = env.start_daemon();
    let mut panes = Vec::new();
    for (session, name) in [
        ("main", "a"),
        ("main", "b"),
        ("main", "c"),
        ("main", "d"),
        ("other", "x"),
    ] {
        let pane = env.tmux_ok(&[
            "new-window",
            "-d",
            "-t",
            &format!("{session}:"),
            "-n",
            name,
            "-c",
            &work,
            "-P",
            "-F",
            "#{pane_id}",
            "claude",
        ]);
        panes.push((name, pane));
    }
    let mut ids = std::collections::HashMap::new();
    for (name, pane) in panes {
        ids.insert(
            name,
            session_with_id(&sock, &pane).await["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    Setup { env, sock, ids }
}

impl Setup {
    async fn mv(&self, name: &str, body: &str) -> (u16, String) {
        http(
            &self.sock,
            "POST",
            &format!("/v1/sessions/{}/move", self.ids[name]),
            body,
        )
        .await
    }

    /// Window names of `main` in order, without indices and the marker.
    fn order(&self) -> String {
        self.env
            .windows("main")
            .iter()
            .map(|w| {
                w.split_once(':')
                    .unwrap()
                    .1
                    .trim_end_matches('*')
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join(",")
    }

    fn indices(&self) -> Vec<u32> {
        self.env
            .windows("main")
            .iter()
            .map(|w| w.split_once(':').unwrap().0.parse().unwrap())
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn moves_keep_the_other_windows_in_order_with_and_without_renumbering() {
    for renumber in [true, false] {
        let s = setup(renumber).await;
        assert_eq!(s.order(), "sh,a,b,c,d");
        let active = s
            .env
            .windows("main")
            .into_iter()
            .find(|w| w.ends_with('*'))
            .unwrap();
        let ws_ids = |s: &Setup| -> String {
            s.env
                .tmux_ok(&["list-windows", "-t", "main", "-F", "#{window_id}"])
        };
        let ids_before = {
            let mut v: Vec<_> = ws_ids(&s).lines().map(str::to_string).collect();
            v.sort();
            v
        };

        // First agent to the end, and back.
        let (code, body) = s.mv("a", &format!(r#"{{"after":"{}"}}"#, s.ids["d"])).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(s.order(), "sh,b,c,d,a", "renumber {renumber}");
        let (code, _) = s
            .mv("a", &format!(r#"{{"before":"{}"}}"#, s.ids["b"]))
            .await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "sh,a,b,c,d");

        // Last to the front of the agents (not before the shell window).
        let (code, _) = s
            .mv("d", &format!(r#"{{"before":"{}"}}"#, s.ids["a"]))
            .await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "sh,d,a,b,c");
        // Absolute positions: the very first, and past the end.
        let (code, _) = s.mv("c", r#"{"index":0}"#).await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "c,sh,d,a,b");
        let (code, _) = s.mv("c", r#"{"index":99}"#).await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "sh,d,a,b,c");

        // Middle.
        let (code, _) = s.mv("d", &format!(r#"{{"after":"{}"}}"#, s.ids["a"])).await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "sh,a,d,b,c");
        let (code, _) = s
            .mv("c", &format!(r#"{{"before":"{}"}}"#, s.ids["d"]))
            .await;
        assert_eq!(code, 200);
        assert_eq!(s.order(), "sh,a,c,d,b");

        // No-ops: already there, next to itself.
        let (code, body) = s
            .mv("c", &format!(r#"{{"before":"{}"}}"#, s.ids["d"]))
            .await;
        assert_eq!(code, 200);
        assert!(body.contains(r#""moved":false"#), "{body}");
        let (code, body) = s.mv("b", &format!(r#"{{"after":"{}"}}"#, s.ids["b"])).await;
        assert_eq!(code, 200);
        assert!(body.contains(r#""moved":false"#), "{body}");
        assert_eq!(s.order(), "sh,a,c,d,b");

        // Nothing created or killed, the active window is the same one, and
        // the numbering has no new gaps beyond what it had.
        let mut ids_after: Vec<_> = ws_ids(&s).lines().map(str::to_string).collect();
        ids_after.sort();
        assert_eq!(ids_before, ids_after);
        assert_eq!(
            s.env
                .windows("main")
                .into_iter()
                .find(|w| w.ends_with('*'))
                .unwrap()
                .split_once(':')
                .unwrap()
                .1,
            active.split_once(':').unwrap().1
        );
        assert_eq!(s.indices(), {
            let mut v = s.indices();
            v.sort();
            v
        });
        // The other tmux session is untouched.
        assert_eq!(s.env.windows("other").len(), 2);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_is_announced_and_refused_across_tmux_sessions() {
    let s = setup(true).await;
    let mut ws = connect_events(&s.sock).await;
    next_event(&mut ws, "snapshot", |e| e["type"] == "snapshot").await;

    let (code, body) = s.mv("a", &format!(r#"{{"after":"{}"}}"#, s.ids["c"])).await;
    assert_eq!(code, 200, "{body}");
    assert!(body.contains(r#""moved":true"#), "{body}");
    // The moved window and the two it passed are announced with their new
    // indices (sh=0, b=1, c=2, a=3, d=4), in any order.
    let mut missing = vec![("a", 3), ("b", 1), ("c", 2)];
    while !missing.is_empty() {
        let found = |e: &Value| {
            missing.iter().position(|(name, index)| {
                e["type"] == "session.updated"
                    && e["session"]["id"] == s.ids[*name].as_str()
                    && e["session"]["windowIndex"] == *index
            })
        };
        let event = next_event(&mut ws, &format!("{missing:?}"), |e| found(e).is_some()).await;
        let (name, _) = missing.remove(found(&event).unwrap());
        assert_eq!(event["session"]["windowName"], name);
    }

    // Across tmux sessions: refused, nothing moved.
    let (code, _) = s
        .mv("a", &format!(r#"{{"before":"{}"}}"#, s.ids["x"]))
        .await;
    assert_eq!(code, 409);
    assert_eq!(s.order(), "sh,b,c,a,d");
    // Malformed: none or several of the three.
    for body in [
        "{}".to_string(),
        format!(r#"{{"before":"{0}","after":"{0}"}}"#, s.ids["b"]),
        format!(r#"{{"before":"{}","index":1}}"#, s.ids["b"]),
    ] {
        assert_eq!(s.mv("a", &body).await.0, 400, "{body}");
    }
    // Unknown session, unknown anchor.
    let (code, _) = http(&s.sock, "POST", "/v1/sessions/nope/move", r#"{"index":0}"#).await;
    assert_eq!(code, 404);
    let (code, _) = s.mv("a", r#"{"before":"nope"}"#).await;
    assert_eq!(code, 404);
    assert_eq!(s.order(), "sh,b,c,a,d");
}

/// The window names of a tmux session, comma-separated, `*` on the active one.
fn names(s: &Setup, session: &str) -> String {
    s.env
        .windows(session)
        .iter()
        .map(|w| w.split_once(':').unwrap().1.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn session_id(s: &Setup, name: &str) -> String {
    s.env
        .tmux_ok(&["display-message", "-p", "-t", name, "#{session_id}"])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_window_moves_to_another_tmux_session_and_stays_the_same_conversation() {
    for renumber in [true, false] {
        let s = setup(renumber).await;
        let (main, other) = (session_id(&s, "main"), session_id(&s, "other"));
        s.env.tmux_ok(&["select-window", "-t", "main:c"]);
        s.env.tmux_ok(&["select-window", "-t", "other:sh2"]);
        let before = sessions(&s.sock).await;
        let a = before
            .iter()
            .find(|x| x["id"] == s.ids["a"].as_str())
            .unwrap();
        let mut ws = connect_events(&s.sock).await;
        next_event(&mut ws, "snapshot", |e| e["type"] == "snapshot").await;

        // To its end. Neither session changes its current window.
        let (code, body) = s.mv("a", &format!(r#"{{"tmuxSession":"{other}"}}"#)).await;
        assert_eq!(code, 200, "{body}");
        assert!(body.contains(r#""moved":true"#), "{body}");
        assert_eq!(names(&s, "main"), "sh,b,c*,d", "renumber {renumber}");
        assert_eq!(names(&s, "other"), "sh2*,x,a");
        assert_eq!(s.indices() == [0, 1, 2, 3], renumber, "{:?}", s.indices());
        let id = s.ids["a"].clone();
        let event = next_event(&mut ws, "a in other", |e| {
            e["type"] == "session.updated"
                && e["session"]["id"] == id.as_str()
                && e["session"]["tmuxSession"] == other.as_str()
        })
        .await;
        let now = &event["session"];
        assert_eq!(now["tmuxSessionName"], "other");
        for key in ["paneId", "windowId", "windowName", "agent", "model"] {
            assert_eq!(now[key], a[key], "{key}");
        }

        // Back, before an anchor there; then behind one, from the other side.
        let body = format!(r#"{{"tmuxSession":"{main}","before":"{}"}}"#, s.ids["b"]);
        assert_eq!(s.mv("a", &body).await.0, 200);
        assert_eq!(names(&s, "main"), "sh,a,b,c*,d");
        let body = format!(r#"{{"tmuxSession":"{other}","after":"{}"}}"#, s.ids["x"]);
        assert_eq!(s.mv("b", &body).await.0, 200);
        assert_eq!(names(&s, "other"), "sh2*,x,b");
        let body = format!(r#"{{"tmuxSession":"{other}","index":0}}"#);
        assert_eq!(s.mv("d", &body).await.0, 200);
        assert_eq!(names(&s, "other"), "d,sh2*,x,b");
        assert_eq!(names(&s, "main"), "sh,a,c*");

        // The current window of its session may leave.
        let (code, body) = s.mv("c", &format!(r#"{{"tmuxSession":"{other}"}}"#)).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(names(&s, "other"), "d,sh2*,x,b,c");
        assert!(names(&s, "main").contains('*'));

        // Naming its own tmux session: the end of it.
        let (code, _) = s.mv("d", &format!(r#"{{"tmuxSession":"{other}"}}"#)).await;
        assert_eq!(code, 200);
        assert_eq!(names(&s, "other"), "sh2*,x,b,c,d");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_that_would_break_something_is_refused() {
    let s = setup(true).await;
    let (main, other) = (session_id(&s, "main"), session_id(&s, "other"));
    let to = |id: &str| format!(r#"{{"tmuxSession":"{id}"}}"#);
    let unchanged = || {
        assert_eq!(s.order(), "sh,a,b,c,d");
    };

    // No such session, a name instead of an id.
    assert_eq!(s.mv("a", &to("$99")).await.0, 404);
    assert_eq!(s.mv("a", &to("other")).await.0, 400);
    // An anchor that is not in the tmux session asked for.
    let body = format!(r#"{{"tmuxSession":"{other}","before":"{}"}}"#, s.ids["b"]);
    assert_eq!(s.mv("a", &body).await.0, 409);
    unchanged();

    // A terminal of the web UI is no target, and a session grouped with the
    // source shows the same windows.
    s.env
        .tmux_ok(&["new-session", "-d", "-t", "main", "-s", "web-1"]);
    s.env
        .tmux_ok(&["set-option", "-t", "web-1", "@harness_viewer", "1"]);
    let viewer = session_id(&s, "web-1");
    assert_eq!(s.mv("a", &to(&viewer)).await.0, 404);
    s.env
        .tmux_ok(&["new-session", "-d", "-t", "main", "-s", "twin"]);
    let (code, body) = s.mv("a", &to(&session_id(&s, "twin"))).await;
    assert_eq!(code, 409, "{body}");
    assert!(body.contains("grouped"), "{body}");
    unchanged();
    s.env.tmux_ok(&["kill-session", "-t", "twin"]);

    // Out of a group, the whole group follows.
    let (code, body) = s.mv("d", &to(&other)).await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(s.order(), "sh,a,b,c");
    assert_eq!(s.env.windows("web-1").len(), 4);
    s.env.tmux_ok(&["kill-session", "-t", "web-1"]);

    // The last window of a tmux session.
    s.env.tmux_ok(&["kill-window", "-t", "other:sh2"]);
    s.env.tmux_ok(&["kill-window", "-t", "other:d"]);
    assert_eq!(names(&s, "other"), "x*");
    let (code, body) = s.mv("x", &to(&main)).await;
    assert_eq!(code, 409, "{body}");
    assert!(body.contains("last window"), "{body}");
    assert_eq!(names(&s, "other"), "x*");
    assert_eq!(s.order(), "sh,a,b,c");
}
