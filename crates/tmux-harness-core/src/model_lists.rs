//! The models an agent offers, found by asking the agent's own CLI.
//!
//! `GET /v1/agents` lists them (see `docs/design.md`); an agent entry's
//! `models` in the config file wins over everything here.
//!
//! | Agent | Source | Ids |
//! |---|---|---|
//! | Claude Code | the `initialize` control request (`stream-json`), per entry command | `opus`, `claude-opus-5-5` |
//! | Codex | `codex debug models` (the catalog; entries shown in the picker) | `gpt-6.3-astra` |
//! | OpenCode | `opencode models` | `provider/model` |
//! | Antigravity | `agy models` | `gemini-4-neon-high` |
//!
//! Running a CLI costs a process (OpenCode's takes seconds), so the daemon
//! loads the lists once at startup ([`prefetch`]) and answers from its cache:
//! a list older than ten minutes (six hours for Antigravity, a minute when it
//! failed or was empty) is still served, and refreshed in the background.
//! Nothing runs while nobody asks.
//!
//! Claude Code also tells which model it starts with ([`applied`]).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use claude_codes::{ClaudeOutput, ControlResponsePayload};
use serde_json::Value;

use crate::activity::agy_effort;
use crate::config::{ModelOption, default_dir};
use crate::default_model::{self, Said};
use crate::model::AgentKind;
use crate::tmux::{valid_effort, valid_model};

/// How long a list is kept.
pub const TTL: Duration = Duration::from_secs(600);
/// The same for Antigravity: `agy models` starts every MCP server that agy is configured
/// with, seconds of CPU for a list that hardly changes.
const AGY_TTL: Duration = Duration::from_secs(6 * 3600);
/// How long a failed or empty answer is kept before the CLI is asked again.
pub const RETRY: Duration = Duration::from_secs(60);

/// The models of `codex debug models`: the entries the picker shows
/// (`visibility` is `list`), best first (`priority`). The catalog is large
/// (instructions and so on); only three fields are read.
pub fn parse_codex(json: &str) -> Vec<ModelOption> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    let mut rows: Vec<(i64, ModelOption)> = root
        .get("models")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|m| m.get("visibility").and_then(Value::as_str) == Some("list"))
        .filter_map(|m| {
            let id = m.get("slug")?.as_str()?.to_string();
            let label = m
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let priority = m
                .get("priority")
                .and_then(Value::as_i64)
                .unwrap_or(i64::MAX);
            let efforts = words(m.get("supported_reasoning_levels"), "effort");
            let model = ModelOption {
                efforts,
                ..ModelOption::new(&id, &label)
            };
            Some((priority, model))
        })
        .collect();
    rows.sort_by_key(|(priority, _)| *priority);
    clean(rows.into_iter().map(|(_, m)| m))
}

/// The output of `opencode models`: one `provider/model` per line.
pub fn parse_opencode(text: &str) -> Vec<ModelOption> {
    clean(
        text.lines()
            .map(str::trim)
            .filter(|l| l.contains('/') && !l.contains(char::is_whitespace))
            .map(|id| ModelOption::new(id, "")),
    )
}

/// The output of `agy models`: `id<TAB>label` per line, after a progress
/// line that has no tab.
pub fn parse_agy(text: &str) -> Vec<ModelOption> {
    let mut models = clean(text.lines().filter_map(|l| {
        let (id, label) = l.split_once('\t')?;
        Some(ModelOption::new(id.trim(), label.trim()))
    }));
    // It lists a model once for each effort
    let family = |id: &str| {
        let effort = agy_effort(id)?;
        Some((
            id[..id.len() - effort.len()].to_string(),
            effort.to_string(),
        ))
    };
    let all: Vec<_> = models.iter().filter_map(|m| family(&m.id)).collect();
    for m in &mut models {
        let Some((name, _)) = family(&m.id) else {
            continue;
        };
        m.efforts = all
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, e)| e.clone())
            .collect();
        m.efforts.sort_by_key(|e| effort_rank(e));
    }
    models
}

/// Where an effort stands among the known ones; words not known come last.
pub fn effort_rank(effort: &str) -> usize {
    const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];
    let at = ORDER.iter().position(|e| *e == effort);
    at.unwrap_or(ORDER.len())
}

