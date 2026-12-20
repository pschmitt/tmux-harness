//! Slash command and skill completion for the composer
//! (`GET /v1/sessions/{id}/complete?kind=command`).
//!
//! Every agent has its own sources (see "Prompt completion" in
//! docs/design.md): fixed lists of built-in commands, skill directories
//! (`SKILL.md` with a frontmatter), command files and plugin directories.
//! The scan reads files from disk only, never an agent's server, and is cached
//! per agent, working directory and configuration directory; the cache is
//! checked against the mtimes of everything the last scan read, at most every
//! few seconds.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tmux_harness_core::model::AgentKind;

/// How long a cached scan is trusted without looking at the mtimes again.
const RECHECK: Duration = Duration::from_secs(5);
/// Cached scans kept (agent x directory combinations).
const CACHE_ENTRIES: usize = 16;
const DESCRIPTION_MAX: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommandEntry {
    /// What the list shows after the `/`: `compact`, `plugin:skill`.
    pub name: String,
    pub description: String,
    /// `skill`, `command` or `builtin`.
    pub kind: &'static str,
    /// The text the agent understands (`/compact`, `$skill` for Codex).
    pub insert: String,
}

/// Where a scan looks: the places an agent's configuration lives.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Env {
    pub home: PathBuf,
    pub cwd: PathBuf,
    /// Claude's configuration directory (`CLAUDE_CONFIG_DIR`, as the
    /// session's transcript path shows it) or Codex's home; the default under
    /// `home` when `None`.
    pub config_dir: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, else `home/.config`.
    pub xdg_config: PathBuf,
}

impl Env {
    /// The environment of a session: its working directory and, from the
    /// transcript path, the configuration directory the agent runs with
    /// (Claude Work keeps its own).
    pub fn for_session(agent: AgentKind, cwd: &str, transcript: &str) -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
        let xdg_config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Self {
            config_dir: config_dir_from_transcript(agent, transcript),
            cwd: PathBuf::from(cwd),
            home,
            xdg_config,
        }
    }

    fn claude_dir(&self) -> PathBuf {
        self.config_dir
            .clone()
            .unwrap_or_else(|| self.home.join(".claude"))
    }

    fn codex_home(&self) -> PathBuf {
        self.config_dir
            .clone()
            .unwrap_or_else(|| self.home.join(".codex"))
    }

    /// The working directory and its parents up to the repository root (the
    /// directory with a `.git`), or up to the home directory.
    fn project_dirs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for dir in self.cwd.ancestors() {
            if dir.as_os_str().is_empty() || dir == self.home || dir == Path::new("/") {
                break;
            }
            out.push(dir.to_path_buf());
            if dir.join(".git").exists() {
                break;
            }
        }
        out
    }
}

/// `<config>/projects/<dir>/<id>.jsonl` (Claude) and
/// `<home>/sessions/Y/M/D/rollout-*.jsonl` (Codex) name the directory the
/// agent was started with, without reading its environment.
fn config_dir_from_transcript(agent: AgentKind, transcript: &str) -> Option<PathBuf> {
    if transcript.is_empty() {
        return None;
    }
    let path = Path::new(transcript);
    match agent {
        AgentKind::Claude => path
            .ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == "projects"))
            .and_then(Path::parent)
            .map(Path::to_path_buf),
        AgentKind::Codex => path
            .ancestors()
            .find(|a| a.file_name().is_some_and(|n| n == "sessions"))
            .and_then(Path::parent)
            .map(Path::to_path_buf),
        _ => None,
    }
}

type Stamp = (PathBuf, Option<SystemTime>);

/// The result of a scan with the mtimes it depends on.
struct Scan {
    entries: Vec<CommandEntry>,
    stamps: Vec<Stamp>,
}

impl Scan {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            stamps: Vec::new(),
        }
    }

    fn stamp(&mut self, path: &Path) {
        let mtime = fs::metadata(path).and_then(|m| m.modified()).ok();
        self.stamps.push((path.to_path_buf(), mtime));
    }

    fn push(&mut self, entry: CommandEntry) {
        self.entries.push(entry);
    }

    fn current(&self) -> bool {
        self.stamps
            .iter()
            .all(|(path, then)| fs::metadata(path).and_then(|m| m.modified()).ok() == *then)
    }

    /// The first entry with the same `insert` text wins (project before user
    /// before plugins before the built-ins). Codex's `$review` skill and its
    /// `/review` command are different things and both stay.
    fn dedup(mut self) -> Self {
        let mut seen = HashSet::new();
        self.entries.retain(|e| seen.insert(e.insert.clone()));
        self
    }
}

