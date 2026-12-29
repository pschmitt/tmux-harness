//! What the daemon does while tmux does not answer: a stub in its `PATH`
//! passes commands on to an isolated tmux server, or fails them.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;

/// Records its conversation as Claude does, so that it can be resumed.
const CLAUDE: &str = r#"#!/bin/sh
id="${CONVERSATION:-0b6d4a52-1111-4222-8333-444455556666}"
mkdir -p "$HOME/.claude/sessions" "$HOME/.claude/projects/p"
printf '{"type":"user","message":{"role":"user","content":"hi"}}\n' > "$HOME/.claude/projects/p/$id.jsonl"
printf '{"sessionId":"%s"}' "$id" > "$HOME/.claude/sessions/$$.json"
cat
"#;

struct Env {
    dir: PathBuf,
    tmux: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new() -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "ths-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let tmux = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join("tmux"))
            .find(|p| p.is_file())
            .expect("tmux in PATH");
        let stub = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tmux-harness-core/tests/fixtures/stubs/fake_tmux.sh"
        );
        std::os::unix::fs::symlink(stub, dir.join("bin/tmux")).unwrap();
        // The shell keeps the script's name, so discovery finds a "claude"
        std::fs::write(dir.join("bin/claude"), CLAUDE).unwrap();
        let chmod = Command::new("chmod")
            .arg("+x")
            .arg(dir.join("bin/claude"))
            .status();
        assert!(chmod.unwrap().success());
        let env = Self {
            dir,
            tmux,
            daemon: None,
        };
        env.mode("real");
        env
    }

    /// Replaced in one step: the stub must never read half a word.
    fn mode(&self, mode: &str) {
        std::fs::write(self.dir.join("mode.new"), mode).unwrap();
        std::fs::rename(self.dir.join("mode.new"), self.dir.join("mode")).unwrap();
    }

    fn tmux(&self, args: &[&str]) -> bool {
        Command::new(&self.tmux)
            .arg("-S")
            .arg(self.dir.join("tmux.sock"))
            .args(args)
            .env_remove("TMUX")
            .env("HOME", &self.dir)
            .output()
            .unwrap()
            .status
            .success()
    }

    /// Ends the server and waits until it is gone: a client that comes while it
    /// still shuts down would reach it, and not start a new one.
    fn end_server(&self) {
        let shown = Command::new(&self.tmux)
            .arg("-S")
            .arg(self.dir.join("tmux.sock"))
            .args(["display-message", "-p", "#{pid}"])
            .output()
            .unwrap();
        let pid = String::from_utf8(shown.stdout).unwrap();
        let pid: u32 = pid.trim().parse().unwrap();
        assert!(self.tmux(&["kill-server"]));
        // Also unreadable for one that ended and was not waited for
        let program = format!("/proc/{pid}/exe");
        wait_until("the tmux server to end", || {
            std::fs::read_link(&program).is_err()
        });
    }

    fn screen(&self) -> String {
        let shown = Command::new(&self.tmux)
            .arg("-S")
            .arg(self.dir.join("tmux.sock"))
            .args(["capture-pane", "-p", "-t", "%0"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&shown.stdout).into_owned()
    }

    fn start_daemon(&mut self) {
        let path = std::env::var("PATH").unwrap();
        let daemon = Command::new(env!("CARGO_BIN_EXE_tmux-harnessd"))
            .arg("--socket")
            .arg(self.dir.join("harness.sock"))
            .env("PATH", format!("{}:{path}", self.dir.join("bin").display()))
            .env("TMUX_STUB_MODE_FILE", self.dir.join("mode"))
            .env("TMUX_STUB_REAL", &self.tmux)
            .env("TMUX_STUB_SOCKET", self.dir.join("tmux.sock"))
            .env("HOME", &self.dir)
            .env_remove("CLAUDE_CONFIG_DIR")
            .env("TMUX_HARNESS_STATE_DIR", self.dir.join("state"))
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .env("TMUX_HARNESS_CONFIRM_TIMEOUT_MS", "300")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(daemon);
    }

    /// Status and JSON body (null when it is none).
    fn get(&self, path: &str) -> Option<(u16, Value)> {
        self.ask("GET", path)
    }

    fn ask(&self, method: &str, path: &str) -> Option<(u16, Value)> {
        self.ask_with(method, path, "")
    }

    fn ask_with(&self, method: &str, path: &str, body: &str) -> Option<(u16, Value)> {
        let mut stream = UnixStream::connect(self.dir.join("harness.sock")).ok()?;
        write!(
            stream,
            "{method} {path} HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .ok()?;
        let mut raw = String::new();
        stream.read_to_string(&mut raw).ok()?;
        let (head, body) = raw.split_once("\r\n\r\n")?;
        let status = head.split(' ').nth(1)?.parse().ok()?;
        Some((status, serde_json::from_str(body).unwrap_or(Value::Null)))
    }

    fn tmux_state(&self) -> Value {
        self.get("/v1/health")
            .map_or(Value::Null, |(_, health)| health["tmux"].clone())
    }

    fn sessions(&self) -> usize {
        self.get("/v1/sessions")
            .and_then(|(_, body)| Some(body["sessions"].as_array()?.len()))
            .unwrap_or(0)
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if let Some(daemon) = &mut self.daemon {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        self.tmux(&["kill-server"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn sessions_survive_a_tmux_that_does_not_answer() {
    let mut env = Env::new();
    let agent = env.dir.join("bin/claude");
    let new = ["-f", "/dev/null", "new-session", "-d", "-s", "main"];
    assert!(env.tmux(&[&new[..], &[agent.to_str().unwrap()]].concat()));
    env.start_daemon();
    wait_until("the session", || env.sessions() == 1);
    assert_eq!(env.tmux_state(), "ok");
    let missing = "/v1/sessions/%2599/messages";
    assert_eq!(env.get(missing).unwrap().0, 404);

    env.mode("fail");
    wait_until("stale", || env.tmux_state() == "stale");
    assert_eq!(env.sessions(), 1, "the last known session stays");
    // An explicit rescan cannot tell either
    assert_eq!(env.get(missing).unwrap().0, 503);
    assert_eq!(env.sessions(), 1);

    env.mode("real");
    wait_until("an answer", || env.tmux_state() == "ok");
    assert_eq!(env.sessions(), 1);

    // A client process which never answers must be killed at the deadline,
    // and the daemon must keep serving the last known registry meanwhile.
    env.mode("hang");
    wait_until("stale after a hung tmux command", || {
        env.tmux_state() == "stale"
    });
    assert_eq!(env.sessions(), 1);
    let started = Instant::now();
    assert_eq!(env.get(missing).unwrap().0, 503);
    assert!(started.elapsed() < Duration::from_secs(12));
    assert_eq!(env.sessions(), 1);
    env.mode("real");
    wait_until("recovery from hung tmux", || env.tmux_state() == "ok");
    assert_eq!(env.sessions(), 1);

    // No server is an answer: there are no sessions
    env.mode("no-server");
    wait_until("no server", || env.tmux_state() == "none");
    wait_until("no sessions", || env.sessions() == 0);
    assert_eq!(env.get(missing).unwrap().0, 404);
}

#[test]
fn a_shutdown_lets_a_close_finish_and_its_record_stays_when_the_outcome_is_unknown() {
    let mut env = Env::new();
    let agent = env.dir.join("bin/claude");
    let new = ["-f", "/dev/null", "new-session", "-d", "-s", "main"];
    assert!(env.tmux(&[&new[..], &[agent.to_str().unwrap()]].concat()));
    let conversations = env.dir.join(".claude/sessions");
    wait_until("the agent to name its conversation", || {
        let mut files = std::fs::read_dir(&conversations).into_iter().flatten();
        files.any(|f| f.unwrap().metadata().unwrap().len() > 0)
    });
    env.start_daemon();
    wait_until("the session", || env.sessions() == 1);
    let (_, sessions) = env.get("/v1/sessions").unwrap();
    let id = sessions["sessions"][0]["id"].as_str().unwrap().to_string();

    // The kill hangs, and meanwhile the daemon is told to end
    env.mode("hang-kill");
    let records = env.dir.join("state/closed.json");
    let started = Instant::now();
    let path = format!("/v1/sessions/{id}/close");
    let answer = std::thread::scope(|s| {
        let closing = s.spawn(|| env.ask("POST", &path));
        wait_until("the record", || records.exists());
        let pid = env.daemon.as_ref().unwrap().id().to_string();
        let kill = Command::new("kill").args(["-TERM", &pid]).status();
        assert!(kill.unwrap().success());
        closing.join().unwrap()
    });
    assert_eq!(answer.expect("an answer in spite of the shutdown").0, 502);
    let status = env.daemon.take().unwrap().wait().unwrap();
    assert!(status.success(), "{status}");
    assert!(started.elapsed() < Duration::from_secs(12));
    let records = std::fs::read_to_string(records).unwrap();
    assert!(
        records.contains("0b6d4a52-1111-4222-8333-444455556666"),
        "the pane may still go: {records}"
    );
}

#[test]
fn an_action_does_not_reach_another_agent_with_the_same_pane_id() {
    let first = "0b6d4a52-1111-4222-8333-444455556666";
    let mut env = Env::new();
    let agent = env.dir.join("bin/claude");
    let agent = agent.to_str().unwrap();
    let start = |env: &Env, args: &[&str], conversation: &str| {
        let variable = format!("CONVERSATION={conversation}");
        assert!(env.tmux(&[args, &["-e", &variable, agent]].concat()));
        let transcript = format!(".claude/projects/p/{conversation}.jsonl");
        let transcript = env.dir.join(transcript);
        wait_until("the agent", || transcript.exists());
    };
    let new = ["-f", "/dev/null", "new-session", "-d", "-s", "main"];
    start(&env, &new, first);
    env.start_daemon();
    let shows = |env: &Env, conversation: &str| {
        env.get("/v1/sessions").is_some_and(|(_, body)| {
            body["sessions"][0]["id"] == format!("claude:{conversation}").as_str()
        })
    };
    let refused = |env: &Env, conversation: &str| {
        for (action, body) in [
            ("send", r#"{"text":"not for you","submit":true}"#),
            ("respond", r#"{"action":"interrupt"}"#),
            ("close", ""),
        ] {
            let path = format!("/v1/sessions/claude:{conversation}/{action}");
            let (status, answer) = env.ask_with("POST", &path, body).unwrap();
            // 404 when the registry has seen the new agent before
            assert!(matches!(status, 404 | 409), "{action}: {status} {answer}");
        }
        assert_eq!(env.sessions(), 1, "the other agent still runs");
        let shown = env.screen();
        assert!(!shown.contains("not for you"), "{shown}");
    };
    wait_until("the first agent", || shows(&env, first));

    let second = "0b6d4a52-2222-4222-8333-444455556666";
    start(&env, &["respawn-pane", "-k", "-t", "%0"], second);
    refused(&env, first);

    // A new tmux server starts again at %0
    wait_until("the second agent", || shows(&env, second));
    env.end_server();
    let third = "0b6d4a52-3333-4222-8333-444455556666";
    start(&env, &new, third);
    refused(&env, second);
    wait_until("the third agent", || shows(&env, third));
}

#[test]
fn a_prompt_with_an_id_is_typed_once_also_across_a_crash() {
    let mut env = Env::new();
    let agent = env.dir.join("bin/claude");
    let new = ["-f", "/dev/null", "new-session", "-d", "-s", "main"];
    assert!(env.tmux(&[&new[..], &[agent.to_str().unwrap()]].concat()));
    env.start_daemon();
    wait_until("the session", || env.sessions() == 1);
    let unknown = env.get("/v1/operations/one").unwrap();
    assert_eq!(
        (unknown.0, &unknown.1["code"]),
        (404, &"operation_unknown".into())
    );

    let send = |env: &Env| {
        let body = r#"{"text":"only once please","operationId":"one"}"#;
        env.ask_with("POST", "/v1/sessions/%250/send", body)
            .unwrap()
    };
    let first = send(&env);
    let typed = env.screen().matches("only once please").count();
    assert!(typed > 0, "{first:?}");
    assert_eq!(send(&env), first);

    // Killed, not asked to end
    let mut daemon = env.daemon.take().unwrap();
    daemon.kill().unwrap();
    daemon.wait().unwrap();
    env.start_daemon();
    wait_until("the session again", || env.sessions() == 1);
    assert_eq!(send(&env), first);
    assert_eq!(env.get("/v1/operations/one").unwrap().0, 200);
    let (_, status) = env.get("/v1/status").unwrap();
    assert_eq!(status["agents"]["claude"]["sessions"], 1, "{status}");
    assert!(
        status["memoryBytes"].as_u64().unwrap() > 1 << 20,
        "{status}"
    );
    assert_eq!(env.screen().matches("only once please").count(), typed);
    let stored = std::fs::read_to_string(env.dir.join("state/operations.json")).unwrap();
    assert!(!stored.contains("please"), "{stored}");
}
