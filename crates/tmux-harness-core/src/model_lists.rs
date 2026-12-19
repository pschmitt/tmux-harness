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
//! Running a CLI costs a process, so the answer is kept for ten minutes (a
//! minute when it failed or was empty).

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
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
}

impl Cache {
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

/// The models `kind`'s CLI lists, cached. Blocking while the CLI runs;
/// empty for Claude Code (its aliases are built in) and when the CLI is
/// missing or fails.
pub fn discovered(kind: AgentKind) -> Vec<ModelOption> {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    let Some((argv, parse)) = source(kind) else {
        return Vec::new();
    };
    CACHE
        .get_or_init(Cache::default)
        .get(kind, Instant::now(), || {
            run(argv).map(|out| parse(&out)).unwrap_or_default()
        })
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
    fn claude_has_no_cli_source() {
        assert!(discovered(AgentKind::Claude).is_empty());
    }
}
