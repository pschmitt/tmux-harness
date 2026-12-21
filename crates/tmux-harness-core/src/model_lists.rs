//! The models an agent offers, found by asking the agent's own CLI.
//!
//! `GET /v1/agents` lists them (see `docs/design.md`); an agent entry's
//! `models` in the config file wins over everything here.
//!
//! | Agent | Source | Ids |
//! |---|---|---|
//! | Codex | `codex debug models` (the catalog; entries shown in the picker) | `gpt-6.3-astra` |
//! | OpenCode | `opencode models` | `provider/model` |
//! | Antigravity | `agy models` | `gemini-4-neon-high` |
//!
//! Running a CLI costs a process (OpenCode's takes seconds), so the daemon
//! loads the lists once at startup ([`prefetch`]) and answers from its cache:
//! a list older than ten minutes (a minute when it failed or was empty) is
//! still served, and refreshed in the background. Nothing runs while nobody
//! asks.

use std::collections::{HashMap, HashSet};
use std::process::{Command, Stdio};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::ModelOption;
use crate::model::AgentKind;
use crate::tmux::valid_model;

/// How long a list is kept.
pub const TTL: Duration = Duration::from_secs(600);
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
            Some((priority, ModelOption { id, label }))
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
            .map(|id| ModelOption {
                id: id.into(),
                label: String::new(),
            }),
    )
}

/// The output of `agy models`: `id<TAB>label` per line, after a progress
/// line that has no tab.
pub fn parse_agy(text: &str) -> Vec<ModelOption> {
    clean(text.lines().filter_map(|l| {
        let (id, label) = l.split_once('\t')?;
        Some(ModelOption {
            id: id.trim().into(),
            label: label.trim().into(),
        })
    }))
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
    let out = Command::new(argv[0])
        .args(&argv[1..])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Lists kept per kind, with the time they stop being valid.
#[derive(Default)]
pub struct Cache {
    lists: Mutex<HashMap<AgentKind, (Instant, Vec<ModelOption>)>>,
    /// Kinds whose CLI runs right now, so a second caller does not start it again.
    loading: Mutex<HashSet<AgentKind>>,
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
    pub fn peek(&self, kind: AgentKind, now: Instant) -> Cached {
        let lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        match lists.get(&kind) {
            Some((until, models)) if now < *until => Cached::Fresh(models.clone()),
            Some((_, models)) => Cached::Stale(models.clone()),
            None => Cached::Missing,
        }
    }

    /// Runs `load` and stores its answer, unless a load of `kind` already runs.
    /// Returns whether it ran.
    pub fn load(&self, kind: AgentKind, load: impl FnOnce() -> Vec<ModelOption>) -> bool {
        if !self
            .loading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(kind)
        {
            return false;
        }
        let models = load();
        let ttl = if models.is_empty() { RETRY } else { TTL };
        self.lists
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(kind, (Instant::now() + ttl, models));
        self.loading
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&kind);
        self.loaded.notify_all();
        true
    }

    /// Waits while a load of `kind` runs (one started by [`prefetch`], say).
    pub fn wait_loaded(&self, kind: AgentKind) {
        let mut loading = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        while loading.contains(&kind) {
            loading = self.loaded.wait(loading).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The cached list of `kind`, else `load()`'s, which is then cached.
    pub fn get(
        &self,
        kind: AgentKind,
        now: Instant,
        load: impl FnOnce() -> Vec<ModelOption>,
    ) -> Vec<ModelOption> {
        let mut lists = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((until, models)) = lists.get(&kind)
            && now < *until
        {
            return models.clone();
        }
        let models = load();
        let ttl = if models.is_empty() { RETRY } else { TTL };
        lists.insert(kind, (now + ttl, models.clone()));
        models
    }
}

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Cache::default)
}

/// Asks `kind`'s CLI now and caches the answer (blocking while it runs).
fn load(kind: AgentKind) {
    if let Some((argv, parse)) = source(kind) {
        cache().load(kind, || {
            run(argv).map(|out| parse(&out)).unwrap_or_default()
        });
    }
}

