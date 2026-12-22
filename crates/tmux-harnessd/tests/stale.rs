//! What the daemon does while tmux does not answer: a stub in its `PATH`
//! passes commands on to an isolated tmux server, or fails them.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Env {
    dir: PathBuf,
    tmux: PathBuf,
    daemon: Option<Child>,
}

impl Env {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ths-{}", std::process::id()));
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
        std::fs::write(dir.join("bin/claude"), "#!/bin/sh\nsleep 600\n").unwrap();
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
            .output()
            .unwrap()
            .status
            .success()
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
            .env("XDG_CACHE_HOME", self.dir.join("cache"))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        self.daemon = Some(daemon);
    }

    /// Status and JSON body (null when it is none).
    fn get(&self, path: &str) -> Option<(u16, Value)> {
        let mut stream = UnixStream::connect(self.dir.join("harness.sock")).ok()?;
        write!(stream, "GET {path} HTTP/1.0\r\n\r\n").ok()?;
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
