//! The config file, `~/.config/tmux-harness/config.toml`: `[[agents]]`
//! entries that say how to recognise an agent variant and how clients draw
//! it, and `[[hosts]]` entries for the other machines `tmux-harness pick`
//! lists. The daemon and `pick` read the same file; built-in entries cover the
//! known agents, so the file is optional.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::model::{AgentKind, AgentLook};
use crate::model_lists::Key;
use crate::tmux::valid_model;

/// A model a client can offer for an agent: `models = [{ id = "opus" }]`.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelOption {
    /// What `--model` and `/model` take.
    pub id: String,
    /// Shown to the user; the id when empty.
    pub label: String,
    /// The id that sessions report when `id` is an alias.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved: Option<String>,
    /// The reasoning efforts it can be told to use, the least first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub efforts: Vec<String>,
}

impl ModelOption {
    pub fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            ..Default::default()
        }
    }
}

/// The models offered for a kind of agent whose entry lists none and whose
/// CLI could not be asked (see [`crate::model_lists`]): Claude Code's aliases.
pub fn builtin_models(kind: AgentKind) -> Vec<ModelOption> {
    match kind {
        AgentKind::Claude => vec![
            ModelOption::new("opus", "Opus"),
            ModelOption::new("sonnet", "Sonnet"),
            ModelOption::new("haiku", "Haiku"),
        ],
        _ => Vec::new(),
    }
}

/// Where a usage number comes from, besides the built-in sources:
/// `{ homeassistant = "sensor.some_entity" }`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct UsageSource {
    /// The entity id whose state is the number (see [`HomeAssistantConfig`]).
    pub homeassistant: Option<String>,
}

/// The `usage` table of an `[[agents]]` entry: overrides of what the daemon
/// computes itself for `GET /v1/usage`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct UsageConfig {
    /// The usage pace, in percentage points.
    pub pace: Option<UsageSource>,
    /// The weekly usage, in percent.
    pub weekly: Option<UsageSource>,
}

impl UsageConfig {
    /// The Home Assistant entity of the pace, if configured.
    pub fn pace_entity(&self) -> Option<&str> {
        entity(self.pace.as_ref())
    }

    /// The Home Assistant entity of the weekly percent, if configured.
    pub fn weekly_entity(&self) -> Option<&str> {
        entity(self.weekly.as_ref())
    }

    fn merge(&mut self, other: UsageConfig) {
        self.pace = other.pace.or(self.pace.take());
        self.weekly = other.weekly.or(self.weekly.take());
    }
}

fn entity(s: Option<&UsageSource>) -> Option<&str> {
    s?.homeassistant
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
}

/// The `[homeassistant]` table: where entities for `usage` overrides are
/// read, over its REST API.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct HomeAssistantConfig {
    /// The base URL, `https://ha.example.com`.
    pub url: Option<String>,
    /// A file holding the base URL instead (for example a secret); read
    /// when needed. `url` wins when both are set.
    #[serde(alias = "url_file")]
    pub url_file: Option<PathBuf>,
    /// A file with a long-lived access token; read when needed, never
    /// logged.
    #[serde(alias = "token_file")]
    pub token_file: Option<PathBuf>,
}

impl HomeAssistantConfig {
    /// The URL (no trailing slash) and token file, when both are set.
    /// The URL comes from `url`, else from the first line of `url-file`.
    pub fn endpoint(&self) -> Option<(String, &Path)> {
        let from_file;
        let url = match (&self.url, &self.url_file) {
            (Some(url), _) => url.as_str(),
            (None, Some(file)) => {
                from_file = std::fs::read_to_string(file).ok()?;
                from_file.lines().next().unwrap_or_default()
            }
            (None, None) => return None,
        };
        let url = url.trim().trim_end_matches('/');
        (url.starts_with("http://") || url.starts_with("https://"))
            .then_some(())
            .and(self.token_file.as_deref())
            .map(|t| (url.to_string(), t))
    }
}

/// One `[[agents]]` entry. Every field but `id` is optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub struct AgentEntry {
    pub id: String,
    /// The built-in agent that picks the transcript parser: `claude`,
    /// `codex`, `agy` or `opencode`.
    pub kind: Option<String>,
    pub label: Option<String>,
    /// Process names (`comm`) that identify the agent in a pane. The daemon
    /// also detects an agent of this entry's `kind` by them.
    pub processes: Vec<String>,
    /// The value of the pane's `@agent` option that selects this entry.
    pub pane_agent: Option<String>,
    /// Match rule: every pattern must match one argument of the agent's
    /// command line (`*` is a wildcard).
    pub args: Vec<String>,
    /// Match rule: every variable of the agent process's environment must
    /// match its pattern (`*` is a wildcard).
    pub env: BTreeMap<String, String>,
    /// The command that starts the agent in a new window.
    pub command: Option<String>,
    /// Where the agent keeps its recorded conversations (Claude Code's
    /// configuration directory, `$CODEX_HOME`, the directories of Antigravity's
    /// and OpenCode's databases). Unset: the usual one, only for the plain
    /// entry of a kind.
    pub config_dir: Option<PathBuf>,
    /// A Nerd Font glyph.
    pub icon: Option<String>,
    /// `#rrggbb`.
    pub color: Option<String>,
    /// The models a client offers for this agent (`GET /v1/agents`); when
    /// empty, the agent's own list (see [`crate::model_lists`]).
    pub models: Vec<ModelOption>,
    /// The model it starts with when it is told none, for a command whose
    /// default cannot be found out (see [`crate::default_model`]).
    pub default_model: Option<String>,
    /// Overrides for the agent's usage numbers (`[agents.usage]`).
    pub usage: UsageConfig,
}

