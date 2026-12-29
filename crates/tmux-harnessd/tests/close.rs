//! Closing an agent and resuming it, against an isolated tmux server and
//! stub agents: the daemon runs as a real process, pointed at the server
//! through `$TMUX`. The user's own tmux server is never involved.
//!
//! The stubs are shell scripts named like the agents (the shell keeps the
//! script's name as its process name, so detection finds them). They record
//! their conversation the way the real agents do (Claude: a session file and
//! a transcript, Codex: an open rollout file, Antigravity: an open
//! conversation file) and log their arguments. They name their model in the
//! transcript the way the real ones do (Claude: an assistant record, Codex: a
//! `turn_context` record), so the daemon reports it and the resume command
//! has to carry it. OpenCode has no per-process conversation: its stubs name
//! the terminal `OC | <title>` as the real TUI does, a `sqlite3` stub answers
//! the daemon's queries for the sessions of a directory, and a small fake of
//! the background server answers the model of a session and records the
//! model switch that follows a resume.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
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
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "thc-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("work")).unwrap();
        let d = dir.display().to_string();
        let fill = |script: &str| {
            script
                .replace("@D@", &d)
                .replace("@CLAUDE_ID@", CLAUDE_ID)
                .replace("@CODEX_ID@", CODEX_ID)
                .replace("@AGY_ID@", AGY_ID)
        };
        let stubs = [
            (
                "claude",
                fill(
                    r#"#!/bin/sh
id=@CLAUDE_ID@
[ "$1" = --resume ] && id=$2
c=@D@/.claude
mkdir -p $c/sessions $c/projects/p
printf '{"sessionId":"%s"}' "$id" > $c/sessions/$$.json
f=$c/projects/p/$id.jsonl
[ -s $f ] || printf '%s
' '{"type":"assistant","message":{"role":"assistant","model":"claude-test-1","content":[{"type":"text","text":"hi"}]}}' > $f
echo "claude $*" >> @D@/args.log
sleep 600
"#,
                ),
            ),
            (
                "codex",
                fill(
                    r#"#!/bin/sh
id=@CODEX_ID@
[ "$1" = resume ] && id=$2
mkdir -p @D@/codex
f=@D@/codex/rollout-2026-01-01T00-00-00-$id.jsonl
[ -s $f ] || printf '%s
' '{"type":"turn_context","payload":{"model":"gpt-test"}}' > $f
exec 3>>$f
echo "codex $*" >> @D@/args.log
sleep 600
"#,
                ),
            ),
            (
                "agy",
                fill(
                    r#"#!/bin/sh
id=@AGY_ID@
[ "$1" = --conversation ] && id=$2
mkdir -p @D@/agy/conversations
exec 3>>@D@/agy/conversations/$id.db
echo "agy $*" >> @D@/args.log
sleep 600
"#,
                ),
            ),
            // OpenCode: the session it shows is told by the terminal title
            // alone; the session to show comes from $STUB_SESSION or --session.
            (
                "opencode",
                fill(
                    r#"#!/bin/sh
id=$STUB_SESSION
[ "$1" = --session ] && id=$2
case $id in
  ses_one) printf ']2;OC | Fix login' ;;
  ses_two) printf ']2;OC | Add cache' ;;
esac
echo "opencode $*" >> @D@/args.log
sleep 600
"#,
                ),
            ),
            // The daemon asks the database with `sqlite3 -readonly DB SQL`
            // for the sessions of the directory (id, creation time in ms,
            // title), newest first. Both are a day old, unless the test
            // created `new_session`: a session made after any TUI started.
            (
                "sqlite3",
                fill(
                    r#"#!/bin/sh
case $3 in
  *"LIMIT 1"*) printf 'ses_two\n' ;;
  *session_v2*)
    [ -f @D@/new_session ] && printf 'ses_new\t99999999999999\t\n'
    printf 'ses_two\t1000\tAdd cache\nses_one\t1000\tFix login\n' ;;
esac
"#,
                ),
            ),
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
                .env("XDG_DATA_HOME", self.dir.join("data"))
                .env("XDG_CACHE_HOME", self.dir.join("cache"))
                .env("TMUX_HARNESS_CONFIRM_TIMEOUT_MS", "1500")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        wait_until("the daemon socket", PATIENCE, || sock.exists());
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

/// How long to wait for what happens in a second on an idle machine: builders
/// run the tests next to other builds.
const PATIENCE: Duration = Duration::from_secs(60);

