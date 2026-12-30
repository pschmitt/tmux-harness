//! Taking a conversation from one daemon to another. Both are real processes
//! with a home and a tmux server of their own and stub agents; the test is the
//! gateway between them. The user's own tmux server is never involved.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

const ID: &str = "0b6d4a52-1111-4222-8333-444455556666";
/// Builders run the tests next to other builds.
const PATIENCE: Duration = Duration::from_secs(60);

fn temp(what: &str) -> PathBuf {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tht-{}-{n}{what}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(dir).unwrap()
}

/// What both hosts have at the same path: the project, and the cache folder.
struct Shared {
    dir: PathBuf,
}

impl Shared {
    fn new() -> Self {
        let dir = temp("s");
        std::fs::create_dir_all(dir.join("work")).unwrap();
        Self { dir }
    }

    fn work(&self) -> PathBuf {
        self.dir.join("work")
    }

    fn cached(&self) -> PathBuf {
        self.dir.join("cache/agents/proj")
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Host {
    dir: PathBuf,
    daemon: Child,
}

impl Host {
    fn new(shared: &Shared) -> Self {
        let dir = temp("h");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        let folder: String = shared
            .work()
            .to_string_lossy()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let stubs = [
            (
                "claude",
                r#"[ -t 0 ] || exit 0
id=@ID@
[ "$1" = --resume ] && id=$2
[ -e $HOME/ends ] && { echo "Error: no such model"; exit 3; }
[ -e $HOME/asks ] && { cat $HOME/asks; read answer; printf %s "$answer" > $HOME/answer; clear; }
c=$HOME/.claude; f=$c/projects/@FOLDER@/$id.jsonl
mkdir -p $c/sessions $c/projects/@FOLDER@/$id/subagents
printf '{"sessionId":"%s"}' "$id" > $c/sessions/$$.json
[ -s $f ] || {
  printf '%s\n' '{"type":"user","cwd":"@WORK@","sessionId":"@ID@","message":{"role":"user","content":"See @CACHED@/run.sh"}}' \
   '{"type":"assistant","message":{"role":"assistant","model":"claude-test-1","content":[{"type":"text","text":"hi"}]}}' > $f
  echo '{}' > $c/projects/@FOLDER@/$id/subagents/agent-1.jsonl
}
"#,
            ),
            (
                "codex",
                r#"[ -t 0 ] || exit 0
id=@ID@
[ "$1" = resume ] && id=$2
d=$HOME/.codex/sessions/2026/01/02; f=$d/rollout-2026-01-02T00-00-00-$id.jsonl
mkdir -p $d
[ -s $f ] || printf '%s\n' '{"type":"turn_context","payload":{"model":"gpt-test"}}' > $f
exec 3>>$f
"#,
            ),
            (
                "agy",
                r#"[ -t 0 ] || exit 0
id=@ID@
[ "$1" = --conversation ] && id=$2
a=$HOME/.gemini/antigravity-cli
mkdir -p $a/conversations $a/brain/$id
[ -s $a/conversations/$id.db ] || { cp $HOME/seed.db $a/conversations/$id.db; echo plan > $a/brain/$id/plan.md; }
exec 3>>$a/conversations/$id.db
"#,
            ),
            (
                "opencode",
                r#"case "$1 $2" in
  "session export") echo '{"info":{"id":"ses_one"}}'; exit ;;
  "session import") echo "import $4 $(cat $5)" >> $HOME/args.log; exit ;;
esac
printf '\033]2;OC | Fix login\007'
"#,
            ),
            (
                "sqlite3",
                r#"case $3 in *session_v2*) printf 'ses_one\t1000\tFix login\n' ;; esac
exit
"#,
            ),
        ];
        for (name, script) in stubs {
            let script = script
                .replace("@ID@", ID)
                .replace("@FOLDER@", &folder)
                .replace("@WORK@", &shared.work().to_string_lossy())
                .replace("@CACHED@", &shared.cached().to_string_lossy());
            let end = format!("echo \"{name} $*\" >> $HOME/args.log\nsleep 600\n");
            let path = dir.join("bin").join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{script}{end}")).unwrap();
            Command::new("chmod").arg("+x").arg(&path).status().unwrap();
        }
        std::fs::create_dir_all(dir.join("data/opencode")).unwrap();
        std::fs::write(dir.join("data/opencode/opencode.db"), "").unwrap();
        let seed = rusqlite::Connection::open(dir.join("seed.db")).unwrap();
        seed.execute_batch("create table steps(t); insert into steps values('one')")
            .unwrap();
        let mut host = Self {
            daemon: Command::new("true").spawn().unwrap(),
            dir,
        };
        host.tmux(&["new-session", "-d", "-s", "main", "-x", "80", "-y", "24"]);
        host.start(shared);
        host
    }