impl AgentEntry {
    /// An entry that only a pane option, arguments or the environment select.
    fn is_variant(&self) -> bool {
        self.pane_agent.is_some() || !self.args.is_empty() || !self.env.is_empty()
    }

    fn has_process_rules(&self) -> bool {
        !self.args.is_empty() || !self.env.is_empty()
    }

    fn fits_kind(&self, agent: &str) -> bool {
        self.kind.as_deref().is_none_or(|k| k == agent)
    }

    fn matches_process(&self, probe: &Probe) -> bool {
        self.args
            .iter()
            .all(|pat| probe.args.iter().any(|a| glob(pat, a)))
            && self
                .env
                .iter()
                .all(|(k, pat)| probe.env.get(k).is_some_and(|v| glob(pat, v)))
    }

    /// The look of a session that matched this entry.
    pub fn look(&self) -> AgentLook {
        AgentLook {
            agent_id: Some(self.id.clone()),
            label: self.label.clone(),
            icon: self.icon.clone(),
            color: self.color.clone().filter(|c| is_color(c)),
        }
    }

    /// The agent kind the daemon runs a launch of this entry as.
    pub fn agent_kind(&self) -> Option<AgentKind> {
        self.kind.as_deref().and_then(AgentKind::parse)
    }

    /// The command that launches this entry, when it can be launched: the
    /// configured one, else the kind's name for the plain entry of a kind.
    pub fn launch_command(&self) -> Option<String> {
        self.agent_kind()?;
        self.command
            .clone()
            .filter(|c| !c.trim().is_empty())
            .or_else(|| (self.id == self.kind.as_deref()?).then(|| self.id.clone()))
    }
}

/// What the daemon learns about an agent process, for the match rules.
#[derive(Clone, Debug, Default)]
pub struct Probe {
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl Probe {
    /// The command line and environment of `pid`; empty where they cannot be
    /// read.
    pub fn from_proc(pid: u32) -> Self {
        let split = |raw: Vec<u8>| -> Vec<String> {
            raw.split(|&b| b == 0)
                .filter(|s| !s.is_empty())
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .collect()
        };
        let args = std::fs::read(format!("/proc/{pid}/cmdline"))
            .map(split)
            .unwrap_or_default();
        let env = std::fs::read(format!("/proc/{pid}/environ"))
            .map(split)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|kv| {
                kv.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect();
        Self { args, env }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct File {
    agents: Vec<AgentEntry>,
    homeassistant: HomeAssistantConfig,
    osc: OscConfig,
    panels: PanelsConfig,
    quick: QuickConfig,
}

/// The `[quick]` table: conversations started aside (see `quick`).
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct QuickConfig {
    /// `false`: none can be started, and those there are like any other.
    pub enable: bool,
    /// The name of the tmux session they are in.
    pub tmux_session: String,
    /// Where their scratch folders are. Default:
    /// `$XDG_DATA_HOME/tmux-harness/quick`.
    pub directory: Option<PathBuf>,
    /// Seconds after which one that is finished closes; 0 never does.
    pub close_after: u64,
}

impl Default for QuickConfig {
    fn default() -> Self {
        Self {
            enable: true,
            tmux_session: "adhoc".into(),
            directory: None,
            close_after: 86_400,
        }
    }
}

/// The `[panels]` table: when the daemon closes the panels of agents, in
/// seconds; 0 never does.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct PanelsConfig {
    /// After the command ended with status 0 or the last step was done.
    pub close_finished_after: u64,
    /// After the command failed.
    pub close_failed_after: u64,
    /// After the last output of a command that still runs.
    pub close_quiet_after: u64,
}

impl Default for PanelsConfig {
    fn default() -> Self {
        Self {
            close_finished_after: 300,
            close_failed_after: 3600,
            close_quiet_after: 3600,
        }
    }
}

/// The `[osc]` table: the tap of agy's OSC 7501 status.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct OscConfig {
    /// Tap the output of agy panes with `pipe-pane -O` and read agy's OSC 7501 status
    /// (`tmux-harness osc-tap`). Default: `true`.
    pub tap: bool,
}

impl Default for OscConfig {
    fn default() -> Self {
        Self { tap: true }
    }
}

/// One `[[hosts]]` entry: another machine whose agent sessions `pick` lists
/// over ssh. Only `name` is required.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct HostEntry {
    /// Shown in the picker; also the name of the local tmux window.
    pub name: String,
    /// The ssh destination (`host`, `user@host`, an ssh config alias).
    /// Defaults to `name`.
    pub ssh: Option<String>,
    /// The remote daemon's socket (an absolute path on the remote host).
    /// Default: resolved on the remote side, `$XDG_RUNTIME_DIR` or
    /// `/run/user/UID`, then `tmux-harness/default.sock`.
    pub socket: Option<String>,
    /// How to run `tmux-harness` on the remote host (run by its shell).
    /// Default: `tmux-harness`.
    pub command: Option<String>,
    /// `false` leaves the host out. Default: `true`.
    pub enabled: Option<bool>,
    /// How `pick` enters a session of this host. Default: the `[pick]`
    /// setting, else `window`.
    pub enter: Option<Enter>,
}

/// How `pick` enters a session of another host.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Enter {
    /// Open or reuse the local `@HOST` window.
    #[default]
    Window,
    /// Ask the kitty the picker runs in to focus the window of the host;
    /// without a kitty client, the local window.
    Kitty,
}

/// The `[pick]` table: settings of the picker itself.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct PickConfig {
    /// The default `enter` of every host. Default: `window`.
    pub enter: Enter,
}