struct CacheItem {
    scan: Arc<Scan>,
    checked: Instant,
}

type Cache = Mutex<HashMap<(AgentKind, Env), CacheItem>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The commands and skills `query` matches for the agent of `env`, best
/// first. Uses the cached scan while its sources are unchanged.
pub fn complete(agent: AgentKind, env: &Env, query: &str, limit: usize) -> Vec<CommandEntry> {
    let scan = cached_scan(agent, env);
    filter(&scan.entries, query, limit)
}

fn cached_scan(agent: AgentKind, env: &Env) -> Arc<Scan> {
    let key = (agent, env.clone());
    {
        let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = guard.get_mut(&key) {
            if item.checked.elapsed() < RECHECK {
                return item.scan.clone();
            }
            if item.scan.current() {
                item.checked = Instant::now();
                return item.scan.clone();
            }
        }
    }
    let scan = Arc::new(scan(agent, env));
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= CACHE_ENTRIES
        && !guard.contains_key(&key)
        && let Some(oldest) = guard
            .iter()
            .min_by_key(|(_, v)| v.checked)
            .map(|(k, _)| k.clone())
    {
        guard.remove(&oldest);
    }
    guard.insert(
        key,
        CacheItem {
            scan: scan.clone(),
            checked: Instant::now(),
        },
    );
    scan
}

/// Reads every source of the agent (uncached).
fn scan(agent: AgentKind, env: &Env) -> Scan {
    let mut out = Scan::new();
    match agent {
        AgentKind::Claude => claude(env, &mut out),
        AgentKind::Codex => codex(env, &mut out),
        AgentKind::Opencode => opencode(env, &mut out),
        AgentKind::Agy => agy(env, &mut out),
    }
    out.dedup()
}

fn filter(entries: &[CommandEntry], query: &str, limit: usize) -> Vec<CommandEntry> {
    let q = query
        .trim()
        .trim_start_matches(['/', '$'])
        .to_ascii_lowercase();
    let mut hits: Vec<(u8, &CommandEntry)> = entries
        .iter()
        .filter_map(|e| {
            let name = e.name.to_ascii_lowercase();
            let tier = if q.is_empty() || name.starts_with(&q) {
                0
            } else if name.split([':', '-', '_']).any(|w| w.starts_with(&q)) {
                1
            } else if name.contains(&q) {
                2
            } else if e.description.to_ascii_lowercase().contains(&q) {
                3
            } else {
                return None;
            };
            Some((tier, e))
        })
        .collect();
    hits.sort_by_key(|(tier, _)| *tier);
    hits.into_iter()
        .take(limit)
        .map(|(_, e)| e.clone())
        .collect()
}

// ---------------------------------------------------------------------------
// Claude Code and Claude Work

const CLAUDE_BUILTINS: &[(&str, &str)] = &[
    ("add-dir", "Add a working directory"),
    ("agents", "Manage subagents"),
    ("clear", "Clear the conversation history"),
    ("compact", "Summarize the conversation to free context"),
    ("config", "Open the settings"),
    ("context", "Show the context usage"),
    ("copy", "Copy the last response"),
    ("cost", "Show the token usage and cost"),
    ("doctor", "Check the installation"),
    ("effort", "Set the reasoning effort"),
    ("export", "Export the conversation"),
    ("fast", "Toggle fast mode"),
    ("help", "Show help and the commands"),
    ("hooks", "Manage hooks"),
    ("ide", "Manage the IDE integration"),
    ("init", "Create a CLAUDE.md for the project"),
    ("login", "Sign in"),
    ("logout", "Sign out"),
    ("loop", "Run a prompt on an interval"),
    ("mcp", "Manage MCP servers"),
    ("memory", "Edit the memory files"),
    ("model", "Switch the model"),
    ("permissions", "Manage the tool permissions"),
    ("plan", "Enter plan mode"),
    ("plugin", "Manage plugins"),
    ("pr-comments", "Show the comments of a pull request"),
    ("rename", "Rename the conversation"),
    ("resume", "Resume a conversation"),
    ("review", "Review a pull request"),
    ("rewind", "Rewind the conversation or the code"),
    (
        "security-review",
        "Review the pending changes for security issues",
    ),
    ("skills", "List the skills"),
    ("status", "Show the status"),
    ("statusline", "Set up the status line"),
    ("theme", "Change the theme"),
    ("usage", "Show the plan usage limits"),
    ("vim", "Toggle the vim editing mode"),
];

