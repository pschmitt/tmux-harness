//! `tmux-harness doctor`: what is not set up right, and how to fix it. It only
//! reads: the daemon's answers, the settings files and `AGENT --version`.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tmux_harness_core::config::AgentConfig;
use tmux_harness_core::run::Tool;

use crate::pick::client::Client;

/// The events of docs/claude-hooks.md.
const CLAUDE_EVENTS: [&str; 17] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionDenied",
    "PermissionRequest",
    "Interrupt",
    "Elicitation",
    "ElicitationResult",
    "PostModelSwitch",
    "Notification",
    "PreCompact",
    "PostCompact",
    "Stop",
    "StopFailure",
    "SessionEnd",
];
/// What the state of a session needs where no connection to the agent's server tells it.
const CODEX_EVENTS: [&str; 7] = [
    "SessionStart",
    "UserPromptSubmit",
    "PostToolUse",
    "PermissionRequest",
    "Interrupt",
    "Stop",
    "SessionEnd",
];
const AGY_EVENTS: [&str; 6] = [
    "SessionStart",
    "PreInvocation",
    "PostInvocation",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];
/// Those whose hook must wait for the answer.
const WAITING: [&str; 2] = ["PermissionRequest", "Elicitation"];
const AGENTS: [&str; 4] = ["claude", "codex", "agy", "opencode"];
const VERSION_LIMIT: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq)]
pub enum Finding {
    Good(String),
    /// Worth knowing; nothing to repair.
    Note(String),
    Problem {
        what: String,
        fix: String,
    },
}

use Finding::{Good, Note};

fn problem(what: impl Into<String>, fix: impl Into<String>) -> Finding {
    Finding::Problem {
        what: what.into(),
        fix: fix.into(),
    }
}

/// Prints the findings; whether there is no problem among them.
pub fn run(socket: Option<PathBuf>) -> bool {
    let mut findings = Vec::new();
    let mut sessions = Vec::new();
    match socket {
        None => findings.push(problem(
            "no socket path: neither $XDG_RUNTIME_DIR nor --socket is set",
            "pass --socket PATH, or set $TMUX_HARNESS_SOCKET",
        )),
        Some(path) => {
            let client = Client::new(path.clone());
            findings.extend(socket_findings(&path, client.health()));
            if matches!(findings.last(), Some(Good(_))) {
                findings.extend(match client.status() {
                    Ok(status) => daemon_findings(&status, env!("CARGO_PKG_VERSION")),
                    Err(e) => vec![problem(
                        format!("the daemon does not tell its status: {e}"),
                        "it is older than this command: restart it on the installed version",
                    )],
                });
                match client.sessions_raw() {
                    Ok(raw) => {
                        sessions = raw["sessions"].as_array().cloned().unwrap_or_default();
                        let readable = |p: &str| std::fs::File::open(p).is_ok();
                        findings.extend(session_findings(&sessions, readable));
                    }
                    Err(e) => findings.push(problem(
                        format!("the daemon does not list its sessions: {e}"),
                        "look at its log",
                    )),
                }
            }
        }
    }
    if let Some(path) = AgentConfig::default_path() {
        findings.push(match AgentConfig::load_from(&path).1 {
            Some(error) => problem(error, "correct the file, then restart the daemon"),
            None => Good("configuration: readable, or none (built-in agents)".into()),
        });
    }
    let hooked = sessions.iter().any(|s| s["hooks"] == "active");
    let versions = versions();
    let claude = versions.iter().any(|(n, v)| *n == "claude" && v.is_some());
    if let Some(path) = claude_settings().filter(|_| claude) {
        let text = std::fs::read_to_string(&path).ok();
        findings.push(settings_finding(&path, text.as_deref(), hooked));
    }
    let installed = |name| versions.iter().any(|(n, v)| *n == name && v.is_some());
    if installed("codex") {
        findings.push(event_hooks("codex", &codex_files(), &CODEX_EVENTS));
    }
    if installed("agy") {
        findings.push(event_hooks("agy", &agy_files(), &AGY_EVENTS));
    }
    findings.extend(versions.into_iter().map(|(name, v)| match v {
        None => Note(format!("{name}: not installed")),
        Some(Ok(version)) => Good(format!("{name}: {version}")),
        Some(Err(e)) => problem(
            format!("{name} --version: {e}"),
            format!("run `{name} --version` and see why it fails"),
        ),
    }));
    print!("{}", render(&findings));
    !findings
        .iter()
        .any(|f| matches!(f, Finding::Problem { .. }))
}