impl HostEntry {
    /// The ssh destination.
    pub fn destination(&self) -> &str {
        self.ssh
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.name)
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct HostsFile {
    hosts: Vec<HostEntry>,
    pick: PickConfig,
}

/// The enabled `[[hosts]]` of a config file's text, in file order. Entries
/// without a name, and names or destinations that an ssh command line would
/// take for an option, are an error.
pub fn hosts_from_toml(text: &str) -> Result<Vec<HostEntry>, String> {
    pick_and_hosts_from_toml(text).map(|(_, hosts)| hosts)
}

/// The `[pick]` table and the enabled `[[hosts]]` of a config file's text.
pub fn pick_and_hosts_from_toml(text: &str) -> Result<(PickConfig, Vec<HostEntry>), String> {
    let file: HostsFile = toml::from_str(text).map_err(|e| e.to_string())?;
    let mut out: Vec<HostEntry> = Vec::new();
    for h in file.hosts {
        if h.name.trim().is_empty() {
            return Err("a [[hosts]] entry has no name".into());
        }
        let bad =
            |s: &str| s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control());
        if bad(&h.name) || bad(h.destination()) {
            return Err(format!(
                "[[hosts]] {:?}: bad name or ssh destination",
                h.name
            ));
        }
        if h.enabled == Some(false) || out.iter().any(|o| o.name == h.name) {
            continue;
        }
        out.push(h);
    }
    Ok((file.pick, out))
}

/// The hosts of the default config file; a missing or broken file has none
/// (the second value is the reason for a broken one).
pub fn load_hosts() -> (Vec<HostEntry>, Option<String>) {
    let (_, hosts, warning) = load_pick_and_hosts();
    (hosts, warning)
}

/// Like [`load_hosts`], with the `[pick]` table too.
pub fn load_pick_and_hosts() -> (PickConfig, Vec<HostEntry>, Option<String>) {
    let Some(path) = AgentConfig::default_path() else {
        return (PickConfig::default(), Vec::new(), None);
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => match pick_and_hosts_from_toml(&text) {
            Ok((p, h)) => (p, h, None),
            Err(e) => (
                PickConfig::default(),
                Vec::new(),
                Some(format!("{}: {e}", path.display())),
            ),
        },
        Err(_) => (PickConfig::default(), Vec::new(), None),
    }
}

/// The agent entries: the built-in ones overlaid with the config file.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentConfig {
    entries: Vec<AgentEntry>,
    homeassistant: HomeAssistantConfig,
    osc: OscConfig,
    panels: PanelsConfig,
    quick: QuickConfig,
}

fn entry(id: &str, kind: &str, label: &str, icon: &str, color: Option<&str>) -> AgentEntry {
    AgentEntry {
        id: id.into(),
        kind: Some(kind.into()),
        label: Some(label.into()),
        processes: vec![kind.into()],
        icon: Some(icon.into()),
        color: color.map(Into::into),
        ..AgentEntry::default()
    }
}

fn builtin() -> Vec<AgentEntry> {
    let mut work = entry(
        "claude-work",
        "claude",
        "Claude Work",
        "\u{ec82}",
        Some("#af87ff"),
    );
    work.pane_agent = Some("claude-work".into());
    let mut auto = entry(
        "claude-auto",
        "claude",
        "Claude Auto",
        "\u{ec82}",
        Some("#005faf"),
    );
    auto.pane_agent = Some("claude-auto".into());
    vec![
        work,
        auto,
        entry("claude", "claude", "Claude", "\u{ec82}", Some("#f5a582")),
        entry("codex", "codex", "Codex", "\u{ec81}", Some("#48cdb9")),
        entry("agy", "agy", "Antigravity", "\u{f02ad}", Some("#8bb5ff")),
        entry("opencode", "opencode", "OpenCode", "\u{f06a9}", None),
    ]
}

/// `*` matches any run of characters (also none); the rest is literal.
pub fn glob(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let [first, rest @ ..] = parts.as_slice() else {
        return false;
    };
    let Some(mut at) = text.strip_prefix(first) else {
        return false;
    };
    let Some((last, middle)) = rest.split_last() else {
        return at.is_empty();
    };
    for part in middle {
        match at.find(part) {
            Some(i) => at = &at[i + part.len()..],
            None => return false,
        }
    }
    at.ends_with(last)
}

/// Whether `s` is `#rrggbb`.
pub fn is_color(s: &str) -> bool {
    s.strip_prefix('#')
        .is_some_and(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            entries: builtin(),
            homeassistant: HomeAssistantConfig::default(),
            osc: OscConfig::default(),
            panels: PanelsConfig::default(),
            quick: QuickConfig::default(),
        }
    }
}

