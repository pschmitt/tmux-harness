//! The permission-mode switch, the dialog rules and the hook canary against
//! an isolated tmux server and stub agents: the daemon runs as a real
//! process, pointed at the server through `$TMUX`. The user's own tmux
//! server is never involved.
//!
//! The stubs are shell scripts named `claude` (the shell keeps the script's
//! name as its process name, so detection finds them). One draws Claude's
//! status line and cycles it on Shift-Tab, counting the presses in a file;
//! it also plays a busy turn (the spinner) and the folder-trust prompt. The
//! other keeps a transcript the way Claude does and never calls a hook.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const SESSION_ID: &str = "0b6d4a52-1111-4222-8333-444455556666";

/// `claude STATE [busy|trust]`: a TUI that cycles its status line on
/// Shift-Tab (ESC [ Z), logging one line per press to `STATE.presses`.
const CYCLE_STUB: &str = r##"#!/bin/sh
# Asked for its models, not shown in a pane: a real one ends with its input too
case " $* " in *" --print "*) exit 0 ;; esac
state=$1
kind=$2
log=$state.presses
: > "$log"
i=0
rule='────────────────────────────────'
draw() {
  printf '\033[2J\033[H'
  case "$kind" in
    trust)
      printf 'Accessing workspace:\n/tmp/probe\n\nQuick safety check: Is this a project you created or one you trust?\n\n'
      if [ "$i" = 0 ]; then
        printf '❯ No, exit\n  Yes, I trust this folder\n'
      else
        printf '  No, exit\n❯ Yes, I trust this folder\n'
      fi
      printf '\nEnter to confirm · Esc to cancel\n'
      ;;
    *)
      printf '⏺ Done.\n\n'
      [ "$kind" = busy ] && printf '✶ Forging… (10s · esc to interrupt)\n'
      printf '%s\n❯ \n%s\n' "$rule" "$rule"
      case $i in
        0) printf '  ? for shortcuts\n' ;;
        1) printf '  ⏵⏵ accept edits on (shift+tab to cycle)\n' ;;
        *) printf '  ⏸ plan mode on (shift+tab to cycle)\n' ;;
      esac
      ;;
  esac
}
key() { dd bs=1 count=1 2>/dev/null | od -An -c | tr -d ' \n'; }
stty -icanon -icrnl -echo min 1 time 0
draw
while :; do
  k=$(key)
  [ "$k" = 033 ] && k="$k$(key)$(key)"
  case "$kind:$k" in
    "trust:033[B") i=1; draw ;;
    "trust:033[A") i=0; draw ;;
    'trust:\r') echo "answered $i" >> "$state.answers"; kind=done; i=0; draw ;;
    *:033\[Z) echo x >> "$log"; i=$(( (i + 1) % 3 )); draw ;;
  esac
done
"##;

/// A Claude that keeps its session file and transcript and never calls a hook.
const TRANSCRIPT_STUB: &str = r##"#!/bin/sh
id=@ID@
c=@D@/.claude
mkdir -p $c/sessions $c/projects/p
printf '{"sessionId":"%s"}' "$id" > $c/sessions/$$.json
f=$c/projects/p/$id.jsonl
printf '%s\n' '{"type":"assistant","message":{"role":"assistant","model":"claude-test-1","content":[{"type":"text","text":"hi"}]}}' > $f
sleep 600
"##;