fn claude(env: &Env, out: &mut Scan) {
    let flavor = Flavor::slash();
    // Project, then user.
    for dir in env.project_dirs() {
        let base = dir.join(".claude");
        scan_skills(&base.join("skills"), None, &flavor, out);
        scan_command_files(&base.join("commands"), None, true, out);
    }
    let cfg = env.claude_dir();
    scan_skills(&cfg.join("skills"), None, &flavor, out);
    scan_command_files(&cfg.join("commands"), None, true, out);
    // Plugins: installed_plugins.json names every install path.
    let installed = cfg.join("plugins").join("installed_plugins.json");
    out.stamp(&installed);
    if let Some(json) = fs::read_to_string(&installed)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        && let Some(plugins) = json.get("plugins").and_then(|p| p.as_object())
    {
        for (key, installs) in plugins {
            let plugin = key.split('@').next().unwrap_or(key);
            let Some(list) = installs.as_array() else {
                continue;
            };
            for install in list {
                let Some(path) = install.get("installPath").and_then(|p| p.as_str()) else {
                    continue;
                };
                let path = Path::new(path);
                scan_skills(&path.join("skills"), Some(plugin), &flavor, out);
                scan_command_files(&path.join("commands"), Some(plugin), true, out);
            }
        }
    }
    builtins(CLAUDE_BUILTINS, out);
}

// ---------------------------------------------------------------------------
// Codex

/// Codex's slash commands (`/help` in the TUI lists them; the table follows
/// 0.179 and may lag behind newer versions).
const CODEX_BUILTINS: &[(&str, &str)] = &[
    ("agent", "Switch the active agent thread"),
    ("apps", "Manage apps"),
    ("clear", "Clear the terminal and start a new chat"),
    ("compact", "Summarize the conversation to free context"),
    ("copy", "Copy the last response"),
    ("diff", "Show the git diff, untracked files included"),
    ("exit", "Exit Codex"),
    ("fast", "Toggle fast mode"),
    ("feedback", "Send feedback to the maintainers"),
    ("fork", "Fork the conversation"),
    ("init", "Create an AGENTS.md with instructions for Codex"),
    ("logout", "Sign out"),
    ("mcp", "List the MCP tools"),
    ("mention", "Mention a file"),
    ("model", "Choose the model and reasoning effort"),
    ("new", "Start a new chat"),
    ("permissions", "Choose what Codex may do without asking"),
    ("plan", "Switch to plan mode"),
    ("ps", "List the background terminals"),
    ("quit", "Exit Codex"),
    ("rename", "Rename the conversation"),
    ("resume", "Resume a saved chat"),
    ("review", "Review the changes"),
    ("skills", "Use skills to improve how Codex performs tasks"),
    ("status", "Show the session configuration and token usage"),
    ("statusline", "Configure the status line"),
    ("stop", "Stop the background terminals"),
];

fn codex(env: &Env, out: &mut Scan) {
    // Codex runs skills as `$name`; the app lists them with a `/`.
    let skill = Flavor { prefix: "$" };
    for dir in env.project_dirs() {
        scan_skills(&dir.join(".agents").join("skills"), None, &skill, out);
        scan_skills(&dir.join(".codex").join("skills"), None, &skill, out);
    }
    let home = env.codex_home();
    scan_skills(&home.join("skills"), None, &skill, out);
    // The system skills Codex installs itself.
    scan_skills(&home.join("skills").join(".system"), None, &skill, out);
    scan_skills(&env.home.join(".agents").join("skills"), None, &skill, out);
    scan_skills(Path::new("/etc/codex/skills"), None, &skill, out);
    // Custom prompts: `$CODEX_HOME/prompts/name.md` is `/prompts:name`.
    scan_command_files(&home.join("prompts"), Some("prompts"), false, out);
    builtins(CODEX_BUILTINS, out);
}

// ---------------------------------------------------------------------------
// OpenCode

const OPENCODE_BUILTINS: &[(&str, &str)] = &[
    ("compact", "Compact the session"),
    ("connect", "Add a provider"),
    ("details", "Toggle the tool details"),
    ("editor", "Compose in the external editor"),
    ("exit", "Exit OpenCode"),
    ("export", "Export the conversation to Markdown"),
    ("help", "Show the help"),
    ("init", "Create or update AGENTS.md"),
    ("models", "List the models"),
    ("new", "Start a new session"),
    ("redo", "Redo an undone message"),
    ("sessions", "List and switch sessions"),
    ("share", "Share the session"),
    ("themes", "List the themes"),
    ("thinking", "Toggle the reasoning blocks"),
    ("undo", "Undo the last message"),
    ("unshare", "Stop sharing the session"),
];