impl AgentConfig {
    /// The built-in entries overlaid with the entries of a config file's
    /// text: an entry with a known `id` overrides the fields it sets, any
    /// other is added.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let quick = &file.quick;
        // tmux makes `_` of the last two in a session's name, and it would not be found again
        if quick.tmux_session.trim().is_empty()
            || quick.tmux_session.starts_with(['$', '=', '@', '%'])
            || quick.tmux_session.contains([':', '.'])
        {
            return Err(format!(
                "[quick] tmux-session: {:?} is no name for a tmux session",
                quick.tmux_session
            ));
        }
        let mut entries = builtin();
        for e in file.agents {
            if e.id.is_empty() {
                return Err("an [[agents]] entry has no id".into());
            }
            match entries.iter_mut().find(|o| o.id == e.id) {
                Some(o) => {
                    o.kind = e.kind.or(o.kind.take());
                    o.label = e.label.or(o.label.take());
                    o.pane_agent = e.pane_agent.or(o.pane_agent.take());
                    o.command = e.command.or(o.command.take());
                    o.config_dir = e.config_dir.or(o.config_dir.take());
                    o.default_model = e.default_model.or(o.default_model.take());
                    o.icon = e.icon.or(o.icon.take());
                    o.color = e.color.or(o.color.take());
                    if !e.processes.is_empty() {
                        o.processes = e.processes;
                    }
                    if !e.args.is_empty() {
                        o.args = e.args;
                    }
                    if !e.models.is_empty() {
                        o.models = e.models;
                    }
                    if !e.env.is_empty() {
                        o.env = e.env;
                    }
                    o.usage.merge(e.usage);
                }
                None => entries.push(e),
            }
        }
        Ok(Self {
            entries,
            homeassistant: file.homeassistant,
            osc: file.osc,
            panels: file.panels,
            quick: file.quick,
        })
    }

    /// `$TMUX_HARNESS_CONFIG`, else `$XDG_CONFIG_HOME` or `~/.config`, then
    /// `tmux-harness/config.toml`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(p) = std::env::var_os("TMUX_HARNESS_CONFIG").filter(|p| !p.is_empty()) {
            return Some(p.into());
        }
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))?;
        Some(base.join("tmux-harness").join("config.toml"))
    }

    /// Loads `path`. A missing file gives the defaults without a warning; a
    /// broken one gives the defaults and the reason.
    pub fn load_from(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_toml(&text) {
                Ok(config) => (config, None),
                Err(e) => (
                    Self::default(),
                    Some(format!(
                        "{}: {e}; using the built-in agents",
                        path.display()
                    )),
                ),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Self::default(), None),
            Err(e) => (
                Self::default(),
                Some(format!(
                    "{}: {e}; using the built-in agents",
                    path.display()
                )),
            ),
        }
    }

    /// Loads the default path; a missing or broken file gives the defaults.
    pub fn load() -> Self {
        Self::default_path()
            .map(|p| Self::load_from(&p).0)
            .unwrap_or_default()
    }

    pub fn entries(&self) -> &[AgentEntry] {
        &self.entries
    }

    /// The `[panels]` table.
    pub fn panels(&self) -> PanelsConfig {
        self.panels
    }

    /// The `[quick]` table.
    pub fn quick(&self) -> &QuickConfig {
        &self.quick
    }

    /// The `[osc]` table.
    pub fn osc(&self) -> OscConfig {
        self.osc
    }

    /// The `[homeassistant]` table.
    pub fn homeassistant(&self) -> &HomeAssistantConfig {
        &self.homeassistant
    }

    /// Whether some entry matches on the command line or the environment, so
    /// a [`Probe`] is worth reading.
    pub fn needs_probe(&self) -> bool {
        self.entries.iter().any(AgentEntry::has_process_rules)
    }

    /// The kind that an entry assigns to a process called `comm`, for
    /// processes the built-in rules do not know.
    pub fn kind_for_process(&self, comm: &str) -> Option<AgentKind> {
        self.entries
            .iter()
            .filter(|e| e.processes.iter().any(|p| p == comm))
            .find_map(AgentEntry::agent_kind)
    }

    /// The entry of an agent of kind `agent` (the name the daemon reports),
    /// by the first rule that matches:
    ///
    /// 1. the pane's `@agent` option equals an entry's `pane-agent`, else
    ///    its `id`;
    /// 2. an entry with `args` or `env` rules that all match `probe`, in
    ///    file order;
    /// 3. the entry whose `id` is the agent name;
    /// 4. an entry of that `kind` that is no variant;
    /// 5. an entry that lists `comm` (else the agent name) in `processes`.
    ///
    /// Entries of another `kind` never match, except by the agent name in 3.
    pub fn resolve(
        &self,
        agent: &str,
        comm: Option<&str>,
        pane_agent: Option<&str>,
        probe: Option<&Probe>,
    ) -> Option<&AgentEntry> {
        let fits = |e: &&AgentEntry| e.fits_kind(agent);
        let pane_agent = pane_agent.map(str::trim).filter(|v| !v.is_empty());
        let by_option = pane_agent.and_then(|v| {
            let mut candidates = self.entries.iter().filter(fits);
            candidates
                .clone()
                .find(|e| e.pane_agent.as_deref() == Some(v))
                .or_else(|| candidates.find(|e| e.id == v))
        });
        by_option
            .or_else(|| {
                let probe = probe?;
                self.entries
                    .iter()
                    .filter(fits)
                    .filter(|e| e.has_process_rules())
                    .find(|e| e.matches_process(probe))
            })
            .or_else(|| self.entries.iter().find(|e| e.id == agent))
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|e| e.kind.as_deref() == Some(agent) && !e.is_variant())
            })
            .or_else(|| {
                let name = comm.unwrap_or(agent);
                self.entries
                    .iter()
                    .filter(fits)
                    .find(|e| e.processes.iter().any(|p| p == name || p == agent))
            })
    }
}

// ---------------------------------------------------------------------------
// The daemon's live copy

/// The daemon's copy of the config and what it was loaded from.
struct Live {
    config: Arc<AgentConfig>,
    path: Option<PathBuf>,
    stamp: Option<(SystemTime, u64)>,
    loaded: bool,
}

/// A TOML text as a JSON value.
pub fn toml_value(text: &str) -> Result<serde_json::Value, String> {
    toml::from_str(text).map_err(|e| e.message().to_string())
}

fn live() -> &'static RwLock<Live> {
    static LIVE: std::sync::OnceLock<RwLock<Live>> = std::sync::OnceLock::new();
    LIVE.get_or_init(|| {
        RwLock::new(Live {
            config: Arc::new(AgentConfig::default()),
            path: None,
            stamp: None,
            // Forces the first `refresh` to load.
            loaded: false,
        })
    })
}

/// Serialises `refresh` calls so that two threads do not load twice.
fn refreshing() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

/// The current config. Until the first [`refresh`] it is the built-in one.
pub fn current() -> Arc<AgentConfig> {
    live()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .config
        .clone()
}