/// What of the daemon's status goes into a report: named one by one, so that a new
/// field stays out until somebody has thought about it.
const REPORTED: [&str; 19] = [
    "ok",
    "version",
    "revision",
    "protocol",
    "capabilities",
    "uptimeSeconds",
    "registryAgeSeconds",
    "tmux",
    "staleSeconds",
    "failedWorkers",
    "workerRestarts",
    "passFailures",
    "unknownCodexMethods",
    "agents",
    "eventClients",
    "memoryBytes",
    "threads",
    "openFiles",
    "logged",
];

pub fn report(socket: Option<PathBuf>) -> Value {
    let client = socket.map(Client::new);
    let status = client.as_ref().map(Client::status);
    let sessions = client.and_then(|c| c.sessions_raw().ok());
    let versions = versions().into_iter().map(|(name, v)| {
        let said = match v {
            None => "not installed".into(),
            Some(Ok(version)) => version,
            Some(Err(_)) => "fails".into(),
        };
        (name.to_string(), Value::from(said))
    });
    let tmux = Tool::new("tmux", VERSION_LIMIT).args(["-V"]).run().ok();
    let tmux = tmux.and_then(tmux_harness_core::run::Answer::complete);
    json!({
        "command": env!("CARGO_PKG_VERSION"),
        "daemon": match &status {
            Some(Ok(status)) => reported(status),
            _ => "no answer".into(),
        },
        "sessions": reported_sessions(&sessions.unwrap_or_default()),
        "versions": versions.collect::<serde_json::Map<_, _>>(),
        "tmux": tmux.map(|v| String::from_utf8_lossy(&v).trim().to_string()),
    })
}

fn reported(status: &Value) -> Value {
    let fields = REPORTED.iter().filter_map(|name| {
        let value = status.get(*name)?;
        Some((name.to_string(), value.clone()))
    });
    Value::Object(fields.collect())
}

fn reported_sessions(answer: &Value) -> Vec<Value> {
    let sessions = answer["sessions"].as_array().into_iter().flatten();
    let one = |s: &Value| {
        json!({
            "agent": s["agent"],
            "state": s["state"],
            "hooks": s["hooks"],
            "transcript": s["transcriptPath"].as_str().is_some_and(|p| !p.is_empty()),
        })
    };
    sessions.map(one).collect()
}

pub fn render(findings: &[Finding]) -> String {
    let mut out = String::new();
    for finding in findings {
        out += &match finding {
            Good(text) => format!("ok       {text}\n"),
            Note(text) => format!("note     {text}\n"),
            Finding::Problem { what, fix } => format!("PROBLEM  {what}\n         -> {fix}\n"),
        };
    }
    out
}

fn socket_findings(path: &Path, health: Result<(), String>) -> Vec<Finding> {
    let at = path.display();
    let start = "start tmux-harnessd (with systemd: `systemctl --user start tmux-harnessd`)";
    let Ok(meta) = std::fs::metadata(path) else {
        return vec![problem(format!("no socket at {at}"), start)];
    };
    let mut findings = Vec::new();
    // The directory keeps others out as well as the socket's own mode
    let open = |mode: u32| mode & 0o077 != 0;
    let parent = path.parent().and_then(|p| std::fs::metadata(p).ok());
    if open(meta.permissions().mode()) && parent.is_none_or(|p| open(p.permissions().mode())) {
        findings.push(problem(
            format!("other users may reach the socket {at}"),
            format!("chmod 600 {at}, and check the umask the daemon starts with"),
        ));
    }
    findings.push(match health {
        Ok(()) => Good(format!("socket: the daemon answers at {at}")),
        Err(e) => problem(format!("the daemon at {at} does not answer: {e}"), start),
    });
    findings
}

