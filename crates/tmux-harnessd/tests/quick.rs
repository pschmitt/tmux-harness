//! Quick chats against an isolated tmux server and a stub Claude: the daemon
//! runs as a real process, pointed at the server through `$TMUX`. The user's
//! own tmux server is never involved.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PATIENCE: Duration = Duration::from_secs(60);

struct Env {
    dir: tempfile::TempDir,
    daemon: Option<Child>,
}

impl Env {
    /// `config` is the daemon's; the tmux server gets a session `main`.
    fn new(config: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for sub in ["bin", "config/tmux-harness"] {
            std::fs::create_dir_all(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("config/tmux-harness/config.toml"), config).unwrap();
        // It asks for its folder first, like the real one, then records its
        // conversation and what it was given
        let stub = r#"#!/bin/sh
# The daemon also asks it for its models
[ -t 0 ] || exit 0
[ "$1" = --resume ] && id=$2 || id=0b6d4a52-1111-4222-8333-$(printf %012d $$)
c=@D@/.claude
if [ "$1" = -- ]; then
  printf '\n Trust this folder?\n\n %s\n\n ❯ 1. Yes, I trust this folder\n   2. No, exit\n\n enter to confirm · esc to cancel\n' "$PWD"
  # One key answers, without Enter
  stty -icanon -echo; dd bs=1 count=1 2> /dev/null > /dev/null; stty sane
  clear
fi
mkdir -p $c/sessions $c/projects/p
printf '{"sessionId":"%s"}' "$id" > $c/sessions/$$.json
f=$c/projects/p/$id.jsonl
[ -s $f ] || printf '{"type":"user","cwd":"%s","sessionId":"%s","message":{"role":"user","content":"A question"}}\n%s\n' "$PWD" "$id" '{"type":"assistant","message":{"role":"assistant","model":"claude-test-1","stop_reason":"end_turn","content":[{"type":"text","text":"hi"}]}}' > $f
printf '%s|' "$PWD" "$@" >> @D@/args.log
printf '\n' >> @D@/args.log
sleep 600
"#;
        let path = d.join("bin/claude");
        std::fs::write(&path, stub.replace("@D@", &d.display().to_string())).unwrap();
        Command::new("chmod").arg("+x").arg(&path).status().unwrap();
        let mut env = Self { dir, daemon: None };
        env.tmux(&[
            "-f",
            "/dev/null",
            "new-session",
            "-d",
            "-s",
            "main",
            "sleep 600",
        ]);
        env.start();
        env
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join(path)
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap_or_default();
        command
            .env_remove("TMUX")
            .env("PATH", format!("{}:{path}", self.at("bin").display()))
            .env("SHELL", "/bin/sh")
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.at("config"))
            .env("XDG_STATE_HOME", self.at("state"))
            .env("XDG_DATA_HOME", self.at("data"))
            .env("XDG_CACHE_HOME", self.at("cache"));
        command
    }