    fn start(&mut self, shared: &Shared) {
        self.daemon = self
            .command(env!("CARGO_BIN_EXE_tmux-harnessd"), &shared.dir)
            .arg("--socket")
            .arg(self.socket())
            .env("TMUX", format!("{},0,0", self.dir.join("tmux").display()))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let end = Instant::now() + PATIENCE;
        while std::os::unix::net::UnixStream::connect(self.socket()).is_err() {
            assert!(Instant::now() < end, "no daemon");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// As a crash does: nothing is put in order first.
    fn restart(&mut self, shared: &Shared) {
        self.daemon.kill().unwrap();
        self.daemon.wait().unwrap();
        self.start(shared);
    }

    async fn moves(&self, pane: &str, phase: Value) {
        let path = format!("/v1/sessions/{}/transfer/state", pane.replace('%', "%25"));
        let body = json!({ "to": "build", "phase": phase });
        let (status, answer) = self.json("POST", &path, body).await;
        assert_eq!(status, 200, "{answer}");
    }

    async fn session(&self, pane: &str) -> Value {
        let (_, all) = self.json("GET", "/v1/sessions", Value::Null).await;
        let all = all["sessions"].as_array().unwrap().iter();
        let mut own = all.filter(|s| s["paneId"] == pane);
        own.next().cloned().unwrap_or_default()
    }

    async fn send(&self, pane: &str) -> (u16, Value) {
        let path = format!("/v1/sessions/{}/send", pane.replace('%', "%25"));
        let body = json!({ "text": "hello" });
        self.json("POST", &path, body).await
    }

    fn shows(&self, pane: &str, format: &str) -> String {
        self.tmux(&["display-message", "-p", "-t", pane, format])
    }

    /// Asks what became of the move `one` until it is something else than this.
    async fn arrival(&self, not: &[&str]) -> Value {
        let end = Instant::now() + PATIENCE;
        loop {
            let one = json!({ "move": "one" });
            let (status, answer) = self.json("POST", "/v1/transfers/arrival", one).await;
            assert_eq!(status, 200, "{answer}");
            if !not.contains(&answer["state"].as_str().unwrap()) {
                return answer;
            }
            assert!(Instant::now() < end, "{answer}");
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn shelf(&self) -> Value {
        let (_, all) = self.json("GET", "/v1/shelf", Value::Null).await;
        all["items"].clone()
    }

    async fn abandon(&self) {
        let one = json!({ "move": "one" });
        let (status, answer) = self.json("POST", "/v1/transfers/abandon", one).await;
        assert_eq!(status, 204, "{answer}");
    }

    fn command(&self, program: &str, shared: &Path) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap_or_default();
        command
            .env_remove("TMUX")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env("PATH", format!("{}:{path}", self.dir.join("bin").display()))
            .env("SHELL", "/bin/sh")
            .env("HOME", &self.dir)
            .env("XDG_STATE_HOME", self.dir.join("state"))
            .env("XDG_DATA_HOME", self.dir.join("data"))
            .env("XDG_CONFIG_HOME", self.dir.join("config"))
            .env("XDG_CACHE_HOME", shared.join("cache"));
        command
    }

    fn socket(&self) -> PathBuf {
        self.dir.join("sock")
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = self
            .command("tmux", &self.dir)
            .arg("-S")
            .arg(self.dir.join("tmux"))
            .args(["-f", "/dev/null"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn run(&self, agent: &str, cwd: &Path) -> String {
        let cwd = cwd.to_string_lossy();
        self.tmux(&[
            "new-window",
            "-dP",
            "-F",
            "#{pane_id}",
            "-n",
            "mine",
            "-c",
            &cwd,
            agent,
        ])
    }

    fn panes(&self) -> String {
        self.tmux(&["list-panes", "-a", "-F", "#{pane_id}"])
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("args.log")).unwrap_or_default()
    }

    async fn ask(&self, method: &str, path: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
        let mut stream = UnixStream::connect(self.socket()).await.unwrap();
        let head = format!(
            "{method} {path} HTTP/1.0\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            body.len()
        );
        // In one piece: a refusal does not wait for the body, and what arrives after it
        // would reset the connection before the answer is read
        let _ = stream.write_all(&[head.as_bytes(), body].concat()).await;
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&raw[..end]).into_owned();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        (status, head, raw[end + 4..].to_vec())
    }

    async fn json(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        // What nobody reads would reset the connection when it closes
        let body = if body.is_null() {
            String::new()
        } else {
            body.to_string()
        };
        let (status, _, answer) = self.ask(method, path, body.as_bytes()).await;
        let plain = || Value::String(String::from_utf8_lossy(&answer).into_owned());
        (
            status,
            serde_json::from_slice(&answer).unwrap_or_else(|_| plain()),
        )
    }

    /// Asks until the daemon knows what the pane shows.
    async fn look(&self, pane: &str) -> Value {
        let path = format!("/v1/sessions/{}/transfer", pane.replace('%', "%25"));
        let end = Instant::now() + PATIENCE;
        loop {
            let (status, answer) = self.json("GET", &path, Value::Null).await;
            if status == 200 && answer["busy"].is_null() {
                return answer;
            }
            assert!(Instant::now() < end, "{status} {answer}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    async fn pack(&self, pane: &str, with: Value) -> (Vec<u8>, u64) {
        let path = format!("/v1/sessions/{}/transfer/archive", pane.replace('%', "%25"));
        let body = json!({ "with": with }).to_string();
        let (status, head, archive) = self.ask("POST", &path, body.as_bytes()).await;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&archive));
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("x-tmux-harness-length: "));
        (archive, length.unwrap().trim().parse().unwrap())
    }

    async fn unpack(&self, archive: &[u8], query: &str) -> (u16, Value) {
        let path = format!("/v1/transfers{query}");
        let (status, _, answer) = self.ask("POST", &path, archive).await;
        let text = String::from_utf8_lossy(&answer).into_owned();
        (
            status,
            serde_json::from_slice(&answer).unwrap_or(Value::String(text)),
        )
    }

    async fn done(&self, pane: &str, length: u64) -> (u16, Value) {
        let path = format!("/v1/sessions/{}/transfer/done", pane.replace('%', "%25"));
        self.json("POST", &path, json!({ "to": "there", "length": length }))
            .await
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
        let _ = Command::new("tmux")
            .arg("-S")
            .arg(self.dir.join("tmux"))
            .arg("kill-server")
            .stderr(Stdio::null())
            .status();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn files(dir: &Path, end: &str) -> Vec<PathBuf> {
    let pattern = format!("{}/**/*{end}", dir.display());
    glob::glob(&pattern).unwrap().flatten().collect()
}

#[tokio::test]
async fn a_claude_conversation_goes_and_comes_back() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let cached = shared.cached();
    std::fs::create_dir_all(&cached).unwrap();
    std::fs::write(cached.join("run.sh"), "echo 1").unwrap();
    std::os::unix::fs::symlink("run.sh", cached.join("link")).unwrap();
    let pane = here.run("claude", &shared.work());
    let look = here.look(&pane).await;
    assert_eq!(look["conversation"], ID, "{look}");
    assert_eq!(look["agent"], "claude");
    assert_eq!(look["cwd"], shared.work().to_str().unwrap());
    assert_eq!(look["repo"], Value::Null);
    assert_eq!(look["folders"][0]["path"], cached.to_str().unwrap());

    let question = json!({"kind": "claude", "agent": "claude", "conversation": ID, "cwd": look["cwd"], "repo": null});
    let (_, answer) = there.json("POST", "/v1/transfers/check", question).await;
    assert_eq!(answer["agent"], true, "{answer}");
    assert_eq!(answer["open"], false);
    assert_eq!(answer["directory"], true);

    let own = format!("/v1/sessions/{}/label", pane.replace('%', "%25"));
    let topic = json!({ "topic": "What it is about" });
    let (status, answer) = here.json("POST", &own, topic).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(here.look(&pane).await["title"], "What it is about");
    let (archive, length) = here.pack(&pane, json!([cached, "/etc"])).await;
    // As if this were another disk; what is newer there is kept
    std::fs::remove_dir_all(&cached).unwrap();
    std::fs::create_dir_all(&cached).unwrap();

    // Cut off: nothing of it is taken
    let (status, answer) = there.unpack(&archive[..archive.len() / 2], "").await;
    assert_eq!(status, 400, "{answer}");
    let (status, answer) = there.unpack(&archive[..archive.len() - 1], "").await;
    assert_eq!(status, 400, "{answer}");
    assert!(files(&there.dir, ".jsonl").is_empty());

    let (status, session) = there.unpack(&archive, "").await;
    assert_eq!(status, 200, "{session}");
    let new = session["paneId"].as_str().unwrap();
    let arrived = there.look(new).await;
    assert_eq!(arrived["conversation"], ID);
    assert_eq!(arrived["title"], "What it is about");
    assert_eq!(
        there.tmux(&[
            "display-message",
            "-p",
            "-t",
            new,
            "#{session_name}:#{window_name}"
        ]),
        "main:mine"
    );
    assert!(
        there
            .log()
            .contains(&format!("claude --resume {ID} --model claude-test-1")),
        "{}",
        there.log()
    );
    assert_eq!(files(&there.dir, "agent-1.jsonl").len(), 1);
    assert_eq!(std::fs::read(cached.join("run.sh")).unwrap(), b"echo 1");
    assert_eq!(
        std::fs::read_link(cached.join("link")).unwrap(),
        Path::new("run.sh")
    );
    // Twice is once too often
    let (status, answer) = there.unpack(&archive, "").await;
    assert_eq!((status, &answer["code"]), (409, &json!("open")));

    // It went on here: then it is not closed
    let transcript = files(&here.dir, &format!("{ID}.jsonl")).remove(0);
    let before = std::fs::read(&transcript).unwrap();
    let mut more = before.clone();
    more.extend(b"{\"type\":\"user\",\"message\":{\"content\":\"wait\"}}\n");
    std::fs::write(&transcript, &more).unwrap();
    let (status, answer) = here.done(&pane, length).await;
    assert_eq!((status, &answer["code"]), (409, &json!("changed")));
    assert!(here.panes().contains(&pane));
    // A note of Claude's own is not the conversation
    let mut more = before.clone();
    more.extend(b"{\"type\":\"last-prompt\"}\n");
    std::fs::write(&transcript, &more).unwrap();
    let (status, answer) = here.done(&pane, length).await;
    assert_eq!(status, 200, "{answer}");
    assert!(!here.panes().contains(&pane));
    let marker = here.dir.join("state/tmux-agents/moved").join(ID);
    assert!(
        std::fs::read_to_string(&marker)
            .unwrap()
            .starts_with("to there at ")
    );
    let (_, shown) = here
        .json("GET", &format!("/v1/history/claude/{ID}"), Value::Null)
        .await;
    assert_eq!(shown["movedTo"], "there", "{shown}");

    // And back: what stayed here is set aside, not lost
    let (archive, length) = there.pack(new, json!([])).await;
    let (status, session) = here.unpack(&archive, "").await;
    assert_eq!(status, 200, "{session}");
    assert!(!marker.exists());
    assert_eq!(std::fs::read(&transcript).unwrap(), before);
    let kept = files(&here.dir.join("state/tmux-harness/replaced"), ".jsonl");
    assert_eq!(std::fs::read(&kept[0]).unwrap(), more);
    assert_eq!(there.done(new, length).await.0, 200);
}

#[tokio::test]
async fn the_other_agents_move_too() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    for (agent, resumed, file) in [
        (
            "codex",
            format!("codex resume {ID}"),
            format!("rollout-2026-01-02T00-00-00-{ID}.jsonl"),
        ),
        (
            "agy",
            format!("agy --conversation {ID}"),
            format!("{ID}.db"),
        ),
        (
            "opencode",
            "opencode --session ses_one".into(),
            String::new(),
        ),
    ] {
        let pane = here.run(agent, &shared.work());
        here.look(&pane).await;
        let (archive, length) = here.pack(&pane, json!([])).await;
        let (status, session) = there.unpack(&archive, "").await;
        assert_eq!(status, 200, "{agent}: {session}");
        there.look(session["paneId"].as_str().unwrap()).await;
        assert!(there.log().contains(&resumed), "{agent}: {}", there.log());
        if !file.is_empty() {
            assert_eq!(files(&there.dir, &file).len(), 1, "{agent}");
        }
        let (status, answer) = here.done(&pane, length).await;
        assert_eq!(status, 200, "{agent}: {answer}");
        assert!(!here.panes().contains(&pane));
    }
    let db = files(&there.dir, &format!("{ID}.db")).remove(0);
    let db = rusqlite::Connection::open(db).unwrap();
    let step: String = db
        .query_row("select t from steps", [], |r| r.get(0))
        .unwrap();
    assert_eq!(step, "one");
    assert_eq!(files(&there.dir, "plan.md").len(), 1);
    let imported = format!(
        "import {} {}",
        shared.work().display(),
        r#"{"info":{"id":"ses_one"}}"#
    );
    assert!(there.log().contains(&imported), "{}", there.log());
}

#[tokio::test]
async fn a_project_that_is_not_there_is_cloned() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let git = |args: &[&str]| {
        let out = here
            .command("git", &shared.dir)
            .current_dir(&shared.dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.org",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let origin = shared.dir.join("origin.git");
    git(&["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(&["init", "-q", "-b", "topic", "work"]);
    git(&["-C", "work", "commit", "-q", "--allow-empty", "-m", "one"]);
    git(&[
        "-C",
        "work",
        "push",
        "-q",
        origin.to_str().unwrap(),
        "topic",
    ]);
    git(&[
        "-C",
        "work",
        "remote",
        "add",
        "origin",
        "https://me:pw@example.invalid/a.git",
    ]);
    let config = format!(
        "[url \"{}\"]\n insteadOf = https://example.invalid/a.git\n",
        origin.display()
    );
    std::fs::write(there.dir.join(".gitconfig"), config).unwrap();
    let head = git(&["-C", "work", "rev-parse", "HEAD"]);
    git(&[
        "-C",
        "work",
        "update-ref",
        "refs/remotes/origin/topic",
        "HEAD",
    ]);
    std::fs::write(shared.work().join("new.txt"), "x").unwrap();

    let pane = here.run("claude", &shared.work());
    let repo = &here.look(&pane).await["repo"];
    assert_eq!(repo["remote"], "https://example.invalid/a.git");
    assert_eq!(repo["dirty"], json!(["new.txt"]));
    assert_eq!(repo["unpushed"], 0);
    assert_eq!(repo["branch"], "topic");
    let (archive, _) = here.pack(&pane, json!([])).await;

    std::fs::rename(shared.work(), shared.dir.join("gone")).unwrap();
    let question = json!({"kind": "claude", "agent": "claude", "conversation": ID, "cwd": shared.work(), "repo": repo});
    let (_, answer) = there.json("POST", "/v1/transfers/check", question).await;
    assert_eq!(answer["directory"], false);
    assert_eq!(answer["vacant"], true);
    let (status, answer) = there.unpack(&archive, "").await;
    assert_eq!((status, &answer["code"]), (409, &json!("directory_gone")));
    let (status, answer) = there.unpack(&archive, "?clone=1").await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(git(&["-C", "work", "rev-parse", "HEAD"]), head);
    assert_eq!(git(&["-C", "work", "branch", "--show-current"]), "topic");
    there.tmux(&["kill-pane", "-t", answer["paneId"].as_str().unwrap()]);
    assert!(!shared.work().join("new.txt").exists());

    // With what was never pushed and never committed
    std::fs::remove_dir_all(shared.work()).unwrap();
    std::fs::rename(shared.dir.join("gone"), shared.work()).unwrap();
    git(&["-C", "work", "commit", "-q", "--allow-empty", "-m", "two"]);
    let head = git(&["-C", "work", "rev-parse", "HEAD"]);
    let path = format!("/v1/sessions/{}/transfer/archive", pane.replace('%', "%25"));
    let body = json!({"with": [], "tree": {"clone": true}}).to_string();
    let (status, _, full) = here.ask("POST", &path, body.as_bytes()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&full));
    std::fs::rename(shared.work(), shared.dir.join("gone")).unwrap();
    let end = Instant::now() + PATIENCE;
    loop {
        let (status, answer) = there.unpack(&full, "?clone=1&move=one").await;
        if status == 200 {
            break;
        }
        assert!(Instant::now() < end, "{answer}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(git(&["-C", "work", "rev-parse", "HEAD"]), head);
    assert_eq!(git(&["-C", "work", "branch", "--show-current"]), "topic");
    assert_eq!(std::fs::read(shared.work().join("new.txt")).unwrap(), b"x");
    there.abandon().await;
    assert!(!shared.work().exists());

    // One that comes to nothing takes its clone along, unless somebody worked in it
    for touched in [false, true] {
        // The first one went by itself
        let _ = std::fs::remove_dir_all(shared.work());
        let end = Instant::now() + PATIENCE;
        while there.unpack(&archive, "?clone=1&move=one").await.0 != 200 {
            assert!(Instant::now() < end, "it stays open");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(shared.work().is_dir());
        if touched {
            std::fs::write(shared.work().join("mine"), "x").unwrap();
        }
        there.abandon().await;
        assert_eq!(shared.work().exists(), touched);
    }
}

/// Two gateways can be asked to move the same conversation.
#[tokio::test]
async fn one_move_at_a_time() {
    let shared = Shared::new();
    let here = Host::new(&shared);
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    let of = format!("/v1/sessions/{}/transfer", pane.replace('%', "%25"));
    let state = async |by: &str, phase: Value| {
        let body = json!({ "to": "build", "phase": phase, "by": by });
        here.json("POST", &format!("{of}/state"), body).await
    };
    let moving = async || here.json("GET", &of, Value::Null).await.1["moving"].clone();
    assert_eq!(moving().await, Value::Null);
    assert_eq!(state("one", json!("waiting")).await.0, 200);
    assert_eq!(moving().await, json!(true));
    let (status, answer) = state("two", json!("copying")).await;
    assert_eq!((status, &answer["code"]), (409, &json!("moving")));
    // Nor does it end the first one
    assert_eq!(state("two", Value::Null).await.0, 200);
    assert_eq!(moving().await, json!(true));
    assert_eq!(state("one", json!("copying")).await.0, 200);
    assert_eq!(state("one", Value::Null).await.0, 200);
    assert_eq!(moving().await, Value::Null);
    assert_eq!(state("two", json!("waiting")).await.0, 200);
}

#[tokio::test]
async fn what_moves_is_read_only_and_says_so() {
    let shared = Shared::new();
    let mut here = Host::new(&shared);
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    let other = here.tmux(&["split-window", "-dP", "-F", "#{pane_id}", "-t", &pane]);
    let options = |here: &Host| here.tmux(&["show-options", "-w", "-t", &pane]);
    here.tmux(&[
        "set-option",
        "-w",
        "-t",
        &pane,
        "pane-border-format",
        "#P mine\\;",
    ]);
    let before = options(&here);
    let border = |here: &Host, pane: &str| here.shows(pane, "#{E:pane-border-format}");
    let plain = border(&here, &other);
    assert!(plain.ends_with("mine;"), "{plain}");

    here.moves(&pane, json!("waiting")).await;
    let line = border(&here, &pane);
    assert!(
        line.contains("Moving to build when the agent is done"),
        "{line}"
    );
    // Only above this one, and it can still be answered
    assert_eq!(border(&here, &other), plain);
    assert_eq!(here.shows(&pane, "#{pane_input_off}"), "0");
    assert_eq!(here.session(&pane).await["moving"]["phase"], "waiting");
    let (status, answer) = here.send(&pane).await;
    assert_eq!((status, &answer["code"]), (409, &json!("moving")));

    here.moves(&pane, json!("copying")).await;
    assert_eq!(here.shows(&pane, "#{pane_input_off}"), "1");
    assert_eq!(here.shows(&other, "#{pane_input_off}"), "0");
    here.pack(&pane, json!([])).await;
    let moving = here.session(&pane).await["moving"].clone();
    assert!(moving["total"].as_u64().unwrap() > 100, "{moving}");
    assert_eq!(moving["bytes"], moving["total"], "{moving}");
    let line = border(&here, &pane);
    assert!(line.contains("read-only") && line.contains('%'), "{line}");

    // A crash leaves it as it is, and the next daemon knows of it
    here.restart(&shared);
    here.look(&pane).await;
    let moving = here.session(&pane).await["moving"].clone();
    assert_eq!(
        (&moving["to"], &moving["phase"]),
        (&json!("build"), &json!("copying"))
    );
    let (status, answer) = here.send(&pane).await;
    assert_eq!((status, &answer["code"]), (409, &json!("moving")));
    assert_eq!(here.shows(&pane, "#{pane_input_off}"), "1");

    here.moves(&pane, Value::Null).await;
    assert_eq!(options(&here), before);
    assert_eq!(here.tmux(&["show-options", "-p", "-t", &pane]), "");
    assert_eq!(here.shows(&pane, "#{pane_input_off}"), "0");
    assert_eq!(here.session(&pane).await["moving"], Value::Null);

    // Whoever had turned the input off keeps it so
    here.tmux(&["select-pane", "-d", "-t", &pane]);
    here.moves(&pane, json!("starting")).await;
    here.moves(&pane, Value::Null).await;
    assert_eq!(here.shows(&pane, "#{pane_input_off}"), "1");
}

const TRUST: &str = "\n Trust this folder?\n /w/app\n Files here can run code without asking. Learn more\n \n \u{276f} No, exit\n   Yes, I trust this folder\n enter to confirm \u{b7} esc to cancel\n";

const RESUME: &str = "\n This session is 18h old and 560.4k tokens.\n\n \u{276f} Resume from summary (recommended)\n   Resume full session as-is\n   Don\u{2019}t ask me again\n\n Enter to confirm \u{b7} Esc to cancel\n";

#[tokio::test]
async fn the_folder_is_trusted_for_the_user() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    let (archive, _) = here.pack(&pane, json!([])).await;
    std::fs::write(there.dir.join("asks"), TRUST).unwrap();
    let (status, session) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{session}");
    let answer = there.arrival(&["starting"]).await;
    assert_eq!(answer["state"], "running", "{answer}");
    // One down, from "No, exit"
    let given = std::fs::read_to_string(there.dir.join("answer")).unwrap();
    assert!(given.ends_with('B'), "{given:?}");
    // Only for a move: any other start asks the user
    let other = there.run("claude", &shared.work());
    let end = Instant::now() + PATIENCE;
    while there.session(&other).await["dialog"]["kind"] != "trust-folder" {
        assert!(Instant::now() < end, "it does not ask");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        there.session(&other).await["dialog"]["kind"],
        "trust-folder"
    );
}

#[tokio::test]
async fn a_question_before_the_start_waits_for_its_answer() {
    let shared = Shared::new();
    let (here, mut there) = (Host::new(&shared), Host::new(&shared));
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    let (archive, _) = here.pack(&pane, json!([])).await;
    assert_eq!(there.arrival(&[]).await["state"], "none");

    std::fs::write(there.dir.join("asks"), RESUME).unwrap();
    let (status, session) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{session}");
    let new = session["paneId"].as_str().unwrap().to_string();
    let answer = there.arrival(&["starting"]).await;
    assert_eq!(answer["state"], "asking", "{answer}");
    assert_eq!(
        answer["question"],
        "This session is 18h old and 560.4k tokens."
    );
    // It has no name yet, but there must not be a second one
    let question = json!({"kind": "claude", "agent": "claude", "conversation": ID, "cwd": shared.work(), "repo": null});
    let (_, answer) = there.json("POST", "/v1/transfers/check", question).await;
    assert_eq!(answer["open"], true, "{answer}");
    there.restart(&shared);
    assert_eq!(there.arrival(&["starting"]).await["state"], "asking");
    std::fs::remove_file(there.dir.join("asks")).unwrap();
    there.tmux(&["send-keys", "-t", &new, "Enter"]);
    let answer = there.arrival(&["starting", "asking"]).await;
    assert_eq!(answer["state"], "running", "{answer}");
    assert_eq!(answer["session"], format!("claude:{ID}"));
    let one = json!({ "move": "one" });
    let (status, _) = there.json("POST", "/v1/transfers/settled", one).await;
    assert_eq!(status, 204);
    assert_eq!(there.tmux(&["show-options", "-p", "-t", &new]), "");
}

#[tokio::test]
async fn one_that_ends_tells_why_and_leaves_nothing() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let cached = shared.cached();
    std::fs::create_dir_all(&cached).unwrap();
    std::fs::write(cached.join("run.sh"), "echo 1").unwrap();
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    let (archive, _) = here.pack(&pane, json!([cached])).await;
    std::fs::remove_dir_all(shared.dir.join("cache")).unwrap();

    std::fs::write(there.dir.join("ends"), "").unwrap();
    let panes = there.panes();
    let (status, session) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{session}");
    let answer = there.arrival(&["starting"]).await;
    assert_eq!(answer["state"], "ended", "{answer}");
    assert_eq!(answer["status"], 3);
    assert_eq!(answer["said"], json!(["Error: no such model"]));
    assert!(cached.join("run.sh").exists());
    there.abandon().await;
    assert_eq!(there.arrival(&[]).await["state"], "none");
    assert_eq!(there.panes(), panes);
    assert!(!cached.exists());
    assert!(!there.dir.join(".claude/projects").exists());

    // And the next try finds the way free
    std::fs::remove_file(there.dir.join("ends")).unwrap();
    let (status, session) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{session}");
    assert_eq!(there.arrival(&["starting"]).await["state"], "running");

    // The same move once more takes the place of what it did before
    let (status, session) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{session}");
    assert_eq!(there.panes().lines().count(), panes.lines().count() + 1);
    // Another one does not
    let (status, answer) = there.unpack(&archive, "?move=two").await;
    assert_eq!((status, &answer["code"]), (409, &json!("open")));
    assert_eq!(there.arrival(&["starting"]).await["state"], "running");
}

/// Shelved, by every agent: it goes from one shelf to the other, and nothing
/// is opened.
#[tokio::test]
async fn a_shelved_one_goes_to_the_other_shelf() {
    for (agent, id) in [
        ("claude", format!("claude:{ID}")),
        ("codex", format!("codex:{ID}")),
        ("agy", format!("agy:{ID}")),
        ("opencode", "opencode:ses_one".into()),
    ] {
        let shared = Shared::new();
        let (here, there) = (Host::new(&shared), Host::new(&shared));
        let pane = here.run(agent, &shared.work());
        here.look(&pane).await;
        let label = json!({ "title": "Mine", "pinned": true, "topic": "Theirs" });
        let path = format!("/v1/sessions/{}/label", pane.replace('%', "%25"));
        let (status, answer) = here.json("POST", &path, label).await;
        assert_eq!(status, 200, "{agent}: {answer}");
        let path = format!("/v1/sessions/{}/shelve", pane.replace('%', "%25"));
        let (status, item) = here.json("POST", &path, json!({})).await;
        assert_eq!(status, 200, "{agent}: {item}");
        assert_eq!(item["id"], id);

        let own = id.replace(':', "%3A");
        let part = |what: &str| format!("/v1/sessions/{own}/transfer{what}");
        // It has to be said that it is closed
        assert_ne!(here.json("GET", &part(""), Value::Null).await.0, 200);
        let (status, look) = here.json("GET", &part("?closed=1"), Value::Null).await;
        assert_eq!(status, 200, "{agent}: {look}");
        assert_eq!(
            (&look["title"], &look["busy"]),
            (&json!("Mine"), &Value::Null)
        );

        // While it goes it is neither opened nor thrown away
        let state = json!({ "to": "build", "phase": "copying", "closed": true });
        let (status, answer) = here.json("POST", &part("/state"), state).await;
        assert_eq!(
            (status, &answer["phase"]),
            (200, &json!("copying")),
            "{agent}"
        );
        let entry = format!("/v1/shelf/{own}");
        assert_eq!(here.shelf().await[0]["moving"]["to"], "build");
        let resume = format!("{entry}/resume");
        assert_eq!(here.json("POST", &resume, json!({})).await.0, 409);
        assert_eq!(here.json("DELETE", &entry, Value::Null).await.0, 409);

        let (status, head, archive) = here
            .ask("POST", &part("/archive?closed=1"), b"{\"with\":[]}")
            .await;
        assert_eq!(status, 200, "{agent}");
        let length = head
            .lines()
            .find_map(|l| l.strip_prefix("x-tmux-harness-length: "));
        let length: u64 = length.unwrap().trim().parse().unwrap();
        let progress = here.shelf().await[0]["moving"].clone();
        assert_eq!(progress["bytes"], progress["total"], "{agent}: {progress}");

        // Called off: nothing stays
        let panes = there.panes();
        let (status, answer) = there.unpack(&archive, "?move=one&keep=1").await;
        assert_eq!(status, 200, "{agent}: {answer}");
        there.abandon().await;
        assert_eq!(there.shelf().await, json!([]), "{agent}");
        assert!(!there.dir.join(".claude/projects").exists());
        assert!(files(&there.dir.join(".codex"), ".jsonl").is_empty());
        assert!(files(&there.dir.join(".gemini"), ".db").is_empty());

        // The daemon ends, and the same arrives once more
        for _ in 0..2 {
            let (status, answer) = there.unpack(&archive, "?move=one&keep=1").await;
            assert_eq!((status, &answer["id"]), (200, &json!(id)), "{answer}");
            assert_eq!(there.arrival(&[]).await["state"], "kept");
        }
        // One that was there before stays when a later move is called off
        let later = there.unpack(&archive, "?move=two&keep=1").await;
        assert_eq!(later.0, 200, "{agent}: {}", later.1);
        let two = json!({ "move": "two" });
        assert_eq!(
            there.json("POST", "/v1/transfers/abandon", two).await.0,
            204
        );
        let arrived = there.shelf().await;
        assert_eq!(arrived.as_array().unwrap().len(), 1, "{arrived}");
        for (key, value) in [("title", json!("Mine")), ("pinned", json!(true))] {
            assert_eq!(arrived[0][key], value, "{agent}: {arrived}");
        }
        for key in ["id", "cwd", "model", "lastWords", "shelvedAt", "agentId"] {
            assert_eq!(arrived[0][key], item[key], "{agent}: {key}");
        }
        assert_eq!(there.panes(), panes);

        let there_now = json!({ "to": "there", "length": length });
        let (status, answer) = here
            .json("POST", &part("/done?closed=1"), there_now.clone())
            .await;
        assert_eq!(status, 204, "{agent}: {answer}");
        assert_eq!(here.shelf().await, json!([]));
        // Said twice does no harm
        let (status, _) = here.json("POST", &part("/done?closed=1"), there_now).await;
        assert_eq!(status, 204, "{agent}");

        if agent == "claude" {
            let labels = there.dir.join("state/tmux-harness/labels.json");
            let labels = std::fs::read(labels).unwrap();
            let labels: Value = serde_json::from_slice(&labels).unwrap();
            assert_eq!(labels[&id]["topic"]["text"], "Theirs", "{labels}");
            let (status, session) = there.json("POST", &resume, json!({})).await;
            assert_eq!(status, 200, "{session}");
            let pane = session["paneId"].as_str().unwrap();
            assert_eq!(there.look(pane).await["conversation"], ID);
            // Open again, so it goes as an open one
            let (status, answer) = there.json("GET", &part("?closed=1"), Value::Null).await;
            assert_eq!((status, &answer["code"]), (409, &json!("opened")));
        }
    }
}

/// Neither open nor shelved: what the agent recorded goes, opened there or not.
#[tokio::test]
async fn a_recorded_one_goes_too() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let pane = here.run("claude", &shared.work());
    here.look(&pane).await;
    here.tmux(&["kill-pane", "-t", &pane]);
    let part = |what: &str| format!("/v1/sessions/claude%3A{ID}/transfer{what}");
    let end = Instant::now() + PATIENCE;
    loop {
        let (status, look) = here.json("GET", &part("?closed=1"), Value::Null).await;
        if status == 200 {
            assert_eq!(look["conversation"], ID, "{look}");
            break;
        }
        // Until the daemon has seen that it is gone
        assert!(Instant::now() < end, "{status} {look}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let archive = here.ask("POST", &part("/archive?closed=1"), b"{}").await.2;
    let panes = there.panes();
    let (status, answer) = there.unpack(&archive, "?move=one&keep=1").await;
    assert_eq!(status, 200, "{answer}");
    let (_, shelf) = there.json("GET", "/v1/shelf", Value::Null).await;
    assert_eq!((shelf, there.panes()), (json!({ "items": [] }), panes));
    let (_, shown) = there
        .json("GET", &format!("/v1/history/claude/{ID}"), Value::Null)
        .await;
    assert_eq!(shown["id"], ID, "{shown}");

    // The same, but opened
    there.abandon().await;
    let (status, answer) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{answer}");
    let now = there.arrival(&["none", "arriving", "starting"]).await;
    assert_eq!(now["state"], "running", "{now}");
    let done = json!({ "to": "there", "length": 0 });
    let (status, answer) = here.json("POST", &part("/done?closed=1"), done).await;
    // It is longer than that by now, so it went on
    assert_eq!((status, &answer["code"]), (409, &json!("changed")));
    let whole = std::fs::metadata(&files(&here.dir, &format!("{ID}.jsonl"))[0]).unwrap();
    let done = json!({ "to": "there", "length": whole.len() });
    let (status, answer) = here.json("POST", &part("/done?closed=1"), done).await;
    assert_eq!(status, 204, "{answer}");
    let (_, shown) = here
        .json("GET", &format!("/v1/history/claude/{ID}"), Value::Null)
        .await;
    assert_eq!(shown["movedTo"], "there", "{shown}");
}

/// The project on two hosts, of which one at a time is in its place, as both
/// daemons have the same disk.
struct Two<'a> {
    shared: &'a Shared,
    host: &'a Host,
}

impl Two<'_> {
    fn git(&self, args: &[&str]) -> String {
        let out = self
            .host
            .command("git", &self.shared.dir)
            .current_dir(self.shared.work())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim_end().to_string()
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.shared.work().join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, name: &str) -> Option<String> {
        std::fs::read_to_string(self.shared.work().join(name)).ok()
    }

    fn commit(&self, name: &str, text: &str) -> String {
        self.write(name, text);
        self.git(&["add", name]);
        self.git(&["commit", "-qm", name]);
        self.git(&["rev-parse", "HEAD"])
    }

    /// The other host's checkout takes the place of this one.
    fn swap(&self) {
        let (work, other) = (self.shared.work(), self.shared.dir.join("other"));
        let between = self.shared.dir.join("between");
        std::fs::rename(&work, &between).unwrap();
        std::fs::rename(&other, &work).unwrap();
        std::fs::rename(&between, &other).unwrap();
    }

    /// Everything there is to see of a checkout.
    fn all(&self) -> Vec<String> {
        let mut all = vec![
            self.git(&["rev-parse", "HEAD"]),
            self.git(&["branch", "--show-current"]),
            self.git(&["status", "--porcelain", "-uall"]),
        ];
        let work = self.shared.work();
        let names = self.git(&["ls-files", "-co"]);
        for name in names.lines() {
            all.push(format!("{name}: {:?}", self.read(name)));
        }
        all.push(format!("{}", work.join("old").exists()));
        all
    }
}

async fn takes_along(from: &Host, to: &Host, two: &Two<'_>, pane: &str) -> (Value, Vec<u8>, u64) {
    let looked = from.look(pane).await;
    let question = json!({"kind": "claude", "agent": "claude", "conversation": ID,
        "cwd": two.shared.work(), "repo": looked["repo"], "tree": looked["tree"]});
    two.swap();
    let (status, answer) = to.json("POST", "/v1/transfers/check", question).await;
    assert_eq!(status, 200, "{answer}");
    two.swap();
    let there = answer["tree"].clone();
    let path = format!("/v1/sessions/{}/transfer/archive", pane.replace('%', "%25"));
    let body = json!({"with": [], "tree": {"have": there["have"]}}).to_string();
    let (status, head, archive) = from.ask("POST", &path, body.as_bytes()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&archive));
    let length = head
        .lines()
        .find_map(|l| l.strip_prefix("x-tmux-harness-length: "));
    (there, archive, length.unwrap().trim().parse().unwrap())
}

fn two<'a>(shared: &'a Shared, host: &'a Host) -> Two<'a> {
    let two = Two { shared, host };
    two.git(&["init", "-q", "-b", "main"]);
    two.commit("a.txt", "one\n");
    two.commit("old/b.txt", "b\n");
    two.commit("run.sh", "#!/bin/sh\n");
    let other = shared.dir.join("other");
    let mut copy = Command::new("cp");
    let copied = copy.arg("-a").arg(shared.work()).arg(&other).status();
    assert!(copied.unwrap().success());
    two
}

#[tokio::test]
async fn the_projects_git_state_goes_and_comes_back() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let two = two(&shared, &here);
    let head = two.commit("c.txt", "c\n");
    two.write("a.txt", "one\ntwo\n");
    two.write("new dir/ü x.txt", "new\n");
    two.write(".gitignore", "ignored\n");
    two.write("ignored", "secret");
    two.write("mine", "from here");
    std::fs::remove_file(shared.work().join("old/b.txt")).unwrap();
    std::os::unix::fs::symlink("a.txt", shared.work().join("link")).unwrap();
    let script = shared.work().join("run.sh");
    Command::new("chmod")
        .arg("+x")
        .arg(&script)
        .status()
        .unwrap();
    two.git(&["add", "a.txt"]);
    // What git does not know there is none of our business
    std::fs::write(shared.dir.join("other/mine"), "from there").unwrap();
    std::fs::write(shared.dir.join("other/notes"), "theirs").unwrap();
    let before = two.all();

    let pane = here.run("claude", &shared.work());
    let (answer, archive, length) = takes_along(&here, &there, &two, &pane).await;
    assert_eq!(answer["lacks"], true, "{answer}");
    assert_eq!(answer["clashes"], json!(["mine"]));
    assert_eq!(two.all(), before, "nothing changes here");

    two.swap();
    let untouched = two.all();
    // A move that comes to nothing leaves no trace
    let (status, answer) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(two.git(&["rev-parse", "HEAD"]), head);
    there.abandon().await;
    assert_eq!(two.all(), untouched);

    // It is still closing its window
    let end = Instant::now() + PATIENCE;
    let answer = loop {
        let (status, answer) = there.unpack(&archive, "?move=one").await;
        if status == 200 {
            break answer;
        }
        assert!(Instant::now() < end, "{answer}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(two.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(two.git(&["branch", "--show-current"]), "main");
    assert_eq!(two.read("a.txt").unwrap(), "one\ntwo\n");
    assert_eq!(two.read("new dir/ü x.txt").unwrap(), "new\n");
    assert_eq!(two.read("mine").unwrap(), "from there");
    assert_eq!(two.read("notes").unwrap(), "theirs");
    assert_eq!(two.read("ignored"), None);
    assert!(!shared.work().join("old").exists());
    let link = std::fs::read_link(shared.work().join("link")).unwrap();
    assert_eq!(link, Path::new("a.txt"));
    let changed = two.git(&["status", "--porcelain"]);
    assert!(changed.contains(" M run.sh"), "{changed}");
    let settled = there.json("POST", "/v1/transfers/settled", json!({"move": "one"}));
    assert_eq!(settled.await.0, 204);
    assert_eq!(here.done(&pane, length).await.0, 200);

    // Over there it goes on
    let pane = answer["paneId"].as_str().unwrap().to_string();
    let next = two.commit("a.txt", "one\ntwo\nthree\n");
    two.write("run.sh", "#!/bin/sh\necho\n");
    std::fs::remove_file(shared.work().join("link")).unwrap();
    let (answer, archive, _) = takes_along(&there, &here, &two, &pane).await;
    assert!(answer["why"].is_null(), "{answer}");

    // Back here is still what had been taken along
    two.swap();
    assert_eq!(two.all(), before);
    let (status, answer) = here.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(two.git(&["rev-parse", "HEAD"]), next);
    assert_eq!(two.read("a.txt").unwrap(), "one\ntwo\nthree\n");
    assert_eq!(two.read("run.sh").unwrap(), "#!/bin/sh\necho\n");
    assert!(shared.work().join("link").symlink_metadata().is_err());
    assert_eq!(two.read("ignored").unwrap(), "secret");
    // This one too can be taken back, with what was staged
    here.abandon().await;
    assert_eq!(two.all(), before);
}

#[tokio::test]
async fn a_checkout_with_work_in_it_stays_as_it_is() {
    let shared = Shared::new();
    let (here, there) = (Host::new(&shared), Host::new(&shared));
    let two = two(&shared, &here);
    two.write("a.txt", "mine\n");
    let pane = here.run("claude", &shared.work());
    let (answer, archive, _) = takes_along(&here, &there, &two, &pane).await;
    assert!(answer["why"].is_null(), "{answer}");

    let cases: [(&str, &dyn Fn()); 4] = [
        ("uncommitted changes", &|| two.write("run.sh", "theirs\n")),
        ("same files", &|| {
            two.commit("a.txt", "newer\n");
        }),
        ("missing here", &|| {
            two.git(&["commit", "-q", "--amend", "-m", "other"]);
        }),
        ("not a git repository", &|| {
            std::fs::rename(shared.work().join(".git"), shared.work().join("git")).unwrap();
        }),
    ];
    let other = shared.dir.join("other");
    let clean = shared.dir.join("clean");
    let copy = |from: &Path, to: &Path| {
        let _ = std::fs::remove_dir_all(to);
        let copied = Command::new("cp").arg("-a").arg(from).arg(to).status();
        assert!(copied.unwrap().success());
    };
    copy(&other, &clean);
    for (why, change) in cases {
        copy(&clean, &other);
        two.swap();
        change();
        let files = |dir: &Path| {
            let of = |f: &str| std::fs::read(dir.join(f)).ok();
            (
                of("a.txt"),
                of("run.sh"),
                of(".git/HEAD"),
                of(".git/refs/heads/main"),
            )
        };
        let before = files(&shared.work());
        two.swap();
        let (answer, ..) = takes_along(&here, &there, &two, &pane).await;
        assert!(answer["why"].as_str().unwrap().contains(why), "{answer}");
        two.swap();
        // Also when it only became so after the question
        let (status, answer) = there.unpack(&archive, "?move=one").await;
        assert_eq!((status, &answer["code"]), (409, &json!("tree")), "{answer}");
        assert!(
            answer["message"].as_str().unwrap().contains(why),
            "{answer}"
        );
        assert_eq!(files(&shared.work()), before, "{why}");
        two.swap();
    }

    // What somebody goes on with after it arrived is not taken back
    copy(&clean, &other);
    two.swap();
    let (status, answer) = there.unpack(&archive, "?move=one").await;
    assert_eq!(status, 200, "{answer}");
    two.write("a.txt", "mine, and more\n");
    there.abandon().await;
    assert_eq!(two.read("a.txt").unwrap(), "mine, and more\n");
}