/// One request; the status code and the body.
async fn http(sock: &Path, method: &str, path: &str, body: &str) -> (u16, String) {
    let raw = http_raw(sock, method, path, body).await;
    let (head, body) = raw.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, body.to_string())
}

async fn http_raw(sock: &Path, method: &str, path: &str, body: &str) -> String {
    let mut stream = UnixStream::connect(sock).await.unwrap();
    let request = format!(
        "{method} {path} HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).await.unwrap();
    raw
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
    let end = Instant::now() + PATIENCE;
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
    tokio::time::timeout(PATIENCE, wait)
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

/// The window of a pane that was just opened. `pane_current_path` follows the pane's
/// process, and right after tmux forks it that process has not yet changed into the
/// window's directory, so the path is read until it settles.
fn assert_window(env: &Env, pane: &str, expected: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let got = window_of(env, pane);
        if got == expected {
            return;
        }
        if std::time::Instant::now() >= deadline {
            assert_eq!(got, expected);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn new_claude_pane(env: &Env) -> String {
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "sleep 600",
    ]);
    env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main:",
        "-c",
        &env.dir.join("work").to_string_lossy(),
        "-P",
        "-F",
        "#{pane_id}",
        "claude",
    ])
}

/// Refuse the daemon's kill command, or hold it before/after applying the
/// kill. Other tmux calls are unchanged. The held process exits when the test
/// releases it or its temporary directory is removed during cleanup.
fn install_kill_shim(env: &Env) {
    let real_tmux = Command::new("sh")
        .args(["-c", "command -v tmux"])
        .output()
        .unwrap();
    assert!(real_tmux.status.success());
    let real_tmux = String::from_utf8_lossy(&real_tmux.stdout);
    let script = format!(
        r#"#!/bin/sh
for arg do
  [ "$arg" = kill-pane ] || continue
  if [ -f "{dir}/fail-kill" ]; then
    echo 'injected kill failure' >&2
    exit 1
  fi
  if [ -f "{dir}/hold-kill" ]; then
    if [ -f "{dir}/kill-first" ]; then
      "{tmux}" "$@" || exit $?
    fi
    printf '%s\n' "$$" > "{dir}/kill-entered"
    while [ -d "{dir}" ] && [ ! -f "{dir}/release-kill" ]; do sleep 0.05; done
    exit 1
  fi
  break
done
exec "{tmux}" "$@"
"#,
        dir = env.dir.display(),
        tmux = real_tmux.trim()
    );
    let shim = env.dir.join("bin/tmux");
    std::fs::write(&shim, script).unwrap();
    assert!(
        Command::new("chmod")
            .arg("+x")
            .arg(&shim)
            .status()
            .unwrap()
            .success()
    );
}