/// The plain words of a list, or those in `field` of its entries.
fn words(list: Option<&Value>, field: &str) -> Vec<String> {
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.as_str().or_else(|| e.get(field)?.as_str()))
        .filter(|e| valid_effort(e))
        .map(str::to_string)
        .collect()
}

/// Drops ids a launch command or `/model` could not carry, and repeats.
fn clean(models: impl Iterator<Item = ModelOption>) -> Vec<ModelOption> {
    let mut seen = std::collections::HashSet::new();
    models
        .filter(|m| valid_model(&m.id) && seen.insert(m.id.clone()))
        .map(|mut m| {
            if m.label.is_empty() {
                m.label = m.id.clone();
            }
            m
        })
        .collect()
}

type Parser = fn(&str) -> Vec<ModelOption>;

/// The command line that lists the models of `kind`, and its parser.
fn source(kind: AgentKind) -> Option<(&'static [&'static str], Parser)> {
    match kind {
        AgentKind::Codex => Some((&["codex", "debug", "models"], parse_codex)),
        AgentKind::Opencode => Some((&["opencode", "models"], parse_opencode)),
        AgentKind::Agy => Some((&["agy", "models"], parse_agy)),
        AgentKind::Claude => None,
    }
}

fn run(argv: &[&str]) -> Option<String> {
    let out = crate::scope::command(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whom to ask: the kind, and for Claude Code the command that starts it and
/// its configuration directory, since both choose the account.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub kind: AgentKind,
    pub command: String,
    /// As the entry gives it; `None` leaves it to the CLI.
    pub config_dir: Option<PathBuf>,
}

impl Key {
    /// The other CLIs list the same whatever the entry's command is.
    fn shared(&self) -> Self {
        let own = self.kind == AgentKind::Claude;
        Self {
            kind: self.kind,
            command: self.command.trim().repeat(own.into()),
            config_dir: self.config_dir.clone().filter(|_| own),
        }
    }
}

/// The answers of Claude Code.
#[derive(Debug, Default, PartialEq)]
struct Answers {
    /// To `initialize`.
    models: Value,
    /// To `get_settings`: the model it starts with, and the name the settings
    /// have for it. The rest of that answer can hold credentials.
    applied: Option<(String, Option<String>)>,
}

/// Asks Claude Code for the rows of its `/model` picker, over the handshake
/// the Agent SDK opens a session with (`supportedModels()` there), and for the
/// model it would use: no prompt is sent and no session kept. Hooks and MCP
/// servers stay off; they would make it take seconds, and a hook would report
/// a session that is none.
///
/// `--settings` replaces the one a wrapper may give, and with it the model
/// that names. Only a CLI without `--safe-mode` is asked that way, and not
/// believed about its model.
fn ask_claude(key: &Key) -> Option<Answers> {
    match ask_claude_with(key, &["--safe-mode"]) {
        Err(Refused) => {
            let hooks_off = ["--settings", r#"{"disableAllHooks":true}"#];
            let answers = ask_claude_with(key, &hooks_off).ok()??;
            Some(Answers {
                applied: None,
                ..answers
            })
        }
        Ok(answers) => answers,
    }
}

/// It ended without an answer, as with an option it does not know.
struct Refused;

fn ask_claude_with(key: &Key, quiet: &[&str]) -> Result<Option<Answers>, Refused> {
    const LIMIT: Duration = Duration::from_secs(20);
    /// For the second answer once the first is there.
    const MORE: Duration = Duration::from_secs(3);
    const REQUESTS: [(&str, &str); 2] = [("models", "initialize"), ("settings", "get_settings")];
    let requests: String = REQUESTS
        .iter()
        .map(|(id, subtype)| {
            let request = serde_json::json!({
                "type": "control_request", "request_id": id, "request": { "subtype": subtype },
            });
            format!("{request}\n")
        })
        .collect();
    // `command` is a shell command line, as for a new window.
    let script = format!("{} \"$@\"", key.command);
    let mut command = Command::new("sh");
    if let Some(dir) = &key.config_dir {
        command.env("CLAUDE_CONFIG_DIR", dir);
    }
    let child = command
        .args(["-c", &script, "sh"])
        .args(["--print", "--verbose", "--no-session-persistence"])
        .args(["--input-format", "stream-json"])
        .args(["--output-format", "stream-json"])
        .arg("--strict-mcp-config")
        .args(quiet)
        .current_dir(std::env::temp_dir())
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn();
    let Ok(mut child) = child else {
        return Ok(None);
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Ok(None);
    };
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let lines = BufReader::new(stdout).lines().map_while(Result::ok);
        for answer in lines.filter_map(|line| answered(&line)) {
            if send.send(answer).is_err() {
                break;
            }
        }
    });
    // One that refuses its options may be gone before it reads
    let _ = stdin.write_all(requests.as_bytes());
    let mut answers = None;
    let mut settings = None;
    let start = Instant::now();
    let mut limit = LIMIT;
    let result = loop {
        if answers.is_some() && settings.is_some() {
            break Ok(());
        }
        match receive.recv_timeout(limit.saturating_sub(start.elapsed())) {
            Ok((id, answer)) if id == "settings" => settings = Some(answer),
            Ok((_, answer)) => {
                answers = answer;
                limit = start.elapsed() + MORE;
                if answers.is_none() {
                    break Ok(());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break Ok(()),
            Err(_) if answers.is_none() => break Err(Refused),
            Err(_) => break Ok(()),
        }
    };
    // It ends by itself when its input closes; the group also covers wrappers.
    drop(stdin);
    end_group(&mut child, Duration::from_secs(2));
    result?;
    Ok(answers.map(|models| Answers {
        models,
        applied: settings.flatten().as_ref().and_then(applied_model),
    }))
}

/// The model in the answer to `get_settings`, and what the settings call it.
fn applied_model(settings: &Value) -> Option<(String, Option<String>)> {
    let model = settings["applied"]["model"].as_str()?;
    let alias = settings["effective"]["model"].as_str();
    (!model.is_empty()).then(|| (model.to_string(), alias.map(str::to_string)))
}

/// Ends a child that leads a process group, and the group: asked first, killed
/// when it is still there after `grace`.
fn end_group(child: &mut Child, grace: Duration) {
    let group = -(child.id() as libc::pid_t);
    // SAFETY: plain system calls. The child is not reaped before `wait`, so its id,
    // which is the group's, belongs to no other process.
    unsafe { libc::kill(group, libc::SIGTERM) };
    let deadline = Instant::now() + grace;
    while ended(child) == Some(false) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

/// Whether the child has ended, without reaping it.
fn ended(child: &Child) -> Option<bool> {
    // SAFETY: `info` is a valid place for the answer; all zeroes is a valid value of it.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        let done = libc::waitid(libc::P_PID, child.id() as libc::id_t, &mut info, flags);
        (done == 0).then(|| info.si_pid() != 0)
    }
}

/// The request a line of the CLI answers, and its answer; `None` for any other
/// line, an answer of `None` for a request it refuses.
fn answered(line: &str) -> Option<(String, Option<Value>)> {
    match serde_json::from_str(line).ok()? {
        ClaudeOutput::ControlResponse(answer) => Some(match answer.response {
            ControlResponsePayload::Success {
                request_id,
                response,
            } => (request_id, response),
            ControlResponsePayload::Error { request_id, .. } => (request_id, None),
        }),
        _ => None,
    }
}

/// The models in the answer to [`ask_claude`]. The row `default` is left out:
/// clients offer that themselves, as no `--model` at all.
fn parse_claude(answer: &Value) -> Vec<ModelOption> {
    let text = |m: &Value, field: &str| m[field].as_str().unwrap_or_default().to_string();
    clean(
        answer["models"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| ModelOption {
                resolved: Some(text(m, "resolvedModel")).filter(|r| !r.is_empty()),
                efforts: words(m.get("supportedEffortLevels"), ""),
                ..ModelOption::new(&text(m, "value"), &text(m, "displayName"))
            })
            .filter(|m| m.id != "default"),
    )
}

/// How long this answer is kept.
fn ttl(kind: AgentKind, models: &[ModelOption]) -> Duration {
    match kind {
        _ if models.is_empty() => RETRY,
        AgentKind::Agy => AGY_TTL,
        _ => TTL,
    }
}

/// Lists kept per [`Key`], with the time they stop being valid.
#[derive(Default)]
pub struct Cache {
    lists: Mutex<HashMap<Key, (Instant, Vec<ModelOption>)>>,
    /// Those whose CLI runs right now, so a second caller does not start it again.
    loading: Mutex<HashSet<Key>>,
    /// Signalled when a load ends.
    loaded: Condvar,
}

/// What [`Cache::peek`] found.
#[derive(Debug, PartialEq)]
pub enum Cached {
    Fresh(Vec<ModelOption>),
    /// Past its time: still the best answer there is, while a refresh runs.
    Stale(Vec<ModelOption>),
    Missing,
}

impl Cache {
    /// The cached list of `kind`, without loading anything.
    pub fn peek(&self, key: &Key, now: Instant) -> Cached {
        let lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        match lists.get(key) {
            Some((until, models)) if now < *until => Cached::Fresh(models.clone()),
            Some((_, models)) => Cached::Stale(models.clone()),
            None => Cached::Missing,
        }
    }

    /// Runs `load` and stores its answer, unless a load of `kind` already runs.
    /// Returns whether it ran.
    pub fn load(&self, key: &Key, load: impl FnOnce() -> Vec<ModelOption>) -> bool {
        if !self
            .loading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone())
        {
            return false;
        }
        let models = load();
        let ttl = ttl(key.kind, &models);
        self.lists
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), (Instant::now() + ttl, models));
        self.loading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
        self.loaded.notify_all();
        true
    }

    /// Waits while a load of `kind` runs (one started by [`prefetch`], say).
    pub fn wait_loaded(&self, key: &Key) {
        let mut loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        while loading.contains(key) {
            loading = self.loaded.wait(loading).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The cached list of `kind`, else `load()`'s, which is then cached.
    pub fn get(
        &self,
        key: &Key,
        now: Instant,
        load: impl FnOnce() -> Vec<ModelOption>,
    ) -> Vec<ModelOption> {
        let mut lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((until, models)) = lists.get(key)
            && now < *until
        {
            return models.clone();
        }
        let models = load();
        let ttl = ttl(key.kind, &models);
        lists.insert(key.clone(), (now + ttl, models.clone()));
        models
    }
}

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

/// The model Claude Code starts with when it is told none.
#[derive(Clone, Debug, PartialEq)]
pub struct Applied {
    pub model: String,
    /// What the settings call it, such as `opus`.
    pub alias: Option<String>,
    /// What the user's settings said before it was asked.
    said: Said,
}

fn all_applied() -> &'static Mutex<HashMap<Key, Applied>> {
    static APPLIED: OnceLock<Mutex<HashMap<Key, Applied>>> = OnceLock::new();
    APPLIED.get_or_init(Mutex::default)
}