fn daemon_findings(status: &Value, own_version: &str) -> Vec<Finding> {
    let mut findings = Vec::new();
    let version = status["version"].as_str().unwrap_or("?");
    if version != own_version {
        findings.push(problem(
            format!("the daemon is version {version}, this command {own_version}"),
            "restart the daemon so that both are the installed version",
        ));
    }
    match status["tmux"].as_str() {
        Some("stale") => findings.push(problem(
            "tmux does not answer the daemon",
            "try `tmux list-sessions`; when that hangs too, the tmux server is stuck",
        )),
        Some("none") => findings.push(Note("no tmux server runs".into())),
        _ => {}
    }
    for worker in status["failedWorkers"].as_array().into_iter().flatten() {
        findings.push(problem(
            format!(
                "the daemon's {} does not run",
                worker.as_str().unwrap_or("?")
            ),
            "look at the daemon's log, then restart it",
        ));
    }
    if status["ok"] == true {
        findings.push(Good(format!("daemon: {version}, healthy")));
    } else if findings.is_empty() {
        findings.push(problem(
            "the daemon says it is not well",
            "see `tmux-harness status`",
        ));
    }
    for (name, agent) in status["agents"].as_object().into_iter().flatten() {
        let (all, connected) = (agent["sessions"].as_u64(), agent["connected"].as_u64());
        if let (Some(all), Some(connected)) = (all, connected)
            && connected < all
        {
            findings.push(Note(format!(
                "{name}: {} of {all} sessions without a connection to its server; they are read from \
                 hooks, transcripts and the screen",
                all - connected
            )));
        }
    }
    findings
}

fn session_findings(sessions: &[Value], readable: impl Fn(&str) -> bool) -> Vec<Finding> {
    let mut findings = Vec::new();
    for s in sessions {
        let name = format!(
            "{} in pane {}",
            s["agent"].as_str().unwrap_or("?"),
            s["paneId"].as_str().unwrap_or("?")
        );
        if s["hooks"] == "missing" {
            findings.push(problem(
                format!("{name}: it ran a turn and none of its hooks reached the daemon"),
                "set the hooks up (docs/claude-hooks.md); a session started before that needs a restart",
            ));
        }
        match s["transcriptPath"].as_str().unwrap_or("") {
            "" => findings.push(Note(format!("{name}: no transcript found (yet)"))),
            path if !readable(path) => findings.push(problem(
                format!("{name}: its transcript cannot be read"),
                format!("check that {path} exists and is yours"),
            )),
            _ => {}
        }
    }
    if findings.is_empty() {
        findings.push(Good(format!(
            "sessions: {}, nothing wrong with their hooks and transcripts",
            sessions.len()
        )));
    }
    findings
}

fn claude_settings() -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|v| !v.is_empty());
    let dir = match set("CLAUDE_CONFIG_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(set("HOME")?).join(".claude"),
    };
    Some(dir.join("settings.json"))
}