struct Env {
    dir: PathBuf,
    tmux_socket: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new(stub: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "thm-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let script = stub
            .replace("@D@", &dir.display().to_string())
            .replace("@ID@", SESSION_ID);
        let agent = dir.join("bin/claude");
        std::fs::write(&agent, script).unwrap();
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

    /// A window running `command`; its pane id.
    fn window(&self, command: &str) -> String {
        self.tmux_ok(&[
            "new-window",
            "-d",
            "-t",
            "main",
            "-P",
            "-F",
            "#{pane_id}",
            command,
        ])
    }

    fn start_daemon(&mut self) -> PathBuf {
        let sock = self.dir.join("harness.sock");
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

    fn presses(&self, name: &str) -> usize {
        std::fs::read_to_string(self.dir.join(format!("{name}.presses")))
            .map(|s| s.lines().count())
            .unwrap_or(0)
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

async fn post(sock: &Path, path: &str, body: Value) -> (u16, Value) {
    let (status, body) = http(sock, "POST", path, &body.to_string()).await;
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

async fn session_of(sock: &Path, pane: &str) -> Option<Value> {
    let (_, body) = http(sock, "GET", "/v1/sessions", "").await;
    serde_json::from_str::<Value>(&body).unwrap()["sessions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["paneId"] == pane)
        .cloned()
}

/// Polls until `want` holds for the pane's session; the session then.
async fn wait_session(
    sock: &Path,
    pane: &str,
    what: &str,
    timeout: Duration,
    want: impl Fn(&Value) -> bool,
) -> Value {
    let end = Instant::now() + timeout;
    loop {
        if let Some(s) = session_of(sock, pane).await
            && want(&s)
        {
            return s;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_mode_switch_reads_the_marker_after_every_press() {
    let mut env = Env::new(CYCLE_STUB);
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "sleep 600",
    ]);
    let d = env.dir.display();
    let cycle = env.window(&format!("claude {d}/cycle"));
    let busy = env.window(&format!("claude {d}/busy busy"));
    let trust = env.window(&format!("claude {d}/trust trust"));
    let sock = env.start_daemon();
    let t = Duration::from_secs(15);

    // The mode is in the session; before any evidence the hooks are unknown
    let s = wait_session(&sock, &cycle, "the default mode", t, |s| {
        s["permissionMode"] == "default"
    })
    .await;
    assert_eq!(s["hooks"], "unknown");
    let id = s["id"].as_str().unwrap().to_string();
    let url = format!("/v1/sessions/{id}/mode");

    // Two presses: default, accept edits, plan
    let (status, body) = post(&sock, &url, json!({"mode": "plan"})).await;
    assert_eq!((status, &body["mode"]), (200, &json!("plan")), "{body}");
    assert_eq!(env.presses("cycle"), 2);
    let s = session_of(&sock, &cycle).await.unwrap();
    assert_eq!(s["permissionMode"], "plan");

    // Already there: no key at all
    let (status, body) = post(&sock, &url, json!({"mode": "plan"})).await;
    assert_eq!((status, &body["mode"]), (200, &json!("plan")));
    assert_eq!(env.presses("cycle"), 2);

    // One press back to the default
    let (status, body) = post(&sock, &url, json!({"mode": "default"})).await;
    assert_eq!((status, &body["mode"]), (200, &json!("default")), "{body}");
    assert_eq!(env.presses("cycle"), 3);

    // Bypass is not in this stub's cycle: it stops when the start comes
    // round again, three presses, and says where it stands
    let (status, body) = post(&sock, &url, json!({"mode": "bypassPermissions"})).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["mode"], "default");
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("not in this session"),
        "{body}"
    );
    assert_eq!(env.presses("cycle"), 6);

    // Not a mode we switch to; not a session
    let (status, _) = post(&sock, &url, json!({"mode": "dontAsk"})).await;
    assert_eq!(status, 400);
    let (status, _) = post(
        &sock,
        "/v1/sessions/claude:nope/mode",
        json!({"mode": "plan"}),
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(env.presses("cycle"), 6);

    // A turn in progress: refused, and no key goes in
    let s = wait_session(&sock, &busy, "the busy session", t, |s| {
        s["permissionMode"] == "default"
    })
    .await;
    let busy_url = format!("/v1/sessions/{}/mode", s["id"].as_str().unwrap());
    let (status, body) = post(&sock, &busy_url, json!({"mode": "plan"})).await;
    assert_eq!(status, 409, "{body}");
    assert!(
        body["error"].as_str().unwrap().contains("working"),
        "{body}"
    );
    assert_eq!(env.presses("busy"), 0);

    // The folder-trust prompt is a dialog: refused, and answered by moving
    // the cursor (the options carry no digits)
    let s = wait_session(&sock, &trust, "the trust dialog", t, |s| {
        s["dialog"]["kind"] == "trust-folder"
    })
    .await;
    assert_eq!(s["state"], "waiting");
    assert_eq!(s["dialog"]["numbered"], false);
    assert_eq!(s["dialog"]["options"].as_array().unwrap().len(), 2);
    assert_eq!(s["dialog"]["options"][0]["selected"], true);
    let id = s["id"].as_str().unwrap();
    let (status, body) = post(
        &sock,
        &format!("/v1/sessions/{id}/mode"),
        json!({"mode": "plan"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert!(body["error"].as_str().unwrap().contains("dialog"), "{body}");
    assert_eq!(env.presses("trust"), 0);

    let (status, _) = post(
        &sock,
        &format!("/v1/sessions/{id}/respond"),
        json!({"action": "option:2"}),
    )
    .await;
    assert_eq!(status, 204);
    let answers = env.dir.join("trust.answers");
    wait_until("the trust answer", Duration::from_secs(10), || {
        std::fs::read_to_string(&answers).is_ok_and(|a| a.trim() == "answered 1")
    });
}

fn append(path: &Path, line: &Value) {
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    writeln!(f, "{line}").unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_never_calls_a_hook_is_found_out() {
    let mut env = Env::new(TRANSCRIPT_STUB);
    env.tmux_ok(&[
        "-f",
        "/dev/null",
        "new-session",
        "-d",
        "-s",
        "main",
        "sleep 600",
    ]);
    let pane = env.window("claude");
    // What an earlier daemon wrote about this agent: recovered
    env.tmux_ok(&["set-option", "-p", "-t", &pane, "@harness_state", "idle"]);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .to_string();
    env.tmux_ok(&["set-option", "-p", "-t", &pane, "@harness_since", &now]);
    // And what it wrote about one that ran in the pane before: not this one's
    let reused = env.window("claude");
    env.tmux_ok(&["set-option", "-p", "-t", &reused, "@harness_state", "error"]);
    env.tmux_ok(&["set-option", "-p", "-t", &reused, "@harness_since", "1"]);
    let sock = env.start_daemon();
    let id = format!("claude:{SESSION_ID}");

    let s = wait_session(
        &sock,
        &pane,
        "the session id",
        Duration::from_secs(15),
        |s| s["id"] == id.as_str() && s["hooks"] == "unknown",
    )
    .await;
    assert_eq!(s["state"], "idle", "the state is recovered");
    let old = wait_session(
        &sock,
        &reused,
        "the reused pane",
        Duration::from_secs(15),
        |_| true,
    )
    .await;
    assert_ne!(old["state"], "error", "the state of another process");
    assert_eq!(s["hooks"], "unknown");
    // Let the registry look at the transcript once
    tokio::time::sleep(Duration::from_millis(2600)).await;

    // The user prompts; the agent works: the transcript grows, no hook comes
    let transcript = env
        .dir
        .join(format!(".claude/projects/p/{SESSION_ID}.jsonl"));
    append(
        &transcript,
        &json!({"type": "user", "message": {"role": "user", "content": "fix the bug"}}),
    );
    let end = Instant::now() + Duration::from_secs(30);
    let mut missing = None;
    while Instant::now() < end {
        append(
            &transcript,
            &json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "working"}]}}),
        );
        let s = session_of(&sock, &pane).await.unwrap();
        if s["hooks"] == "missing" {
            missing = Some(s);
            break;
        }
        assert_ne!(s["hooks"], "active");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let missing = missing.expect("hooks never reported missing");
    // The stale `idle` is not trusted any more: the growing transcript says
    // working, and the pane option no longer says idle
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        append(
            &transcript,
            &json!({"type": "assistant", "message": {"role": "assistant", "content": [{"type": "text", "text": "still"}]}}),
        );
        let s = session_of(&sock, &pane).await.unwrap();
        if s["state"] == "working" {
            break;
        }
        assert!(
            Instant::now() < end,
            "state stayed {}: {missing}",
            s["state"]
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(
        env.tmux_ok(&["show-options", "-pqv", "-t", &pane, "@harness_state"]),
        ""
    );

    // A subagent's hook is no evidence; the session's own is
    let (status, _) = post(
        &sock,
        "/v1/hook",
        json!({"pane_id": pane, "event": {
            "hook_event_name": "PreToolUse", "session_id": SESSION_ID, "agent_id": "a1"}}),
    )
    .await;
    assert_eq!(status, 204);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(session_of(&sock, &pane).await.unwrap()["hooks"], "missing");
    let (status, _) = post(
        &sock,
        "/v1/hook",
        json!({"pane_id": pane, "event": {
            "hook_event_name": "UserPromptSubmit", "session_id": SESSION_ID, "prompt": "next"}}),
    )
    .await;
    assert_eq!(status, 204);
    let s = wait_session(&sock, &pane, "active hooks", Duration::from_secs(10), |s| {
        s["hooks"] == "active" && s["prompt"] == "next"
    })
    .await;
    assert_eq!(s["state"], "working");
    assert_eq!(s["prompt"], "next");
}