fn stamp_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// What [`refresh`] did.
#[derive(Debug, Default, PartialEq)]
pub struct Refresh {
    /// The config now differs from the one before.
    pub changed: bool,
    /// The file is broken (reported once per version of the file).
    pub warning: Option<String>,
}

/// Loads the config when the file's modification time or size changed since
/// the last call (one `stat`), or always with `force` (SIGHUP). A missing or
/// broken file gives the built-in agents.
pub fn refresh(force: bool) -> Refresh {
    let _guard = refreshing().lock().unwrap_or_else(|e| e.into_inner());
    let path = AgentConfig::default_path();
    let stamp = path.as_deref().and_then(stamp_of);
    {
        let l = live().read().unwrap_or_else(|e| e.into_inner());
        if !force && l.loaded && l.path == path && l.stamp == stamp {
            return Refresh::default();
        }
    }
    let (config, warning) = match &path {
        Some(p) => AgentConfig::load_from(p),
        None => (AgentConfig::default(), None),
    };
    let mut l = live().write().unwrap_or_else(|e| e.into_inner());
    let changed = *l.config != config;
    l.config = Arc::new(config);
    l.path = path;
    l.stamp = stamp;
    l.loaded = true;
    Refresh { changed, warning }
}

/// One configured agent, as `GET /v1/agents` lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    pub id: String,
    pub kind: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub command: String,
    /// The models to offer: the entry's, else those of its kind (built in or
    /// listed by its CLI).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelOption>,
    /// The model it starts with when it is told none: the id of one of
    /// `models`, or the full one of another; `None` when that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
}

impl AgentEntry {
    /// Where the agent keeps its conversations and settings: `config-dir`,
    /// else the usual place for the plain entry of a kind. OpenCode's settings
    /// are elsewhere.
    pub fn dir(&self) -> Option<PathBuf> {
        let kind = self.agent_kind()?;
        match &self.config_dir {
            Some(dir) => Some(expand_home(dir)),
            None if self.id == kind.as_str() => default_dir(kind),
            None => None,
        }
    }

    /// Whom to ask for the models of this entry.
    pub fn key(&self) -> Option<Key> {
        Some(Key {
            kind: self.agent_kind()?,
            command: self.launch_command()?,
            config_dir: self.config_dir.as_deref().map(expand_home),
        })
    }
}