/// `hooked`: the daemon got hooks from a session, so they are set up somewhere.
fn settings_finding(path: &Path, text: Option<&str>, hooked: bool) -> Finding {
    let at = path.display();
    let settings: Value = match text.map(serde_json::from_str) {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            return problem(format!("{at} is not valid JSON: {e}"), "correct the file");
        }
        None => Value::Null,
    };
    let has = |event: &str| {
        let commands = settings["hooks"][event].as_array().into_iter().flatten();
        let mut commands = commands
            .flat_map(|group| group["hooks"].as_array().into_iter().flatten())
            .filter_map(|h| h["command"].as_str())
            .filter(|c| c.contains("tmux-harness"));
        commands.any(|c| !WAITING.contains(&event) || c.contains("--wait"))
    };
    let missing: Vec<&str> = CLAUDE_EVENTS.into_iter().filter(|e| !has(e)).collect();
    if missing.is_empty() {
        return Good("claude hooks: all set up".into());
    }
    if missing.len() == CLAUDE_EVENTS.len() && hooked {
        return Note(format!(
            "claude hooks: none in {at}, but they arrive: set up elsewhere"
        ));
    }
    problem(
        format!("claude hooks missing in {at}: {}", missing.join(", ")),
        "add them as in docs/claude-hooks.md (PermissionRequest and Elicitation with --wait)",
    )
}

fn from_env(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name).filter(|v| !v.is_empty());
    value.map(PathBuf::from)
}

/// Where Codex reads hooks: what the administrator set, and the user's files.
fn codex_files() -> Vec<PathBuf> {
    let home = from_env("CODEX_HOME").or_else(|| Some(from_env("HOME")?.join(".codex")));
    let own = home.into_iter();
    let own = own.flat_map(|dir| [dir.join("hooks.json"), dir.join("config.toml")]);
    std::iter::once("/etc/codex/requirements.toml".into())
        .chain(own)
        .collect()
}

fn agy_files() -> Vec<PathBuf> {
    let home = from_env("HOME").into_iter();
    home.map(|h| h.join(".gemini/config/hooks.json")).collect()
}

/// The hooks of an agent that may have them in several files. `files` that do not exist are
/// none.
fn event_hooks(agent: &str, files: &[PathBuf], events: &[&str]) -> Finding {
    let mut settings = Vec::new();
    for path in files {
        let Ok(text) = std::fs::read_to_string(path) else {
            continue;
        };
        let parsed = if path.extension().is_some_and(|e| e == "toml") {
            tmux_harness_core::config::toml_value(&text)
        } else {
            serde_json::from_str(&text).map_err(|e| e.to_string())
        };
        match parsed {
            Ok(value) => settings.push(value),
            Err(e) => {
                let what = format!("{} cannot be read: {e}", path.display());
                return problem(what, "correct the file");
            }
        }
    }
    let missing = missing_hooks(&settings, events);
    if missing.is_empty() {
        return Good(format!("{agent} hooks: all set up"));
    }
    let places: Vec<String> = files.iter().map(|p| p.display().to_string()).collect();
    problem(
        format!("{agent} hooks missing: {}", missing.join(", ")),
        format!(
            "add `tmux-harness hook` for them (docs/claude-hooks.md, \"Codex and agy\"); looked in {}",
            places.join(", ")
        ),
    )
}

/// The events for which no settings run `tmux-harness hook`. Codex has them below `hooks`, agy
/// below any name (`{"NAME": {"Stop": [...]}}`), which can be switched off.
fn missing_hooks<'a>(settings: &[Value], events: &[&'a str]) -> Vec<&'a str> {
    fn runs_ours(v: &Value) -> bool {
        match v {
            Value::Array(all) => all.iter().any(runs_ours),
            Value::Object(o) => {
                let command = o.get("command").and_then(Value::as_str);
                command.is_some_and(|c| c.contains("tmux-harness"))
                    || o.get("hooks").is_some_and(runs_ours)
            }
            _ => false,
        }
    }
    let groups = settings.iter().filter_map(Value::as_object);
    let groups: Vec<&Value> = groups
        .flat_map(|o| o.values())
        .filter(|g| g["enabled"] != false)
        .collect();
    let has = |event: &&&str| !groups.iter().any(|g| runs_ours(&g[**event]));
    events.iter().filter(has).copied().collect()
}