/// The kinds whose models come from a CLI.
const SOURCED: [AgentKind; 3] = [AgentKind::Codex, AgentKind::Opencode, AgentKind::Agy];

/// Loads every list in the background, in parallel: the daemon calls it at
/// startup so the first `GET /v1/agents` needs no CLI.
pub fn prefetch() {
    for kind in SOURCED {
        std::thread::spawn(move || load(kind));
    }
}

/// The models `kind`'s CLI lists, from the cache; empty for Claude Code (its
/// aliases are built in) and when the CLI is missing or fails. A stale list is
/// returned as it is and refreshed in the background; only a list never
/// loaded is waited for (all such kinds of one request load in parallel, see
/// [`discovered_all`]).
pub fn discovered(kind: AgentKind) -> Vec<ModelOption> {
    if source(kind).is_none() {
        return Vec::new();
    }
    match cache().peek(kind, Instant::now()) {
        Cached::Fresh(models) => models,
        Cached::Stale(models) => {
            std::thread::spawn(move || load(kind));
            models
        }
        Cached::Missing => {
            load(kind);
            cache().wait_loaded(kind);
            match cache().peek(kind, Instant::now()) {
                Cached::Fresh(m) | Cached::Stale(m) => m,
                Cached::Missing => Vec::new(),
            }
        }
    }
}

/// Loads the lists of `kinds` that were never loaded, in parallel, so that a
/// following [`discovered`] for each answers at once.
pub fn discovered_all(kinds: &[AgentKind]) {
    let missing: Vec<AgentKind> = kinds
        .iter()
        .copied()
        .filter(|k| source(*k).is_some() && cache().peek(*k, Instant::now()) == Cached::Missing)
        .collect();
    std::thread::scope(|s| {
        for kind in missing {
            s.spawn(move || {
                load(kind);
                cache().wait_loaded(kind);
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(models: &[ModelOption]) -> Vec<&str> {
        models.iter().map(|m| m.id.as_str()).collect()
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
        let one = || {
            vec![ModelOption {
                id: "a".into(),
                label: "A".into(),
            }]
        };
        assert_eq!(cache.get(AgentKind::Codex, t0, one).len(), 1);
        // within the TTL the loader is not asked again
        let later = t0 + TTL - Duration::from_secs(1);
        let got = cache.get(AgentKind::Codex, later, || panic!("cached"));
        assert_eq!(ids(&got), ["a"]);
        // after it, it is
        let after = t0 + TTL + Duration::from_secs(1);
        assert!(cache.get(AgentKind::Codex, after, Vec::new).is_empty());
        // an empty answer is retried after a minute, not ten
        let soon = after + RETRY + Duration::from_secs(1);
        assert_eq!(cache.get(AgentKind::Codex, soon, one).len(), 1);
        // kinds are independent
        assert!(cache.get(AgentKind::Agy, soon, Vec::new).is_empty());
    }

    #[test]
    fn a_stale_list_is_served_while_one_load_runs() {
        let cache = Cache::default();
        let one = || {
            vec![ModelOption {
                id: "a".into(),
                label: "A".into(),
            }]
        };
        assert_eq!(
            cache.peek(AgentKind::Codex, Instant::now()),
            Cached::Missing
        );
        assert!(cache.load(AgentKind::Codex, one));
        assert!(
            matches!(cache.peek(AgentKind::Codex, Instant::now()), Cached::Fresh(m) if m.len() == 1)
        );
        let later = Instant::now() + TTL + Duration::from_secs(1);
        assert!(matches!(cache.peek(AgentKind::Codex, later), Cached::Stale(m) if m.len() == 1));
        // A second load while one runs is skipped
        cache.loading.lock().unwrap().insert(AgentKind::Agy);
        assert!(!cache.load(AgentKind::Agy, || panic!("runs once")));
    }

    #[test]
    fn claude_has_no_cli_source() {
        assert!(discovered(AgentKind::Claude).is_empty());
    }
}