fn opencode(env: &Env, out: &mut Scan) {
    let global = env.xdg_config.join("opencode");
    let mut roots: Vec<PathBuf> = env
        .project_dirs()
        .into_iter()
        .map(|d| d.join(".opencode"))
        .collect();
    roots.push(global.clone());
    for root in &roots {
        // `command` and `commands` both occur in the wild.
        for dir in ["command", "commands"] {
            scan_command_files(&root.join(dir), None, true, out);
        }
    }
    // `command` entries of the JSON configs: only that key is read.
    let mut configs: Vec<PathBuf> = env
        .project_dirs()
        .into_iter()
        .map(|d| d.join("opencode.json"))
        .collect();
    configs.push(global.join("opencode.json"));
    for file in configs {
        out.stamp(&file);
        let Some(json) = fs::read_to_string(&file)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        else {
            continue;
        };
        if let Some(commands) = json.get("command").and_then(|c| c.as_object()) {
            for (name, def) in commands {
                let description = def
                    .get("description")
                    .and_then(|d| d.as_str())
                    .unwrap_or_default();
                out.push(CommandEntry {
                    name: name.clone(),
                    description: tidy(description),
                    kind: "command",
                    insert: format!("/{name}"),
                });
            }
        }
    }
    // Skills are not slash commands in OpenCode: the agent loads them with
    // its skill tool, so choosing one inserts a sentence that asks for it.
    let ask = Flavor {
        prefix: "Use the skill ",
    };
    for root in &roots {
        scan_skills(&root.join("skills"), None, &ask, out);
    }
    for dir in env.project_dirs() {
        scan_skills(&dir.join(".claude").join("skills"), None, &ask, out);
        scan_skills(&dir.join(".agents").join("skills"), None, &ask, out);
    }
    scan_skills(&env.home.join(".claude").join("skills"), None, &ask, out);
    scan_skills(&env.home.join(".agents").join("skills"), None, &ask, out);
    builtins(OPENCODE_BUILTINS, out);
}

// ---------------------------------------------------------------------------
// Antigravity (agy)

/// Antigravity's slash commands, from its changelog (`agy changelog`) and
/// its `/help`.
const AGY_BUILTINS: &[(&str, &str)] = &[
    ("add-dir", "Add a directory to the workspace"),
    ("agents", "Manage the agents"),
    ("artifact", "Show the artifacts of the conversation"),
    ("browser", "Control the browser"),
    ("btw", "Ask a side question"),
    ("changelog", "Show the release notes"),
    ("compact", "Compact the conversation"),
    ("config", "Open the settings"),
    ("context", "Show the context usage"),
    ("copy", "Copy the last response"),
    ("credentials", "Manage the cloud credentials"),
    ("detach", "Detach from the session, the turn keeps running"),
    ("diff", "Show the diff of the changes"),
    ("effort", "Set the reasoning effort"),
    ("fork", "Fork the conversation"),
    ("goal", "Set a goal for the agent"),
    ("help", "Show the help"),
    ("hooks", "Manage hooks"),
    ("keybindings", "Edit the key bindings"),
    ("login", "Sign in"),
    ("logout", "Sign out"),
    ("mcp", "Manage MCP servers"),
    ("model", "Switch the model"),
    ("new", "Start a new conversation"),
    ("permissions", "Manage the tool permissions"),
    ("plan", "Plan before making changes"),
    ("plugin", "Manage plugins"),
    ("projects", "Switch the project"),
    ("quota", "Show the quota"),
    (
        "remote-control",
        "Create a remote connection for the session",
    ),
    ("rename", "Rename the conversation"),
    ("resume", "Resume a conversation"),
    ("rewind", "Rewind the conversation"),
    ("settings", "Open the settings"),
    ("skills", "List the skills"),
    ("swarm", "Run a swarm of agents"),
    ("tasks", "Show the background tasks"),
    ("teamwork", "Run a team of agents"),
    ("theme", "Change the theme"),
    ("thinking", "Toggle the reasoning blocks"),
    ("usage", "Show the usage"),
];