fn closed_records(env: &Env) -> Value {
    serde_json::from_slice(&std::fs::read(env.dir.join("state/tmux-harness/closed.json")).unwrap())
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_kill_withdraws_saved_record() {
    let mut env = Env::new();
    install_kill_shim(&env);
    std::fs::write(env.dir.join("fail-kill"), "").unwrap();
    let pane = new_claude_pane(&env);
    let sock = env.start_daemon();
    let session = session_with_id(&sock, &pane).await;
    let id = session["id"].as_str().unwrap();
    let (status, _) = http(&sock, "POST", &format!("/v1/sessions/{id}/close"), "").await;
    assert_eq!(status, 502);
    assert_eq!(closed_records(&env), serde_json::json!([]));
    assert!(
        env.tmux_ok(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .any(|id| id == pane)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_stop_during_close_preserves_recovery_record() {
    for kill_first in [false, true] {
        let mut env = Env::new();
        install_kill_shim(&env);
        std::fs::write(env.dir.join("hold-kill"), "").unwrap();
        if kill_first {
            std::fs::write(env.dir.join("kill-first"), "").unwrap();
        }
        let pane = new_claude_pane(&env);
        let sock = env.start_daemon();
        let session = session_with_id(&sock, &pane).await;
        let id = session["id"].as_str().unwrap().to_string();
        let request = tokio::spawn({
            let sock = sock.clone();
            async move {
                let mut stream = UnixStream::connect(sock).await.unwrap();
                let request =
                    format!("POST /v1/sessions/{id}/close HTTP/1.0\r\nContent-Length: 0\r\n\r\n");
                stream.write_all(request.as_bytes()).await.unwrap();
                let mut bytes = Vec::new();
                let _ = stream.read_to_end(&mut bytes).await;
            }
        });
        wait_until("kill command entered", PATIENCE, || {
            env.dir.join("kill-entered").exists()
        });
        let records = closed_records(&env);
        assert_eq!(records.as_array().unwrap().len(), 1);
        let token = records[0]["token"].as_str().unwrap();
        assert_eq!(records[0]["agentSession"], CLAUDE_ID);
        env.stop_daemon();
        std::fs::write(env.dir.join("release-kill"), "").unwrap();
        request.await.unwrap();
        assert_eq!(closed_records(&env), records);
        let still_live = env
            .tmux_ok(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .any(|id| id == pane);
        assert_eq!(still_live, !kill_first);
        if kill_first {
            // The close response was lost, but its record still works once the
            // caller recovers the token. Never resume the still-live case.
            let sock = env.start_daemon();
            let (status, body) = http(
                &sock,
                "POST",
                "/v1/sessions/resume",
                &serde_json::json!({"token":token}).to_string(),
            )
            .await;
            assert_eq!(status, 200, "{body}");
            assert_eq!(closed_records(&env), serde_json::json!([]));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn save_failure_does_not_prevent_close_or_volatile_resume() {
    let mut env = Env::new();
    let state = env.dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join("tmux-harness"), "not a directory").unwrap();
    let pane = new_claude_pane(&env);
    let sock = env.start_daemon();
    let session = session_with_id(&sock, &pane).await;
    let id = session["id"].as_str().unwrap();
    let raw = http_raw(&sock, "POST", &format!("/v1/sessions/{id}/close"), "").await;
    assert!(raw.starts_with("HTTP/1.0 200"), "{raw}");
    assert!(
        raw.to_ascii_lowercase()
            .contains("\r\nx-tmux-harness-resume-volatile: true\r\n"),
        "{raw}"
    );
    let closed: Value = serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap();
    assert_eq!(closed["resumable"], true);
    let token = closed["resume"].as_str().unwrap();
    let body = serde_json::json!({"token":token}).to_string();
    let (status, result) = http(&sock, "POST", "/v1/sessions/resume", &body).await;
    assert_eq!(status, 200, "{result}");
    assert_eq!(
        http(&sock, "POST", "/v1/sessions/resume", &body).await.0,
        404
    );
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

    // (agent, window index, the model it reports, the argument line its
    // resume must log: the model goes with it; Antigravity reports none)
    let cases = [
        (
            "claude",
            7,
            Some("claude-test-1"),
            format!("claude --resume {CLAUDE_ID} --model claude-test-1"),
        ),
        (
            "codex",
            8,
            Some("gpt-test"),
            format!("codex resume {CODEX_ID} --model gpt-test"),
        ),
        ("agy", 9, None, format!("agy --conversation {AGY_ID}")),
    ];
    for (agent, index, model, resumed) in cases {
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
        if let Some(model) = model {
            // The daemon follows the transcript and reports its model.
            let end = Instant::now() + PATIENCE;
            while !sessions(&sock)
                .await
                .iter()
                .any(|s| s["paneId"] == pane.as_str() && s["model"] == model)
            {
                assert!(Instant::now() < end, "no model for {agent}");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }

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
        assert_window(
            &env,
            &new_pane,
            &format!("main:{index}:{agent}-win:{work_s}"),
        );
        wait_until("the resume command", PATIENCE, || {
            env.args_log().lines().any(|l| l == resumed)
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
    let end = Instant::now() + PATIENCE;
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

/// A stand-in for OpenCode's background server: `GET /api/session/{id}`
/// answers the session's model, `POST /api/session/{id}/model` is recorded
/// as `(id, body)`, everything else is 404.
struct FakeOpencode {
    switches: Arc<Mutex<Vec<(String, String)>>>,
}

impl FakeOpencode {
    fn start(env: &Env) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = env.dir.join("state/opencode");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join("service.json"),
            format!(
                r#"{{"url":"http://127.0.0.1:{port}","pid":{}}}"#,
                std::process::id()
            ),
        )
        .unwrap();
        let switches = Arc::new(Mutex::new(Vec::new()));
        let recorded = switches.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                let (head, mut body) = loop {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break (String::new(), Vec::new());
                    }
                    raw.extend_from_slice(&chunk[..n]);
                    if let Some(end) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
                        break (head, raw[end + 4..].to_vec());
                    }
                };
                let length = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(str::to_string)
                    })
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                while body.len() < length {
                    let n = stream.read(&mut chunk).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    body.extend_from_slice(&chunk[..n]);
                }
                let mut words = head.split_whitespace();
                let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
                let (status, answer) = match (method, path.strip_prefix("/api/session/")) {
                    ("GET", Some(id)) => {
                        let model = match id {
                            "ses_one" => {
                                r#"{"providerID":"fake","id":"model-one","variant":"high"}"#
                            }
                            _ => r#"{"providerID":"fake","id":"model-two","variant":"default"}"#,
                        };
                        (
                            "200 OK",
                            format!(r#"{{"data":{{"id":"{id}","model":{model}}}}}"#),
                        )
                    }
                    ("POST", Some(rest)) if rest.ends_with("/model") => {
                        recorded.lock().unwrap().push((
                            rest.trim_end_matches("/model").to_string(),
                            String::from_utf8_lossy(&body).into_owned(),
                        ));
                        ("204 No Content", String::new())
                    }
                    _ => ("404 Not Found", String::new()),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        Self { switches }
    }
}

/// Two OpenCode panes in one directory: each pane has and resumes the
/// session its terminal title names, and the model of that session is
/// switched through the server (OpenCode's TUI takes no `--model`). A pane
/// without a title is a new, empty conversation, not the newest session of
/// the directory, until a session is created after its start.
#[tokio::test(flavor = "multi_thread")]
async fn opencode_panes_of_one_directory_resume_their_own_sessions() {
    let mut env = Env::new();
    let work = env.dir.join("work");
    let work_s = work.to_string_lossy().into_owned();
    std::fs::create_dir_all(env.dir.join("data/opencode")).unwrap();
    std::fs::write(env.dir.join("data/opencode/opencode.db"), "").unwrap();
    let server = FakeOpencode::start(&env);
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

    let mut panes = Vec::new();
    for (index, id) in [(5, "ses_one"), (6, "ses_two")] {
        let pane = env.tmux_ok(&[
            "new-window",
            "-d",
            "-t",
            &format!("main:{index}"),
            "-n",
            &format!("oc-{id}"),
            "-c",
            &work_s,
            "-P",
            "-F",
            "#{pane_id}",
            &format!("STUB_SESSION={id} opencode"),
        ]);
        panes.push((pane, id, index));
    }
    for (pane, id, index) in panes {
        // The terminal title names the session, so each pane has its own id.
        let want_id = format!("opencode:{id}");
        let end = Instant::now() + PATIENCE;
        let session = loop {
            let found = sessions(&sock)
                .await
                .into_iter()
                .find(|s| s["paneId"] == pane.as_str() && s["id"] == want_id.as_str());
            if let Some(found) = found {
                break found;
            }
            assert!(Instant::now() < end, "no session {want_id} for {pane}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };

        let (status, body) = http(
            &sock,
            "POST",
            &format!("/v1/sessions/{}/close", session["id"].as_str().unwrap()),
            "",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let closed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(closed["resumable"], true, "{id}: {body}");
        let (status, body) = http(
            &sock,
            "POST",
            "/v1/sessions/resume",
            &serde_json::json!({ "token": closed["resume"] }).to_string(),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let back: Value = serde_json::from_str(&body).unwrap();
        assert_window(
            &env,
            back["paneId"].as_str().unwrap(),
            &format!("main:{index}:oc-{id}:{work_s}"),
        );
        // Its own session, and no --model: the TUI refuses it.
        let resumed = format!("opencode --session {id}");
        wait_until("the resume command", PATIENCE, || {
            env.args_log().lines().any(|l| l == resumed)
        });
        // The model of the session is set through the server afterwards.
        let want = match id {
            "ses_one" => r#"{"model":{"id":"model-one","providerID":"fake","variant":"high"}}"#,
            _ => r#"{"model":{"id":"model-two","providerID":"fake"}}"#,
        };
        let want: Value = serde_json::from_str(want).unwrap();
        wait_until("the model switch", PATIENCE, || {
            server
                .switches
                .lock()
                .unwrap()
                .iter()
                .any(|(session, body)| {
                    session == id
                        && serde_json::from_str::<Value>(body).ok().as_ref() == Some(&want)
                })
        });
    }
    // Nothing was resumed as the guess for the other pane.
    assert_eq!(
        env.args_log()
            .lines()
            .filter(|l| *l == "opencode --session ses_two")
            .count(),
        1
    );

    // A new TUI (no title yet) in the directory of two older sessions is an
    // empty conversation of its own, not the newest of them.
    let mut ws = connect_events(&sock).await;
    next_event(&mut ws, "snapshot", |e| e["type"] == "snapshot").await;
    let pane = env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main",
        "-c",
        &work_s,
        "-P",
        "-F",
        "#{pane_id}",
        "opencode",
    ]);
    let end = Instant::now() + PATIENCE;
    let fresh = loop {
        if let Some(s) = sessions(&sock)
            .await
            .into_iter()
            .find(|s| s["paneId"] == pane.as_str())
        {
            break s;
        }
        assert!(Instant::now() < end, "no session for {pane}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    let pane_id = format!("opencode:pane-{}", pane.trim_start_matches('%'));
    assert_eq!(fresh["id"], pane_id.as_str());
    // It stays so through several rescans.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let again = sessions(&sock)
        .await
        .into_iter()
        .find(|s| s["paneId"] == pane.as_str())
        .unwrap();
    assert_eq!(again["id"], pane_id.as_str());
    let (status, body) = http(
        &sock,
        "GET",
        &format!("/v1/sessions/{pane_id}/messages"),
        "",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let messages: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(messages["items"].as_array().unwrap().len(), 0, "{body}");

    // A session created after the TUI started is its own once it exists; the
    // id changes, the event stream says so and the old id points to the new.
    std::fs::write(env.dir.join("new_session"), "").unwrap();
    // OpenCode writes its database (here: the WAL) when it creates a session;
    // the daemon only asks again when the files changed.
    std::fs::write(env.dir.join("data/opencode/opencode.db-wal"), "ses_new").unwrap();
    let replaced = next_event(&mut ws, "session.replaced", |e| {
        e["type"] == "session.replaced" && e["paneId"] == pane.as_str()
    })
    .await;
    assert_eq!(replaced["old"], pane_id.as_str());
    assert_eq!(replaced["new"], "opencode:ses_new");
    let (status, body) = http(
        &sock,
        "GET",
        &format!("/v1/sessions/{pane_id}/messages"),
        "",
    )
    .await;
    assert_eq!(status, 404, "{body}");
    let hint: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(hint["error"], "replaced");
    assert_eq!(hint["replacedBy"], "opencode:ses_new");
    let (status, _) = http(&sock, "GET", "/v1/sessions/opencode:nobody/messages", "").await;
    assert_eq!(status, 404);
    let (status, body) = http(&sock, "GET", "/v1/sessions/opencode:ses_new/messages", "").await;
    assert_eq!(status, 200, "{body}");

    // Closing it records exactly that session.
    let (status, body) = http(&sock, "POST", "/v1/sessions/opencode:ses_new/close", "").await;
    assert_eq!(status, 200, "{body}");
    let closed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(closed["resumable"], true, "{body}");

    // A pane whose title names no session of the directory and that has no
    // newer session is closed, not guessed.
    std::fs::remove_file(env.dir.join("new_session")).unwrap();
    std::fs::write(env.dir.join("data/opencode/opencode.db-wal"), "").unwrap();
    let pane = env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main",
        "-c",
        &work_s,
        "-P",
        "-F",
        "#{pane_id}",
        "opencode",
    ]);
    let end = Instant::now() + PATIENCE;
    while sessions(&sock)
        .await
        .iter()
        .all(|s| s["paneId"] != pane.as_str())
    {
        assert!(Instant::now() < end, "no session for {pane}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (status, body) = http(
        &sock,
        "POST",
        &format!("/v1/sessions/%25{}/close", pane.trim_start_matches('%')),
        "",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let closed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(closed["resumable"], false, "{body}");
    assert!(
        !env.tmux_ok(&["list-panes", "-a", "-F", "#{pane_id}"])
            .lines()
            .any(|l| l == pane)
    );
}

/// Failed sends say how far they got: `phase` and `duplicateRisk`, in the HTTP answer and the
/// WebSocket `error` frame. The Claude stub has no composer on its screen, so its prompt is
/// typed unverified and its transcript never shows it.
#[tokio::test(flavor = "multi_thread")]
async fn failed_sends_carry_phase_and_duplicate_risk() {
    let mut env = Env::new();
    let work_s = env.dir.join("work").to_string_lossy().into_owned();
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
    let pane = env.tmux_ok(&[
        "new-window",
        "-d",
        "-t",
        "main:7",
        "-n",
        "claude-win",
        "-c",
        &work_s,
        "-P",
        "-F",
        "#{pane_id}",
        "claude",
    ]);
    let session = session_with_id(&sock, &pane).await;
    let id = session["id"].as_str().unwrap().to_string();
    let path = format!("/v1/sessions/{id}/send");

    // A control byte is refused before anything is written.
    let (status, body) = http(&sock, "POST", &path, r#"{"text":"a\u001b[2Jb"}"#).await;
    assert_eq!(status, 400, "{body}");
    let e: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(e["code"], "invalid_prompt");
    assert_eq!(e["phase"], "before_write");
    assert_eq!(e["duplicateRisk"], false);

    // The same through the WebSocket.
    let stream = UnixStream::connect(&sock).await.unwrap();
    let (mut ws, _) =
        tokio_tungstenite::client_async(format!("ws://localhost/v1/sessions/{id}/ws"), stream)
            .await
            .unwrap();
    use futures_util::SinkExt;
    ws.send(Message::Text(r#"{"type":"send","text":"a\u0003b"}"#.into()))
        .await
        .unwrap();
    let frame = next_event(&mut ws, "error frame", |e| e["type"] == "error").await;
    assert_eq!(frame["code"], "invalid_prompt");
    assert_eq!(frame["phase"], "before_write");
    assert_eq!(frame["duplicateRisk"], false);

    // Enter went in, the transcript does not show the prompt.
    let (status, body) = http(&sock, "POST", &path, r#"{"text":"hello there"}"#).await;
    assert_eq!(status, 502, "{body}");
    let e: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(e["code"], "delivery_unconfirmed");
    assert_eq!(e["phase"], "after_enter_unknown");
    assert_eq!(e["duplicateRisk"], true);
}

/// Claude clears its composer and queues a prompt with a file a moment later: the record of its
/// queue confirms the send, not only a prompt in the conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_that_goes_into_the_queue_late_is_reported_as_queued() {
    let mut env = Env::new();
    let dir = env.dir.join(".claude/projects/p");
    std::fs::create_dir_all(&dir).unwrap();
    let transcript = dir.join(format!("{CLAUDE_ID}.jsonl"));
    let text =
        "/home/u/.cache/tmux-harness/uploads/0ea34a7c9aea98488f71ca80_clip.mp4\nLook at this";
    let queued = |text: &str| {
        let record =
            serde_json::json!({"type": "queue-operation", "operation": "enqueue", "content": text});
        format!("{record}\n")
    };
    // The same words wait there from before: they confirm nothing
    let first = r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"First"}}"#;
    std::fs::write(&transcript, format!("{first}\n{}", queued(text))).unwrap();
    let pane = new_claude_pane(&env);
    let sock = env.start_daemon();
    let session = session_with_id(&sock, &pane).await;
    let path = format!("/v1/sessions/{}/send", session["id"].as_str().unwrap());
    let body = serde_json::json!({"text": text}).to_string();

    let (status, answer) = http(&sock, "POST", &path, &body).await;
    assert_eq!(status, 502, "{answer}");

    let (answer, ()) = tokio::join!(http(&sock, "POST", &path, &body), async {
        // Within the 1.5 s this daemon waits, after the look at the screen
        tokio::time::sleep(Duration::from_millis(900)).await;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&transcript)
            .unwrap();
        std::io::Write::write_all(&mut file, queued(text).as_bytes()).unwrap();
    });
    let (status, answer) = answer;
    assert_eq!(status, 200, "{answer}");
    let report: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(report["queued"], true, "{answer}");
    assert_eq!(report["delivered"], false, "{answer}");
}

/// Editing an earlier prompt: the conversation up to it opens in a second
/// window, and the first one is not touched.
#[tokio::test(flavor = "multi_thread")]
async fn a_branch_opens_beside_the_conversation() {
    let mut env = Env::new();
    let dir = env.dir.join(".claude/projects/p");
    std::fs::create_dir_all(&dir).unwrap();
    let transcript = dir.join(format!("{CLAUDE_ID}.jsonl"));
    let records = [
        r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"First"}}"#,
        r#"{"type":"assistant","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","model":"claude-test-1","content":[{"type":"text","text":"One"}]}}"#,
        r#"{"type":"user","uuid":"u2","parentUuid":"a1","message":{"role":"user","content":"Second"}}"#,
        r#"{"type":"assistant","uuid":"a2","parentUuid":"u2","message":{"role":"assistant","model":"claude-test-1","content":[{"type":"text","text":"Two"}]}}"#,
    ];
    let original = records.join("\n") + "\n";
    std::fs::write(&transcript, &original).unwrap();
    let pane = new_claude_pane(&env);
    let sock = env.start_daemon();
    let session = session_with_id(&sock, &pane).await;
    let id = session["id"].as_str().unwrap();
    let (_, body) = http(&sock, "GET", &format!("/v1/sessions/{id}/messages"), "").await;
    let page: Value = serde_json::from_str(&body).unwrap();
    let prompt = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["text"] == "Second")
        .unwrap();
    let path = format!("/v1/sessions/{id}/branch");

    let (status, _) = http(&sock, "POST", &path, r#"{"item":"u-99"}"#).await;
    assert_eq!(status, 404);
    let request = serde_json::json!({"item": prompt["id"]}).to_string();
    let (status, body) = http(&sock, "POST", &path, &request).await;
    assert_eq!(status, 200, "{body}");
    let opened: Value = serde_json::from_str(&body).unwrap();
    let new_pane = opened["paneId"].as_str().unwrap();
    assert_ne!(new_pane, pane);
    let branch = session_with_id(&sock, new_pane).await;
    let branch_id = branch["id"]
        .as_str()
        .unwrap()
        .strip_prefix("claude:")
        .unwrap();
    assert_ne!(branch_id, CLAUDE_ID);
    let copy = std::fs::read_to_string(dir.join(format!("{branch_id}.jsonl"))).unwrap();
    assert!(copy.contains("One") && !copy.contains("Second"), "{copy}");
    assert_eq!(std::fs::read_to_string(&transcript).unwrap(), original);
    wait_until("the resume", PATIENCE, || {
        env.args_log().contains(&format!(
            "claude --resume {branch_id} --model claude-test-1"
        ))
    });
    // The first one still runs
    assert!(
        sessions(&sock)
            .await
            .iter()
            .any(|s| s["paneId"] == pane.as_str())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repeated_start_opens_one_window() {
    let mut env = Env::new();
    new_claude_pane(&env);
    let sock = env.start_daemon();
    let cwd = env.dir.join("work").display().to_string();
    let start =
        |id: &str| serde_json::json!({"agent": "codex", "cwd": cwd, "operationId": id}).to_string();
    let windows = |env: &Env| env.tmux_ok(&["list-windows", "-a"]).lines().count();
    let before = windows(&env);
    let (status, body) = http(&sock, "GET", "/v1/starts/one", "").await;
    assert_eq!(status, 404);
    assert!(body.contains("operation_unknown"), "{body}");

    // Twice at once, as from two tabs
    let body = start("one");
    let (a, b) = tokio::join!(
        http(&sock, "POST", "/v1/sessions/new", &body),
        http(&sock, "POST", "/v1/sessions/new", &body)
    );
    assert_eq!((a.0, b.0), (200, 200), "{a:?} {b:?}");
    let pane = |body: &str| {
        serde_json::from_str::<Value>(body).unwrap()["paneId"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(pane(&a.1), pane(&b.1));
    assert_eq!(windows(&env), before + 1);
    let (_, known) = http(&sock, "GET", "/v1/starts/one", "").await;
    assert_eq!(
        serde_json::from_str::<Value>(&known).unwrap()["state"],
        "sent"
    );

    // Known to the next daemon too, which answers with the session as it is now
    env.stop_daemon();
    let sock = env.start_daemon();
    let now = session_with_id(&sock, &pane(&a.1)).await;
    let (status, again) = http(&sock, "POST", "/v1/sessions/new", &start("one")).await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(
        serde_json::from_str::<Value>(&again).unwrap()["id"],
        now["id"]
    );
    assert_eq!(windows(&env), before + 1);

    let (status, _) = http(&sock, "POST", "/v1/sessions/new", &start("two")).await;
    assert_eq!((status, windows(&env)), (200, before + 2));
    let (status, body) = http(&sock, "POST", "/v1/sessions/new", &start("a b")).await;
    assert_eq!(status, 400);
    assert!(body.contains("invalid_operation"), "{body}");
    assert_eq!(windows(&env), before + 2);
}