/// `~/` in front stands for the home directory.
fn expand_home(dir: &Path) -> PathBuf {
    match (dir.strip_prefix("~"), std::env::var_os("HOME")) {
        (Ok(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => dir.to_owned(),
    }
}

pub(crate) fn default_dir(kind: AgentKind) -> Option<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    let home = var("HOME")?;
    Some(match kind {
        AgentKind::Claude => var("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
        AgentKind::Codex => var("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
        AgentKind::Agy => home.join(".gemini/antigravity-cli"),
        AgentKind::Opencode => var("XDG_DATA_HOME")
            .unwrap_or_else(|| home.join(".local/share"))
            .join("opencode"),
    })
}

impl AgentConfig {
    /// The agents a client can start: entries with a known `kind` and a
    /// command, in file order (built-ins first).
    pub fn launchable(&self) -> Vec<AgentInfo> {
        self.launchable_with(&|key| builtin_models(key.kind))
    }

    /// The agents a client can start whose CLIs are asked: those whose entry
    /// lists no models, and Claude Code for its default model.
    pub fn asked(&self) -> Vec<Key> {
        self.entries
            .iter()
            .filter(|e| {
                let claude = e.agent_kind() == Some(AgentKind::Claude);
                e.models.is_empty() || (claude && e.default_model.is_none())
            })
            .filter_map(AgentEntry::key)
            .collect()
    }

    /// [`launchable`](Self::launchable) with `fallback` naming the models of
    /// an entry that lists none.
    pub fn launchable_with(&self, fallback: &dyn Fn(&Key) -> Vec<ModelOption>) -> Vec<AgentInfo> {
        self.entries
            .iter()
            .filter_map(|e| {
                let kind = e.agent_kind()?;
                let command = e.launch_command()?;
                let models = if e.models.is_empty() {
                    fallback(&e.key()?)
                } else {
                    e.models
                        .iter()
                        .map(|m| ModelOption {
                            label: if m.label.is_empty() {
                                m.id.clone()
                            } else {
                                m.label.clone()
                            },
                            ..m.clone()
                        })
                        .filter(|m| !m.id.is_empty())
                        .collect()
                };
                Some(AgentInfo {
                    id: e.id.clone(),
                    kind: kind.as_str().to_string(),
                    label: e.label.clone().unwrap_or_else(|| e.id.clone()),
                    icon: e.icon.clone(),
                    color: e.color.clone().filter(|c| is_color(c)),
                    command,
                    models,
                    default_model: e.default_model.clone().filter(|m| valid_model(m)),
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panel_limits_have_defaults_and_can_be_turned_off() {
        let config = AgentConfig::from_toml("[panels]\nclose-quiet-after = 0\n").unwrap();
        assert_eq!(
            config.panels(),
            PanelsConfig {
                close_quiet_after: 0,
                ..PanelsConfig::default()
            }
        );
    }

    #[test]
    fn the_osc_tap_is_on_unless_the_config_says_no() {
        assert!(AgentConfig::default().osc().tap);
        assert!(AgentConfig::from_toml("[osc]\n").unwrap().osc().tap);
        assert!(
            !AgentConfig::from_toml("[osc]\ntap = false\n")
                .unwrap()
                .osc()
                .tap
        );
    }

    const FILE: &str = r##"
[[agents]]
id = "claude-work"
kind = "claude"
label = "Work"
pane-agent = "cw"
color = "#010203"
icon = "W"
command = "claude-w"
processes = ["claude"]

[[agents]]
id = "claude-env"
kind = "claude"
label = "By env"
env = { CLAUDE_CONFIG_DIR = "*/team-a" }
icon = "E"
command = "claude-e"

[[agents]]
id = "claude-args"
kind = "claude"
label = "By args"
args = ["--profile=*"]
icon = "A"

[[agents]]
id = "claude"
kind = "claude"
label = "Plain"
icon = "C"
processes = ["claude"]

[[agents]]
id = "gem"
kind = "codex"
label = "Gem"
processes = ["gemini-cli"]
command = "gem"

[[agents]]
id = "other"
label = "Other agent"
icon = "O"
processes = ["mimo", "aider"]
"##;

    fn label(
        c: &AgentConfig,
        agent: &str,
        comm: &str,
        opt: Option<&str>,
        p: Option<&Probe>,
    ) -> String {
        c.resolve(agent, Some(comm), opt, p)
            .and_then(|e| e.label.clone())
            .unwrap_or_default()
    }

    fn probe(args: &[&str], env: &[(&str, &str)]) -> Probe {
        Probe {
            args: args.iter().map(|s| s.to_string()).collect(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    #[test]
    fn globs() {
        assert!(glob("abc", "abc"));
        assert!(!glob("abc", "abcd"));
        assert!(glob("*work*", "/home/u/.claude-work/x"));
        assert!(glob("*/team-a", "/x/y/team-a"));
        assert!(!glob("*/team-a", "/x/y/team-ab"));
        assert!(glob("a*b*c", "a--b--c"));
        assert!(!glob("a*b*c", "a--c--b"));
        assert!(glob("*", ""));
        assert!(glob("--profile=*", "--profile=x"));
    }

    #[test]
    fn colours() {
        assert!(is_color("#af87ff"));
        assert!(!is_color("af87ff"));
        assert!(!is_color("#af87f"));
        assert!(!is_color("#zzzzzz"));
    }

    #[test]
    fn defaults_without_a_file() {
        let c = AgentConfig::default();
        assert_eq!(label(&c, "claude", "claude", None, None), "Claude");
        assert_eq!(
            label(&c, "claude", "claude", Some("claude-work"), None),
            "Claude Work"
        );
        assert_eq!(label(&c, "codex", "codex", None, None), "Codex");
        assert!(c.resolve("mystery", None, None, None).is_none());
        // only the plain entries can be launched without a command
        let ids: Vec<_> = c.launchable().into_iter().map(|a| a.id).collect();
        assert_eq!(ids, ["claude", "codex", "agy", "opencode"]);
    }

    #[test]
    fn precedence() {
        let c = AgentConfig::from_toml(FILE).unwrap();
        let env = probe(&[], &[("CLAUDE_CONFIG_DIR", "/h/team-a")]);
        let args = probe(&["claude", "--profile=x"], &[]);
        let both = probe(
            &["claude", "--profile=x"],
            &[("CLAUDE_CONFIG_DIR", "/h/team-a")],
        );

        // 1. the @agent option beats the process rules
        assert_eq!(
            label(&c, "claude", "claude", Some("cw"), Some(&env)),
            "Work"
        );
        // an option equal to an id works too
        assert_eq!(
            label(&c, "claude", "claude", Some("claude-env"), None),
            "By env"
        );
        // 2. process rules, in file order
        assert_eq!(label(&c, "claude", "claude", None, Some(&env)), "By env");
        assert_eq!(label(&c, "claude", "claude", None, Some(&args)), "By args");
        assert_eq!(label(&c, "claude", "claude", None, Some(&both)), "By env");
        // an unknown option falls through to the rules, then the agent name
        assert_eq!(
            label(&c, "claude", "claude", Some("nope"), Some(&env)),
            "By env"
        );
        assert_eq!(label(&c, "claude", "claude", Some("nope"), None), "Plain");
        // 3. no rule matches: the entry named like the agent
        let none = probe(&["claude"], &[("CLAUDE_CONFIG_DIR", "/h/other")]);
        assert_eq!(label(&c, "claude", "claude", None, Some(&none)), "Plain");
        // rules of an entry of another kind never apply
        assert_eq!(label(&c, "codex", "codex", None, Some(&env)), "Codex");
        // 5. process names match last
        assert_eq!(c.resolve("aider", None, None, None).unwrap().id, "other");
        // fields the file leaves out keep their defaults
        assert_eq!(
            c.resolve("claude", None, None, None)
                .unwrap()
                .color
                .as_deref(),
            Some("#f5a582")
        );
    }

    #[test]
    fn detects_processes_of_kinds() {
        let c = AgentConfig::from_toml(FILE).unwrap();
        assert_eq!(c.kind_for_process("gemini-cli"), Some(AgentKind::Codex));
        assert_eq!(c.kind_for_process("claude"), Some(AgentKind::Claude));
        // "other" has no kind: it cannot be detected as a known agent
        assert_eq!(c.kind_for_process("aider"), None);
        assert!(c.needs_probe());
        assert!(!AgentConfig::default().needs_probe());
    }

    #[test]
    fn an_entry_can_name_its_default_model() {
        let c = AgentConfig::from_toml(
            "[[agents]]\nid = \"claude\"\nconfig-dir = \"/c\"\nmodels = [{ id = \"mine\" }]\n\
             [[agents]]\nid = \"gate\"\nkind = \"claude\"\ncommand = \"gate\"\n\
             default-model = \"auto\"\nmodels = [{ id = \"auto\" }]\n",
        )
        .unwrap();
        let list = c.launchable();
        let named = |id: &str| list.iter().find(|a| a.id == id).unwrap();
        assert_eq!(named("gate").default_model.as_deref(), Some("auto"));
        let json = serde_json::to_value(named("gate")).unwrap();
        assert_eq!(json["defaultModel"], "auto");
        assert_eq!(named("claude").default_model, None);
        // Claude Code is asked for it where the entry does not say
        let asked = c.asked();
        let claude = asked.iter().find(|k| k.command == "claude").unwrap();
        assert_eq!(claude.config_dir.as_deref(), Some(Path::new("/c")));
        assert!(asked.iter().all(|k| k.command != "gate"));
    }

    #[test]
    fn discovered_models_fill_in_where_the_entry_lists_none() {
        let c = AgentConfig::from_toml(FILE).unwrap();
        let fallback = |key: &Key| {
            if key.kind == AgentKind::Codex {
                vec![ModelOption::new("gpt-x", "GPT X")]
            } else {
                builtin_models(key.kind)
            }
        };
        let list = c.launchable_with(&fallback);
        let codex = list.iter().find(|a| a.id == "codex").unwrap();
        assert_eq!(codex.models, [ModelOption::new("gpt-x", "GPT X")]);
        // an entry's own models still win
        let own =
            AgentConfig::from_toml("[[agents]]\nid = \"codex\"\nmodels = [{ id = \"mine\" }]\n")
                .unwrap();
        let list = own.launchable_with(&fallback);
        let codex = list.iter().find(|a| a.id == "codex").unwrap();
        assert_eq!(codex.models, [ModelOption::new("mine", "mine")]);
    }

    #[test]
    fn look_and_launchable() {
        let c = AgentConfig::from_toml(FILE).unwrap();
        let work = c.resolve("claude", None, Some("cw"), None).unwrap();
        assert_eq!(
            work.look(),
            AgentLook {
                agent_id: Some("claude-work".into()),
                label: Some("Work".into()),
                icon: Some("W".into()),
                color: Some("#010203".into()),
            }
        );
        let list = c.launchable();
        let ids: Vec<_> = list.iter().map(|a| a.id.as_str()).collect();
        // built-ins first, then the file's new entries; claude-args has no command; "other" has no kind
        assert_eq!(
            ids,
            [
                "claude-work",
                "claude",
                "codex",
                "agy",
                "opencode",
                "claude-env",
                "gem"
            ]
        );
        let gem = list.iter().find(|a| a.id == "gem").unwrap();
        assert_eq!((gem.kind.as_str(), gem.command.as_str()), ("codex", "gem"));
        assert_eq!(gem.label, "Gem");
        assert_eq!(gem.color, None);
        let plain = list.iter().find(|a| a.id == "claude").unwrap();
        assert_eq!(plain.command, "claude");
        assert_eq!(plain.label, "Plain");
        let json = serde_json::to_value(gem).unwrap();
        assert!(json.get("color").is_none() && json.get("icon").is_none());
    }

    #[test]
    fn bad_files_are_errors() {
        assert!(AgentConfig::from_toml("agents = 3").is_err());
        assert!(AgentConfig::from_toml("[[agents]]\nlabel = \"x\"").is_err());
        assert!(AgentConfig::from_toml("").is_ok());
    }

    #[test]
    fn refresh_follows_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        // SAFETY: the only test that touches the environment.
        unsafe { std::env::set_var("TMUX_HARNESS_CONFIG", &path) };
        let label = || {
            current()
                .resolve("codex", None, None, None)
                .and_then(|e| e.label.clone())
        };

        // no file: the built-in agents
        assert_eq!(refresh(false).warning, None);
        assert_eq!(label().as_deref(), Some("Codex"));
        assert_eq!(refresh(false), Refresh::default());

        std::fs::write(&path, "[[agents]]\nid = \"codex\"\nlabel = \"Renamed\"\n").unwrap();
        assert!(refresh(false).changed);
        assert_eq!(label().as_deref(), Some("Renamed"));

        // broken: a warning once, then the built-in agents
        std::fs::write(&path, "agents = [").unwrap();
        let r = refresh(false);
        assert!(r.changed && r.warning.is_some());
        assert_eq!(label().as_deref(), Some("Codex"));
        assert_eq!(refresh(false), Refresh::default());

        std::fs::remove_file(&path).unwrap();
        assert_eq!(refresh(false).warning, None);
        assert_eq!(label().as_deref(), Some("Codex"));
        unsafe { std::env::remove_var("TMUX_HARNESS_CONFIG") };
    }

    #[test]
    fn load_from_warns_only_for_a_broken_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none.toml");
        let (c, warning) = AgentConfig::load_from(&missing);
        assert_eq!((c, warning), (AgentConfig::default(), None));

        let broken = dir.path().join("broken.toml");
        std::fs::write(&broken, "agents = 3").unwrap();
        let (c, warning) = AgentConfig::load_from(&broken);
        assert_eq!(c, AgentConfig::default());
        assert!(warning.unwrap().contains("built-in"));

        let good = dir.path().join("good.toml");
        std::fs::write(&good, FILE).unwrap();
        let (c, warning) = AgentConfig::load_from(&good);
        assert_eq!(warning, None);
        assert_ne!(c, AgentConfig::default());
    }

    #[test]
    fn parses_hosts() {
        let text = r#"
[[hosts]]
name = "build"

[[hosts]]
name = "nas"
ssh = "me@nas.example.net"
socket = "/run/user/1001/tmux-harness/default.sock"
command = "/opt/bin/tmux-harness"

[[hosts]]
name = "off"
enabled = false

[[hosts]]
name = "build"
ssh = "duplicate"

[[agents]]
id = "x"
"#;
        let hosts = hosts_from_toml(text).unwrap();
        let names: Vec<&str> = hosts.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["build", "nas"]);
        assert_eq!(hosts[0].destination(), "build");
        assert_eq!(hosts[1].destination(), "me@nas.example.net");
        assert_eq!(hosts[1].command.as_deref(), Some("/opt/bin/tmux-harness"));
        // the same text still loads as an agent config
        assert!(AgentConfig::from_toml(text).is_ok());
        assert!(hosts_from_toml("").unwrap().is_empty());
    }

    #[test]
    fn parses_enter() {
        let text = r#"
[pick]
enter = "window"

[[hosts]]
name = "build"
enter = "kitty"

[[hosts]]
name = "nas"
"#;
        let (pick, hosts) = pick_and_hosts_from_toml(text).unwrap();
        assert_eq!(pick.enter, Enter::Window);
        assert_eq!(hosts[0].enter, Some(Enter::Kitty));
        assert_eq!(hosts[1].enter, None);
        assert_eq!(pick_and_hosts_from_toml("").unwrap().0.enter, Enter::Window);
        assert!(AgentConfig::from_toml(text).is_ok());
        assert!(pick_and_hosts_from_toml("[pick]\nenter = \"tab\"").is_err());
    }

    #[test]
    fn rejects_bad_hosts() {
        assert!(hosts_from_toml("[[hosts]]\nssh = \"x\"").is_err());
        assert!(hosts_from_toml("[[hosts]]\nname = \"-oProxyCommand=x\"").is_err());
        assert!(hosts_from_toml("[[hosts]]\nname = \"a\"\nssh = \"-x\"").is_err());
        assert!(hosts_from_toml("[[hosts]]\nname = \"a b\"").is_err());
        assert!(hosts_from_toml("hosts = 3").is_err());
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    const FILE: &str = r#"
[homeassistant]
url = "https://ha.example.com/"
token-file = "/run/secrets/ha-token"

[[agents]]
id = "claude-work"
[agents.usage]
pace = { homeassistant = "sensor.example_week_pace" }
weekly = { homeassistant = "sensor.example_week_usage" }

[[agents]]
id = "claude"
usage = { pace = { homeassistant = " " } }
"#;

    #[test]
    fn reads_homeassistant_and_usage_overrides() {
        let config = AgentConfig::from_toml(FILE).unwrap();
        let (url, token) = config.homeassistant().endpoint().unwrap();
        assert_eq!(url, "https://ha.example.com");
        assert_eq!(token, Path::new("/run/secrets/ha-token"));
        let work = config.entries().iter().find(|e| e.id == "claude-work");
        let usage = &work.unwrap().usage;
        assert_eq!(usage.pace_entity(), Some("sensor.example_week_pace"));
        assert_eq!(usage.weekly_entity(), Some("sensor.example_week_usage"));
        // The built-in entry keeps its fields; a blank entity is none
        let plain = config.entries().iter().find(|e| e.id == "claude").unwrap();
        assert_eq!(plain.label.as_deref(), Some("Claude"));
        assert_eq!(plain.usage.pace_entity(), None);
    }

    #[test]
    fn url_from_a_file() {
        let dir = std::env::temp_dir().join(format!("th-url-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server");
        std::fs::write(&file, "https://ha.example.com/\n").unwrap();
        let text = format!(
            "[homeassistant]\nurl-file = \"{}\"\ntoken-file = \"/t\"\n",
            file.display()
        );
        let config = AgentConfig::from_toml(&text).unwrap();
        let (url, token) = config.homeassistant().endpoint().unwrap();
        assert_eq!(url, "https://ha.example.com");
        assert_eq!(token, Path::new("/t"));
        // A missing file is no endpoint
        std::fs::remove_file(&file).unwrap();
        assert!(config.homeassistant().endpoint().is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn underscore_spelling_and_absent_table() {
        let config = AgentConfig::from_toml(
            "[homeassistant]\nurl = \"http://h:8123\"\ntoken_file = \"/t\"\n",
        )
        .unwrap();
        assert!(config.homeassistant().endpoint().is_some());
        let none = AgentConfig::from_toml("").unwrap();
        assert!(none.homeassistant().endpoint().is_none());
        // A URL without a scheme or a missing token file is no endpoint
        for text in [
            "[homeassistant]\nurl = \"ha.example.com\"\ntoken-file = \"/t\"\n",
            "[homeassistant]\nurl = \"https://ha.example.com\"\n",
        ] {
            let c = AgentConfig::from_toml(text).unwrap();
            assert!(c.homeassistant().endpoint().is_none());
        }
    }

    #[test]
    fn later_entry_overrides_only_what_it_sets() {
        let config = AgentConfig::from_toml(
            r#"
[[agents]]
id = "claude-work"
usage = { pace = { homeassistant = "sensor.a" } }

[[agents]]
id = "claude-work"
usage = { weekly = { homeassistant = "sensor.b" } }
"#,
        )
        .unwrap();
        let u = &config
            .entries()
            .iter()
            .find(|e| e.id == "claude-work")
            .unwrap()
            .usage;
        assert_eq!(
            (u.pace_entity(), u.weekly_entity()),
            (Some("sensor.a"), Some("sensor.b"))
        );
    }

    #[test]
    fn quick_chats() {
        let quick = |text: &str| AgentConfig::from_toml(text).map(|c| c.quick().clone());
        assert_eq!(quick("").unwrap(), QuickConfig::default());
        let set = quick("[quick]\nenable = false\ntmux-session = \"aside\"\nclose-after = 0\n");
        let set = set.unwrap();
        assert!(!set.enable && set.tmux_session == "aside" && set.close_after == 0);
        for bad in ["", "a:b", "$1", "a.b"] {
            assert!(quick(&format!("[quick]\ntmux-session = \"{bad}\"\n")).is_err());
        }
    }
}