type Version = Option<Result<String, String>>;

/// What each agent's `--version` says; `None` when it is not installed.
fn versions() -> Vec<(&'static str, Version)> {
    std::thread::scope(|scope| {
        let asked = AGENTS.map(|name| (name, scope.spawn(move || version(name))));
        asked
            .into_iter()
            .map(|(name, t)| (name, t.join().unwrap_or(None)))
            .collect()
    })
}

fn version(program: &str) -> Version {
    match Tool::new(program, VERSION_LIMIT).args(["--version"]).run() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(e.to_string())),
        Ok(answer) if !answer.success => Some(Err("it failed".into())),
        Ok(answer) => {
            let text = String::from_utf8_lossy(&answer.stdout);
            let line = text.lines().find(|l| !l.trim().is_empty());
            Some(Ok(line.unwrap_or("no version").trim().to_string()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn problems(findings: &[Finding]) -> usize {
        let is = |f: &&Finding| matches!(f, Finding::Problem { .. });
        findings.iter().filter(is).count()
    }

    fn hooks(wait: &str) -> Value {
        let mut all = serde_json::Map::new();
        for event in CLAUDE_EVENTS {
            let flag = if WAITING.contains(&event) { wait } else { "" };
            let command = format!("/nix/store/x/bin/tmux-harness hook{flag}");
            all.insert(event.into(), json!([{"hooks": [{"command": command}]}]));
        }
        json!({ "hooks": all })
    }

    #[test]
    fn claude_hooks() {
        let path = Path::new("/c/settings.json");
        let check = |v: &Value, hooked| settings_finding(path, Some(&v.to_string()), hooked);
        assert!(matches!(check(&hooks(" --wait"), false), Good(_)));
        // A permission hook that does not wait cannot answer
        let Finding::Problem { what, .. } = check(&hooks(""), true) else {
            panic!("no problem found");
        };
        assert!(what.ends_with(": PermissionRequest, Elicitation"), "{what}");
        let mut one_less = hooks(" --wait");
        one_less["hooks"].as_object_mut().unwrap().remove("Stop");
        assert_eq!(problems(&[check(&one_less, true)]), 1);
        assert!(matches!(settings_finding(path, None, true), Note(_)));
        assert_eq!(problems(&[settings_finding(path, None, false)]), 1);
        assert_eq!(problems(&[settings_finding(path, Some("{"), true)]), 1);
    }

    #[test]
    fn codex_and_agy_hooks() {
        // The documented ones are complete
        let doc = include_str!("../../../docs/claude-hooks.md");
        let block = |lang: &str| {
            let (_, own) = doc.split_once("## Codex and agy").unwrap();
            let text = own.split(&format!("```{lang}\n")).nth(1).unwrap();
            text.split("```").next().unwrap().to_string()
        };
        let mut codex = tmux_harness_core::config::toml_value(&block("toml")).unwrap();
        let mut agy: Value = serde_json::from_str(&block("json")).unwrap();
        let none = Vec::<&str>::new();
        assert_eq!(missing_hooks(&[codex.clone()], &CODEX_EVENTS), none);
        assert_eq!(missing_hooks(&[agy.clone()], &AGY_EVENTS), none);
        // Spread over two files, and one that is not ours
        let interrupt = codex["hooks"].as_object_mut().unwrap().remove("Interrupt");
        assert_eq!(
            missing_hooks(&[codex.clone()], &CODEX_EVENTS),
            ["Interrupt"]
        );
        let own = json!({"hooks": {"Interrupt": interrupt}});
        assert_eq!(missing_hooks(&[codex.clone(), own], &CODEX_EVENTS), none);
        let other = json!({"hooks": {"Interrupt": [{"hooks": [{"command": "other"}]}]}});
        assert_eq!(missing_hooks(&[codex, other], &CODEX_EVENTS), ["Interrupt"]);
        agy["tmux-harness"]["enabled"] = false.into();
        assert_eq!(missing_hooks(&[agy], &AGY_EVENTS), AGY_EVENTS);
        assert_eq!(missing_hooks(&[], &AGY_EVENTS), AGY_EVENTS);
    }

    #[test]
    fn hook_files() {
        let dir = std::env::temp_dir().join(format!("th-doctor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (good, bad) = (dir.join("good.toml"), dir.join("bad.toml"));
        std::fs::write(
            &good,
            "[[hooks.Stop]]\n[[hooks.Stop.hooks]]\ncommand = \"tmux-harness hook\"\n",
        )
        .unwrap();
        std::fs::write(&bad, "[[").unwrap();
        let gone = dir.join("gone.json");
        let found = event_hooks("codex", &[gone.clone(), good], &["Stop"]);
        assert!(matches!(found, Good(_)), "{found:?}");
        assert_eq!(problems(&[event_hooks("codex", &[gone], &["Stop"])]), 1);
        assert_eq!(problems(&[event_hooks("codex", &[bad], &["Stop"])]), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_documented_hooks_are_the_checked_ones() {
        let doc = include_str!("../../../docs/claude-hooks.md");
        let json = doc.split("```json\n").nth(1).unwrap();
        let settings = json.split("```").next().unwrap();
        let documented: Value = serde_json::from_str(settings).unwrap();
        assert_eq!(
            documented["hooks"].as_object().unwrap().len(),
            CLAUDE_EVENTS.len()
        );
        let found = settings_finding(Path::new("/x"), Some(settings), false);
        assert!(matches!(found, Good(_)), "{found:?}");
    }

    #[test]
    fn daemon() {
        let mut status = json!({"ok": true, "version": "1", "tmux": "ok",
            "agents": {"codex": {"sessions": 2, "connected": 1}, "claude": {"sessions": 1}}});
        let found = daemon_findings(&status, "1");
        assert_eq!((found.len(), problems(&found)), (2, 0), "{found:?}");
        assert_eq!(problems(&daemon_findings(&status, "2")), 1);
        status["ok"] = false.into();
        assert_eq!(problems(&daemon_findings(&status, "1")), 1);
        status["tmux"] = "stale".into();
        status["failedWorkers"] = json!(["codex"]);
        assert_eq!(problems(&daemon_findings(&status, "1")), 2);
    }

    #[test]
    fn sessions() {
        let session = |hooks: &str, path: &str| json!({"agent": "claude", "paneId": "%1", "hooks": hooks, "transcriptPath": path});
        let check = |s: Value| session_findings(&[s], |p| p == "/good");
        assert!(matches!(check(session("active", "/good"))[..], [Good(_)]));
        assert!(matches!(check(session("unknown", ""))[..], [Note(_)]));
        assert_eq!(problems(&check(session("missing", "/good"))), 1);
        assert_eq!(problems(&check(session("active", "/gone"))), 1);
    }

    #[test]
    fn a_report_names_nothing_private() {
        let status = json!({"ok": true, "host": "secret", "pid": 7, "threads": 3, "new": "secret"});
        assert_eq!(reported(&status), json!({"ok": true, "threads": 3}));
        let sessions = json!({"host": "secret", "sessions": [{"agent": "claude", "state": "idle",
            "hooks": "active", "title": "secret", "cwd": "/secret", "prompt": "secret",
            "transcriptPath": "/secret/a.jsonl", "paneId": "%1"}]});
        let text = json!(reported_sessions(&sessions)).to_string();
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("\"transcript\":true"), "{text}");
    }

    #[test]
    fn a_missing_socket() {
        let found = socket_findings(Path::new("/nonexistent/s.sock"), Err("x".into()));
        assert_eq!(problems(&found), 1);
        let text = render(&found);
        assert!(text.starts_with("PROBLEM  no socket at /nonexistent/s.sock\n         -> start"));
    }
}