fn agy(env: &Env, out: &mut Scan) {
    let flavor = Flavor::slash();
    let gemini = env.home.join(".gemini");
    // Workspace customization roots: `.agents`, `.agent`, `_agents`, `_agent`.
    for dir in env.project_dirs() {
        for root in [".agents", ".agent", "_agents", "_agent"] {
            let base = dir.join(root);
            scan_skills(&base.join("skills"), None, &flavor, out);
            // Legacy workflows are still slash commands.
            scan_command_files(&base.join("workflows"), None, true, out);
        }
    }
    let config = gemini.join("config");
    let cli = gemini.join("antigravity-cli");
    scan_skills(&config.join("skills"), None, &flavor, out);
    scan_skills(&gemini.join("skills"), None, &flavor, out);
    scan_skills(&cli.join("skills"), None, &flavor, out);
    scan_skills(&env.home.join(".agents").join("skills"), None, &flavor, out);
    for dir in ["global_workflows", "workflows"] {
        scan_command_files(&config.join(dir), None, true, out);
    }
    // Plugins: `plugins/<name>/skills/<skill>/SKILL.md`, shown as
    // `<plugin>:<skill>`; the built-in ones ship in the CLI's data directory.
    for plugins in [
        config.join("plugins"),
        cli.join("plugins"),
        cli.join("builtin").join("plugins"),
    ] {
        out.stamp(&plugins);
        let Ok(rd) = fs::read_dir(&plugins) else {
            continue;
        };
        let mut names: Vec<_> = rd.flatten().collect();
        names.sort_by_key(|e| e.file_name());
        for plugin in names {
            let name = plugin.file_name().to_string_lossy().into_owned();
            scan_skills(&plugin.path().join("skills"), Some(&name), &flavor, out);
        }
    }
    builtins(AGY_BUILTINS, out);
    // The skills the CLI ships with come last: user skills win a name.
    scan_skills(&cli.join("builtin").join("skills"), None, &flavor, out);
}

// ---------------------------------------------------------------------------
// Shared scanners

/// How an entry's `insert` text is made.
struct Flavor {
    prefix: &'static str,
}

impl Flavor {
    fn slash() -> Self {
        Self { prefix: "/" }
    }

    /// The text for an entry named `name`. A prefix that ends in a space is a
    /// sentence (OpenCode's skills), not a sigil.
    fn insert(&self, name: &str) -> String {
        if self.prefix.ends_with(' ') {
            format!("{}`{name}`: ", self.prefix)
        } else {
            format!("{}{name}", self.prefix)
        }
    }
}

fn builtins(table: &[(&str, &str)], out: &mut Scan) {
    for (name, description) in table {
        out.push(CommandEntry {
            name: (*name).to_string(),
            description: (*description).to_string(),
            kind: "builtin",
            insert: format!("/{name}"),
        });
    }
}

/// `dir/<skill>/SKILL.md` for every skill; follows symlinks (Nix and
/// Home Manager link skills in). `plugin` prefixes the names.
fn scan_skills(dir: &Path, plugin: Option<&str>, flavor: &Flavor, out: &mut Scan) {
    out.stamp(dir);
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<_> = rd.flatten().collect();
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let path = child.path();
        let file = path.join("SKILL.md");
        let Ok(text) = fs::read_to_string(&file) else {
            continue;
        };
        out.stamp(&file);
        let meta = frontmatter(&text);
        if meta.hidden {
            continue;
        }
        let dirname = child.file_name().to_string_lossy().into_owned();
        let base = meta.name.unwrap_or(dirname);
        let name = qualified(plugin, &base);
        out.push(CommandEntry {
            description: tidy(&meta.description.unwrap_or_else(|| first_line(&text))),
            kind: "skill",
            insert: flavor.insert(&name),
            name,
        });
    }
}

/// `dir/**/*.md` as commands named after the relative path (`a/b.md` is
/// `a:b`). `recursive` descends into subdirectories (three levels).
fn scan_command_files(dir: &Path, plugin: Option<&str>, recursive: bool, out: &mut Scan) {
    fn walk(
        root: &Path,
        dir: &Path,
        depth: u8,
        recursive: bool,
        plugin: Option<&str>,
        out: &mut Scan,
    ) {
        out.stamp(dir);
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(|e| e.file_name());
        for child in children {
            let path = child.path();
            if path.is_dir() {
                if recursive && depth < 3 {
                    walk(root, &path, depth + 1, recursive, plugin, out);
                }
                continue;
            }
            if path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            out.stamp(&path);
            let meta = frontmatter(&text);
            if meta.hidden {
                continue;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).with_extension("");
            let base = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(":");
            let name = qualified(plugin, &base);
            out.push(CommandEntry {
                description: tidy(&meta.description.unwrap_or_else(|| first_line(&text))),
                kind: "command",
                insert: format!("/{name}"),
                name,
            });
        }
    }
    walk(dir, dir, 0, recursive, plugin, out);
}