/// What Claude Code said about its own model when it was asked for its list.
/// `None` until it answered, and once the user's settings name another model:
/// then it is asked again in the background.
pub fn applied(key: &Key) -> Option<Applied> {
    let key = key.shared();
    let applied = all_applied()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned();
    let current = applied.as_ref().is_none_or(|a| a.said == said(&key));
    if !current || matches!(cache().peek(&key, Instant::now()), Cached::Stale(_)) {
        std::thread::spawn(move || load(&key));
    }
    applied.filter(|_| current)
}

fn said(key: &Key) -> Said {
    let usual = || (key.command == "claude").then(|| default_dir(key.kind))?;
    default_model::claude_settings(key.config_dir.clone().or_else(usual).as_deref())
}

/// Asks the CLI now and caches the answer (blocking while it runs).
fn load(key: &Key) {
    cache().load(key, || {
        if let Some((argv, parse)) = source(key.kind) {
            return run(argv).map(|out| parse(&out)).unwrap_or_default();
        }
        let said = said(key);
        let answers = ask_claude(key).unwrap_or_default();
        let mut all = all_applied().lock().unwrap_or_else(|e| e.into_inner());
        match answers.applied {
            Some((model, alias)) => {
                let applied = Applied { model, alias, said };
                all.insert(key.clone(), applied);
            }
            None => {
                all.remove(key);
            }
        }
        parse_claude(&answers.models)
    });
}