    fn tmux(&self, args: &[&str]) -> String {
        let mut command = self.command("tmux");
        let out = command
            .arg("-S")
            .arg(self.at("tmux.sock"))
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn start(&mut self) {
        let sock = self.at("d.sock");
        let _ = std::fs::remove_file(&sock);
        let log = std::fs::File::create(self.at("daemon.log")).unwrap();
        self.daemon = Some(
            self.command(env!("CARGO_BIN_EXE_tmux-harnessd"))
                .arg("--socket")
                .arg(&sock)
                .env("TMUX", format!("{},0,0", self.at("tmux.sock").display()))
                .stdout(Stdio::null())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        wait("the daemon", || sock.exists().then_some(()));
    }

    fn http(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let mut stream = UnixStream::connect(self.at("d.sock")).unwrap();
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let head = "Content-Type: application/json\r\nContent-Length:";
        // In one piece: the daemon may answer before it has all of it
        let request = format!(
            "{method} {path} HTTP/1.0\r\n{head} {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        let body = serde_json::from_str(body).unwrap_or_else(|_| Value::String(body.into()));
        (status, body)
    }

    fn sessions(&self) -> Vec<Value> {
        let (_, answer) = self.http("GET", "/v1/sessions", &Value::Null);
        answer["sessions"].as_array().unwrap().clone()
    }

    fn ask(&self, prompt: &str) -> Value {
        let body = json!({ "agent": "claude", "agentId": "claude", "quick": true, "prompt": prompt, "cwd": "/" });
        let (status, session) = self.http("POST", "/v1/sessions/new", &body);
        assert_eq!(status, 200, "{session}");
        session
    }

    /// The session of the pane once the agent has said which conversation it is.
    fn named(&self, pane: &Value) -> Value {
        wait("the conversation's id", || {
            let own = |s: &Value| !s["id"].as_str().unwrap().contains(":pane-");
            (self.sessions().into_iter()).find(|s| s["paneId"] == *pane && own(s))
        })
    }

    fn tmux_sessions(&self) -> String {
        self.tmux(&["list-windows", "-a", "-F", "#{session_name} #{window_name}"])
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let log = std::fs::read_to_string(self.at("daemon.log")).unwrap_or_default();
            eprintln!("{}\n{}", self.tmux_sessions(), log);
        }
        if let Some(mut daemon) = self.daemon.take() {
            let _ = daemon.kill();
            let _ = daemon.wait();
        }
        let sock = self.at("tmux.sock");
        let _ = self
            .command("tmux")
            .arg("-S")
            .arg(sock)
            .arg("kill-server")
            .output();
    }
}

fn wait<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = f() {
            return found;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn it_runs_aside_until_it_is_kept() {
    let env = Env::new("");
    let (_, agents) = env.http("GET", "/v1/agents", &Value::Null);
    assert_eq!(agents["quick"], true);

    let prompt = "-Why is the \"sky\" blue?\n$HOME `id`";
    let first = env.ask(prompt);
    assert_eq!(first["quick"], true, "{first}");
    assert_eq!(first["tmuxSessionName"], "adhoc");
    assert_eq!(first["windowName"], "-Why is the \"sky\" blue?");
    let folder = PathBuf::from(first["cwd"].as_str().unwrap());
    assert!(folder.starts_with(env.at("data/tmux-harness/quick")));

    // The daemon trusts the folder it has made, and the agent gets the prompt as it was
    let chat = env.named(&first["paneId"]);
    assert_eq!(chat["quick"], true);
    let log = std::fs::read_to_string(env.at("args.log")).unwrap();
    assert_eq!(log, format!("{}|--|{prompt}|\n", folder.display()));
    // Nothing is left of the file it came in
    assert_eq!(
        std::fs::read_dir(env.at("state/tmux-harness/first"))
            .unwrap()
            .count(),
        0
    );

    // tmux used the quick chats' session last; other windows go to the user's all the same
    let (_, normal) = env.http("POST", "/v1/sessions/new", &json!({ "agent": "claude" }));
    assert_eq!(
        (&normal["tmuxSessionName"], &normal["quick"]),
        (&json!("main"), &Value::Null)
    );
    let (_, shell) = env.http("POST", "/v1/windows/new", &json!({}));
    assert_eq!(shell["tmuxSession"], normal["tmuxSession"]);

    // Kept: the same pane, among the others. The tmux session goes with its last window
    let path = format!("/v1/sessions/{}/keep", chat["id"].as_str().unwrap());
    let (status, kept) = env.http("POST", &path, &json!({}));
    assert_eq!(status, 200, "{kept}");
    assert_eq!(
        (&kept["paneId"], &kept["quick"]),
        (&chat["paneId"], &Value::Null)
    );
    assert_eq!(kept["tmuxSessionName"], "main");
    assert_eq!(kept["cwd"], chat["cwd"]);
    assert!(
        !env.tmux_sessions().contains("adhoc "),
        "{}",
        env.tmux_sessions()
    );
    // Once more changes nothing
    assert_eq!(env.http("POST", &path, &json!({})).0, 200);
}

#[test]
fn a_finished_one_closes_by_itself_and_can_be_gone_on_with() {
    let env = Env::new("[quick]\ntmux-session = \"aside\"\nclose-after = 3\n");
    let (empty, used) = (env.ask("One"), env.ask("Two"));
    let (empty, used) = (env.named(&empty["paneId"]), env.named(&used["paneId"]));
    let folder = |s: &Value| PathBuf::from(s["cwd"].as_str().unwrap());
    std::fs::write(folder(&used).join("notes.md"), "x").unwrap();
    wait("both to close", || env.sessions().is_empty().then_some(()));
    // Only a folder with something in it is worth keeping
    assert!(folder(&used).join("notes.md").exists());
    wait("the empty folder to go", || {
        (!folder(&empty).exists()).then_some(())
    });
    assert_eq!(env.tmux_sessions().lines().count(), 1);

    // It is recorded like any other, and its folder is made again
    let id = empty["id"].as_str().unwrap().split_once(':').unwrap().1;
    let body = json!({ "agent": "claude", "id": id });
    let (status, back) = env.http("POST", "/v1/history/resume", &body);
    assert_eq!(status, 200, "{back}");
    assert!(folder(&empty).is_dir());
}

#[test]
fn switched_off_there_are_none() {
    let env = Env::new("[quick]\nenable = false\n");
    assert_eq!(
        env.http("GET", "/v1/agents", &Value::Null).1["quick"],
        false
    );
    let body = json!({ "agent": "claude", "quick": true, "prompt": "x" });
    let (status, why) = env.http("POST", "/v1/sessions/new", &body);
    assert_eq!(status, 400, "{why}");
    assert!(!Path::new(&env.at("data/tmux-harness/quick")).exists());
}