fn qualified(plugin: Option<&str>, name: &str) -> String {
    match plugin {
        Some(p) if !name.starts_with(&format!("{p}:")) => format!("{p}:{name}"),
        _ => name.to_string(),
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Meta {
    name: Option<String>,
    description: Option<String>,
    /// `user-invocable: false`: the agent uses it, the user cannot type it.
    hidden: bool,
}

/// The `name`, `description` and `user-invocable` keys of a `---` frontmatter
/// (plain, quoted and `>`/`|` block scalars; nothing else is understood).
fn frontmatter(text: &str) -> Meta {
    let mut meta = Meta::default();
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return meta;
    }
    let block: Vec<&str> = lines.take_while(|l| l.trim() != "---").collect();
    let mut i = 0;
    while i < block.len() {
        let line = block[i];
        i += 1;
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let parsed = if value.starts_with(['>', '|']) {
            let mut parts = Vec::new();
            while i < block.len() && (block[i].starts_with([' ', '\t']) || block[i].is_empty()) {
                parts.push(block[i].trim());
                i += 1;
            }
            parts.join(" ")
        } else {
            let unquoted = value
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
                .unwrap_or(value);
            unquoted.to_string()
        };
        match key.trim() {
            "name" if !parsed.is_empty() => meta.name = Some(parsed),
            "description" if !parsed.is_empty() => meta.description = Some(parsed),
            "user-invocable" | "user_invocable" => meta.hidden = parsed == "false",
            _ => {}
        }
    }
    meta
}

/// The first line that is neither frontmatter nor a heading marker only.
fn first_line(text: &str) -> String {
    let mut lines = text.lines().peekable();
    if lines.peek().map(|l| l.trim()) == Some("---") {
        lines.next();
        for l in lines.by_ref() {
            if l.trim() == "---" {
                break;
            }
        }
    }
    lines
        .map(|l| l.trim().trim_start_matches('#').trim())
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .to_string()
}

/// One line, at most [`DESCRIPTION_MAX`] characters.
fn tidy(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= DESCRIPTION_MAX {
        return flat;
    }
    let cut: String = flat.chars().take(DESCRIPTION_MAX - 1).collect();
    format!("{}\u{2026}", cut.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn skill(root: &Path, name: &str, description: &str) {
        write(
            &root.join(name).join("SKILL.md"),
            &format!("---\nname: {name}\ndescription: {description}\n---\n\n# Body\n"),
        );
    }

    fn env(home: &TempDir, cwd: &Path) -> Env {
        Env {
            home: home.path().to_path_buf(),
            cwd: cwd.to_path_buf(),
            config_dir: None,
            xdg_config: home.path().join(".config"),
        }
    }

    fn names(entries: &[CommandEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn find<'a>(entries: &'a [CommandEntry], name: &str) -> &'a CommandEntry {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} missing in {:?}", names(entries)))
    }

    #[test]
    fn frontmatter_reads_plain_quoted_and_block_values() {
        let m = frontmatter("---\nname: x\ndescription: >-\n  one\n  two\nother: 1\n---\nbody");
        assert_eq!(m.name.as_deref(), Some("x"));
        assert_eq!(m.description.as_deref(), Some("one two"));
        let m = frontmatter("---\ndescription: \"Quoted: yes\"\nuser-invocable: false\n---\n");
        assert_eq!(m.description.as_deref(), Some("Quoted: yes"));
        assert!(m.hidden);
        assert_eq!(frontmatter("no frontmatter"), Meta::default());
    }

    #[test]
    fn claude_sources_project_user_plugin_builtin() {
        let home = TempDir::new().unwrap();
        let repo = home.path().join("code/app");
        let cwd = repo.join("sub");
        fs::create_dir_all(repo.join(".git")).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        let cfg = home.path().join(".config/claude-work");
        skill(&cfg.join("skills"), "userskill", "From the user dir");
        skill(&repo.join(".claude/skills"), "projskill", "Project one");
        write(
            &repo.join(".claude/commands/team/deploy.md"),
            "---\ndescription: Deploy it\n---\nrun",
        );
        write(&cfg.join("commands/plain.md"), "# Plain\n\nDoes a thing\n");
        let plugin = home.path().join("plug/1.0");
        skill(&plugin.join("skills"), "pskill", "From a plugin");
        write(&plugin.join("commands/pcmd.md"), "Plugin command");
        write(
            &cfg.join("plugins/installed_plugins.json"),
            &format!(
                r#"{{"version":2,"plugins":{{"myplug@market":[{{"installPath":"{}"}}]}}}}"#,
                plugin.display()
            ),
        );
        let mut e = env(&home, &cwd);
        e.config_dir = Some(cfg);
        let all = scan(AgentKind::Claude, &e).entries;
        assert_eq!(find(&all, "projskill").insert, "/projskill");
        assert_eq!(find(&all, "projskill").kind, "skill");
        assert_eq!(find(&all, "userskill").description, "From the user dir");
        assert_eq!(find(&all, "team:deploy").kind, "command");
        assert_eq!(find(&all, "team:deploy").description, "Deploy it");
        assert_eq!(find(&all, "plain").description, "Plain");
        assert_eq!(find(&all, "myplug:pskill").insert, "/myplug:pskill");
        assert_eq!(find(&all, "myplug:pcmd").kind, "command");
        assert_eq!(find(&all, "compact").kind, "builtin");
        // The project's skill comes before the built-ins.
        let pos = |n: &str| all.iter().position(|x| x.name == n).unwrap();
        assert!(pos("projskill") < pos("userskill"));
        assert!(pos("userskill") < pos("compact"));
    }

    #[test]
    fn claude_default_dir_is_dot_claude() {
        let home = TempDir::new().unwrap();
        skill(&home.path().join(".claude/skills"), "mine", "d");
        let all = scan(AgentKind::Claude, &env(&home, home.path())).entries;
        assert_eq!(find(&all, "mine").insert, "/mine");
    }

    #[test]
    fn config_dir_follows_the_transcript_path() {
        let claude = "/h/.config/claude-work/projects/-x-y/abc.jsonl";
        assert_eq!(
            config_dir_from_transcript(AgentKind::Claude, claude),
            Some(PathBuf::from("/h/.config/claude-work"))
        );
        let codex = "/h/.codex/sessions/2026/12/20/rollout-1-abc.jsonl";
        assert_eq!(
            config_dir_from_transcript(AgentKind::Codex, codex),
            Some(PathBuf::from("/h/.codex"))
        );
        assert_eq!(config_dir_from_transcript(AgentKind::Claude, ""), None);
        assert_eq!(config_dir_from_transcript(AgentKind::Agy, claude), None);
    }

    #[test]
    fn codex_skills_insert_a_dollar_and_prompts_a_prefixed_slash() {
        let home = TempDir::new().unwrap();
        let repo = home.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let codex = home.path().join(".codex");
        skill(&codex.join("skills"), "sk", "A skill");
        skill(&codex.join("skills/.system"), "sys", "System skill");
        skill(&home.path().join(".agents/skills"), "shared", "Cross tool");
        skill(&repo.join(".agents/skills"), "local", "Repo skill");
        write(
            &codex.join("prompts/fixit.md"),
            "---\ndescription: Fix it\n---\nx",
        );
        let all = scan(AgentKind::Codex, &env(&home, &repo)).entries;
        for (name, desc) in [
            ("sk", "A skill"),
            ("sys", "System skill"),
            ("shared", "Cross tool"),
            ("local", "Repo skill"),
        ] {
            let e = find(&all, name);
            assert_eq!(e.insert, format!("${name}"));
            assert_eq!(e.kind, "skill");
            assert_eq!(e.description, desc);
        }
        let p = find(&all, "prompts:fixit");
        assert_eq!(p.insert, "/prompts:fixit");
        assert_eq!(p.kind, "command");
        assert_eq!(find(&all, "review").insert, "/review");
    }

    #[test]
    fn opencode_commands_from_files_and_config() {
        let home = TempDir::new().unwrap();
        let repo = home.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let oc = home.path().join(".config/opencode");
        write(
            &oc.join("command/test.md"),
            "---\ndescription: Run tests\n---\nrun",
        );
        write(&repo.join(".opencode/commands/lint.md"), "Lint it");
        write(
            &oc.join("opencode.json"),
            r#"{"provider":{"x":{"apiKey":"SECRET"}},"command":{"ship":{"template":"t","description":"Ship it"}}}"#,
        );
        skill(&oc.join("skills"), "docs", "Docs skill");
        let all = scan(AgentKind::Opencode, &env(&home, &repo)).entries;
        assert_eq!(find(&all, "test").description, "Run tests");
        assert_eq!(find(&all, "lint").insert, "/lint");
        assert_eq!(find(&all, "ship").description, "Ship it");
        let s = find(&all, "docs");
        assert_eq!(s.kind, "skill");
        assert!(s.insert.contains("docs"), "{}", s.insert);
        assert!(!all.iter().any(|e| e.description.contains("SECRET")));
        assert_eq!(find(&all, "undo").kind, "builtin");
    }

    #[test]
    fn agy_skills_workflows_plugins_and_builtins() {
        let home = TempDir::new().unwrap();
        let repo = home.path().join("repo");
        fs::create_dir_all(repo.join(".git")).unwrap();
        let g = home.path().join(".gemini");
        skill(&g.join("config/skills"), "cfgskill", "Config skill");
        skill(&g.join("skills"), "gemskill", "Gemini skill");
        skill(&home.path().join(".agents/skills"), "shared", "Shared");
        skill(&repo.join(".agents/skills"), "proj", "Project");
        skill(&repo.join("_agent/skills"), "under", "Underscore root");
        write(
            &g.join("config/workflows/wf.md"),
            "---\ndescription: A workflow\n---\n",
        );
        skill(
            &g.join("antigravity-cli/builtin/skills"),
            "run-workflow",
            "Built-in",
        );
        skill(
            &g.join("antigravity-cli/plugins/sw/skills"),
            "boost",
            "Plugin skill",
        );
        let all = scan(AgentKind::Agy, &env(&home, &repo)).entries;
        for n in [
            "cfgskill",
            "gemskill",
            "shared",
            "proj",
            "under",
            "run-workflow",
        ] {
            let e = find(&all, n);
            assert_eq!(e.kind, "skill");
            assert_eq!(e.insert, format!("/{n}"));
        }
        assert_eq!(find(&all, "wf").kind, "command");
        assert_eq!(find(&all, "sw:boost").insert, "/sw:boost");
        assert_eq!(find(&all, "compact").kind, "builtin");
    }

    #[test]
    fn a_codex_skill_and_a_command_of_one_name_both_stay() {
        let home = TempDir::new().unwrap();
        skill(&home.path().join(".codex/skills"), "review", "My review");
        let all = scan(AgentKind::Codex, &env(&home, home.path())).entries;
        let hits: Vec<_> = all.iter().filter(|e| e.name == "review").collect();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].insert, "$review");
        assert_eq!(hits[1].insert, "/review");
    }

    #[test]
    fn user_skill_wins_over_builtin_name() {
        let home = TempDir::new().unwrap();
        skill(&home.path().join(".claude/skills"), "compact", "Mine");
        let all = scan(AgentKind::Claude, &env(&home, home.path())).entries;
        let hits: Vec<_> = all.iter().filter(|e| e.name == "compact").collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, "skill");
    }

    #[test]
    fn filter_ranks_prefix_before_substring_before_description() {
        let home = TempDir::new().unwrap();
        skill(&home.path().join(".claude/skills"), "xcompactor", "d");
        skill(
            &home.path().join(".claude/skills"),
            "other",
            "makes things compact",
        );
        let all = scan(AgentKind::Claude, &env(&home, home.path())).entries;
        let hits = filter(&all, "/compact", 10);
        assert_eq!(names(&hits), ["compact", "xcompactor", "other"]);
        assert!(filter(&all, "zzzz", 10).is_empty());
        assert_eq!(filter(&all, "", 5).len(), 5);
        assert_eq!(filter(&all, "$comp", 10)[0].name, "compact");
    }

    #[test]
    fn the_cache_follows_the_sources() {
        let home = TempDir::new().unwrap();
        let skills = home.path().join(".claude/skills");
        skill(&skills, "first", "d");
        let e = env(&home, home.path());
        let a = cached_scan(AgentKind::Claude, &e);
        assert!(a.entries.iter().any(|x| x.name == "first"));
        // Within the recheck window the same scan comes back.
        assert!(Arc::ptr_eq(&a, &cached_scan(AgentKind::Claude, &e)));
        // A new skill changes the directory's mtime; checked once the window
        // is over (forced here by ageing the entry).
        std::thread::sleep(Duration::from_millis(20));
        skill(&skills, "second", "d");
        {
            let mut g = cache().lock().unwrap();
            g.get_mut(&(AgentKind::Claude, e.clone())).unwrap().checked =
                Instant::now() - RECHECK - Duration::from_secs(1);
        }
        let b = cached_scan(AgentKind::Claude, &e);
        assert!(b.entries.iter().any(|x| x.name == "second"));
    }
}