/// Loads the lists of these agents in the background, in
/// parallel: the daemon calls it at startup so the first `GET /v1/agents`
/// needs no CLI.
pub fn prefetch(agents: Vec<Key>) {
    std::thread::spawn(move || discovered_all(&agents));
}

/// The models that the CLI of this agent lists, from the cache; empty when it
/// is missing or fails. A stale list is returned as it is and refreshed in the
/// background; only a list never loaded is waited for (all of one request load
/// in parallel, see [`discovered_all`]).
pub fn discovered(key: &Key) -> Vec<ModelOption> {
    let key = key.shared();
    match cache().peek(&key, Instant::now()) {
        Cached::Fresh(models) => models,
        Cached::Stale(models) => {
            std::thread::spawn(move || load(&key));
            models
        }
        Cached::Missing => {
            load(&key);
            cache().wait_loaded(&key);
            match cache().peek(&key, Instant::now()) {
                Cached::Fresh(m) | Cached::Stale(m) => m,
                Cached::Missing => Vec::new(),
            }
        }
    }
}

/// Loads the lists of `agents` that were never loaded, in parallel, so that a
/// following [`discovered`] for each answers at once.
pub fn discovered_all(agents: &[Key]) {
    let missing: HashSet<Key> = agents
        .iter()
        .map(Key::shared)
        .filter(|k| cache().peek(k, Instant::now()) == Cached::Missing)
        .collect();
    std::thread::scope(|s| {
        for key in &missing {
            s.spawn(move || {
                load(key);
                cache().wait_loaded(key);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(kind: AgentKind, command: &str) -> Key {
        let key = Key {
            kind,
            command: command.into(),
            config_dir: None,
        };
        key.shared()
    }

    fn ids(models: &[ModelOption]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
    }

    #[test]
    fn a_cli_that_ignores_the_signal_is_killed() {
        let start = |script: &str| {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]).stdout(Stdio::piped());
            let mut child = cmd.process_group(0).spawn().unwrap();
            let mut line = String::new();
            let out = child.stdout.take().unwrap();
            BufReader::new(out).read_line(&mut line).unwrap();
            child
        };
        let began = Instant::now();
        let mut deaf = start("trap '' TERM; echo ready; while :; do sleep 1; done");
        end_group(&mut deaf, Duration::from_millis(200));
        assert!(began.elapsed() < Duration::from_secs(10));
        // One that listens does not use up the grace
        let began = Instant::now();
        end_group(&mut start("echo ready; sleep 60"), Duration::from_secs(30));
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn codex_catalog_lists_the_picker_models_by_priority() {
        // Shape of `codex debug models` (codex-cli 0.177), trimmed to the
        // fields that matter plus noise that must be ignored.
        let json = r#"{"models":[
          {"slug":"gpt-6.2-astra","display_name":"GPT-6.2-Astra","visibility":"list","priority":2,"base_instructions":"..."},
          {"slug":"gpt-6.3-astra","display_name":"GPT-6.3-Astra","visibility":"list","priority":1,"supported_reasoning_levels":[]},
          {"slug":"gpt-reserve","display_name":"GPT-Reserve","visibility":"hide","priority":4},
          {"slug":"gpt-6.1-terra","visibility":"list","priority":5},
          {"slug":"bad model","display_name":"x","visibility":"list","priority":6}
        ]}"#;
        let models = parse_codex(json);
        assert_eq!(
            ids(&models),
            ["gpt-6.3-astra", "gpt-6.2-astra", "gpt-6.1-terra"]
        );
        assert_eq!(models[0].label, "GPT-6.3-Astra");
        // no display name: the id labels itself
        assert_eq!(models[2].label, "gpt-6.1-terra");
        assert!(parse_codex("not json").is_empty());
        assert!(parse_codex("{}").is_empty());
    }

    #[test]
    fn efforts_come_from_each_catalog() {
        let codex = parse_codex(
            r#"{"models":[{"slug":"a","visibility":"list","priority":1,
                "supported_reasoning_levels":[{"effort":"low"},{"effort":"xhigh"}]}]}"#,
        );
        assert_eq!(codex[0].efforts, ["low", "xhigh"]);
        let claude = parse_claude(&serde_json::json!({"models": [
            {"value": "opus", "resolvedModel": "claude-opus-9",
             "supportedEffortLevels": ["low", "max"]},
            {"value": "haiku", "supportedEffortLevels": null},
        ]}));
        assert_eq!(claude[0].resolved.as_deref(), Some("claude-opus-9"));
        assert_eq!(claude[0].efforts, ["low", "max"]);
        assert!(claude[1].efforts.is_empty());
        let agy = parse_agy("g-neon-high\tH\ng-neon-low\tL\ng-orchestrator\tO\ng-carbon-low\tC\n");
        assert_eq!(agy[0].efforts, ["low", "high"]);
        assert_eq!(agy[1].efforts, ["low", "high"]);
        assert!(agy[2].efforts.is_empty());
        assert_eq!(agy[3].efforts, ["low"]);
    }

    #[test]
    fn opencode_lists_provider_slash_model() {
        let text = "opencode/big-pickle\nopencode/deepseek-v4.1-flash-free\n\
                    subscriptions/qwen3.8-27b\nopenrouter/anthropic/claude-sonnet-4.5\n\
                    Fetching...\nopencode/big-pickle\n\n";
        let models = parse_opencode(text);
        assert_eq!(
            ids(&models),
            [
                "opencode/big-pickle",
                "opencode/deepseek-v4.1-flash-free",
                "subscriptions/qwen3.8-27b",
                "openrouter/anthropic/claude-sonnet-4.5"
            ]
        );
        assert_eq!(models[0].label, "opencode/big-pickle");
    }

    #[test]
    fn agy_lists_id_tab_label() {
        let text = "Fetching available models...\n\
                    gemini-4-neon-high\tGemini Neon (High)\n\
                    claude-opus-5-5-low\tClaude Opus 5.5 (Low)\n";
        let models = parse_agy(text);
        assert_eq!(ids(&models), ["gemini-4-neon-high", "claude-opus-5-5-low"]);
        assert_eq!(models[1].label, "Claude Opus 5.5 (Low)");
        assert!(parse_agy("").is_empty());
    }

    #[test]
    fn lists_are_cached_and_failures_retried_sooner() {
        let cache = Cache::default();
        let t0 = Instant::now();
        let one = || vec![ModelOption::new("a", "A")];
        assert_eq!(cache.get(&key(AgentKind::Codex, ""), t0, one).len(), 1);
        // within the TTL the loader is not asked again
        let later = t0 + TTL - Duration::from_secs(1);
        let got = cache.get(&key(AgentKind::Codex, ""), later, || panic!("cached"));
        assert_eq!(ids(&got), ["a"]);
        // after it, it is
        let after = t0 + TTL + Duration::from_secs(1);
        assert!(
            cache
                .get(&key(AgentKind::Codex, ""), after, Vec::new)
                .is_empty()
        );
        // an empty answer is retried after a minute, not ten
        let soon = after + RETRY + Duration::from_secs(1);
        assert_eq!(cache.get(&key(AgentKind::Codex, ""), soon, one).len(), 1);
        // kinds are independent
        assert!(
            cache
                .get(&key(AgentKind::Agy, ""), soon, Vec::new)
                .is_empty()
        );
    }

    #[test]
    fn the_list_of_agy_is_kept_longer() {
        let cache = Cache::default();
        let agy = key(AgentKind::Agy, "");
        assert!(cache.load(&agy, || vec![ModelOption::new("a", "A")]));
        let at = |after| cache.peek(&agy, Instant::now() + after);
        let minute = Duration::from_secs(60);
        assert!(matches!(at(AGY_TTL - minute), Cached::Fresh(_)));
        assert!(matches!(at(AGY_TTL + minute), Cached::Stale(_)));
        // One that failed is asked again as soon as any other
        assert!(cache.load(&agy, Vec::new));
        assert!(matches!(at(RETRY + minute), Cached::Stale(_)));
    }

    #[test]
    fn a_stale_list_is_served_while_one_load_runs() {
        let cache = Cache::default();
        let one = || vec![ModelOption::new("a", "A")];
        assert_eq!(
            cache.peek(&key(AgentKind::Codex, ""), Instant::now()),
            Cached::Missing
        );
        assert!(cache.load(&key(AgentKind::Codex, ""), one));
        assert!(
            matches!(cache.peek(&key(AgentKind::Codex, ""), Instant::now()), Cached::Fresh(m) if m.len() == 1)
        );
        let later = Instant::now() + TTL + Duration::from_secs(1);
        assert!(
            matches!(cache.peek(&key(AgentKind::Codex, ""), later), Cached::Stale(m) if m.len() == 1)
        );
        // A second load while one runs is skipped
        cache
            .loading
            .lock()
            .unwrap()
            .insert(key(AgentKind::Agy, ""));
        assert!(!cache.load(&key(AgentKind::Agy, ""), || panic!("runs once")));
    }

    #[test]
    fn claude_lists_the_rows_of_its_picker() {
        let answer = r#"{"type":"control_response","response":{"subtype":"success",
            "request_id":"models","response":{"models":[
            {"value":"default","displayName":"Default (recommended)"},
            {"value":"opus","displayName":"Opus 5.6"},
            {"value":"claude-opus-5-5","displayName":"Opus 5.5"},
            {"value":"-x","displayName":"No flag"}]}}}"#;
        let models = parse_claude(&answered(&answer.replace('\n', "")).unwrap().1.unwrap());
        assert_eq!(ids(&models), ["opus", "claude-opus-5-5"]);
        assert_eq!(models[0].label, "Opus 5.6");
        assert!(parse_claude(&Value::Null).is_empty());
        for line in [
            "nonsense",
            r#"{"type":"control_response"}"#,
            r#"{"type":"control_response","response":{"subtype":"error","request_id":"models","error":"no"}}"#,
        ] {
            assert_eq!(answered(line).and_then(|a| a.1), None, "{line}");
        }
    }

    #[test]
    fn claude_is_asked_through_its_own_command() {
        let dir = std::env::temp_dir().join(format!("ask-claude-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("wrapper");
        // Answers only requests on stdin, after some other line, and stays
        // around like a CLI that waits for a prompt.
        std::fs::write(
            &script,
            r#"for a in "$@"; do case "$OLD $a" in "yes --safe-mode") exit 1 ;; esac; done
read -r request
case "$request" in *initialize*) ;; *) exit 1 ;; esac
echo '{"type":"system"}'
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"models\",\"response\":{\"models\":[{\"value\":\"$ACCOUNT\"}]}}}"
read -r request
case "$request" in *get_settings*) ;; *) exit 1 ;; esac
echo "{\"type\":\"control_response\",\"response\":{\"subtype\":\"success\",\"request_id\":\"settings\",\"response\":{\"effective\":{\"model\":\"opus\",\"env\":{\"TOKEN\":\"t\"}},\"sources\":[],\"applied\":{\"model\":\"$CLAUDE_CONFIG_DIR\",\"effort\":\"high\"}}}}"
sleep 60
"#,
        )
        .unwrap();
        let start = Instant::now();
        let ask = |env: &str| {
            ask_claude(&Key {
                kind: AgentKind::Claude,
                command: format!("ACCOUNT=work {env} sh {}", script.display()),
                config_dir: Some("/its/dir".into()),
            })
        };
        let answers = ask("").unwrap();
        assert_eq!(ids(&parse_claude(&answers.models)), ["work"]);
        assert_eq!(
            answers.applied,
            Some(("/its/dir".into(), Some("opus".into())))
        );
        // One that has no safe mode lists its models too; the model it names
        // may not be the one a wrapper sets
        let answers = ask("OLD=yes").unwrap();
        assert_eq!(ids(&parse_claude(&answers.models)), ["work"]);
        assert_eq!(answers.applied, None);
        assert!(start.elapsed() < Duration::from_secs(10));
        assert_eq!(ask_claude(&key(AgentKind::Claude, "false")), None);
        // One list per command for Claude, one per kind for the others
        assert_ne!(
            key(AgentKind::Claude, "claude"),
            key(AgentKind::Claude, "claude-work")
        );
        assert_eq!(key(AgentKind::Codex, "a"), key(AgentKind::Codex, "b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
