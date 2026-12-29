//! The model an agent starts with when it is told none (`defaultModel` of
//! `GET /v1/agents`, see `docs/design.md`).
//!
//! | Agent | Source |
//! |---|---|
//! | Claude Code | its own answer to `get_settings`, see [`crate::model_lists`] |
//! | Codex | `model` of `config.toml`, else the first model of its picker |
//! | OpenCode | `opencode.json`, else the last model used, as its TUI picks it |
//! | Antigravity | `model` of `settings.json`, a label |
//!
//! No answer is better than a wrong one. The files are read again only when
//! their time or size changed, and only the keys named here are kept: others
//! can hold credentials.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde::Deserialize;
use serde_json::Value;

use crate::config::{AgentConfig, AgentEntry, AgentInfo, ModelOption};
use crate::model::AgentKind;
use crate::model_lists;
use crate::tmux::valid_model;

/// What a settings file says about the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Said {
    model: Option<String>,
    /// Claude Code: `ANTHROPIC_MODEL`. Codex: a profile kept in a file of its own.
    also: Option<String>,
    /// Models used before, the last one first (OpenCode).
    recent: Vec<String>,
    /// There is a file, but it cannot be read as expected.
    broken: bool,
}

type Stamp = Option<(SystemTime, u64)>;

/// `parse` of a file, kept while its time and size stay the same.
fn read(path: &Path, parse: fn(&str) -> Option<Said>) -> Said {
    static KEPT: OnceLock<Mutex<HashMap<PathBuf, (Stamp, Said)>>> = OnceLock::new();
    let stamp = std::fs::metadata(path)
        .ok()
        .and_then(|m| Some((m.modified().ok()?, m.len())));
    if stamp.is_none() {
        return Said::default();
    }
    let mut kept = KEPT
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some((at, said)) = kept.get(path)
        && *at == stamp
    {
        return said.clone();
    }
    let broken = Said {
        broken: true,
        ..Said::default()
    };
    let said = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse(&text))
        .unwrap_or(broken);
    kept.insert(path.to_owned(), (stamp, said.clone()));
    said
}

fn parse_claude(text: &str) -> Option<Said> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Settings {
        model: Option<String>,
        env: Env,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Env {
        #[serde(rename = "ANTHROPIC_MODEL")]
        model: Option<String>,
    }
    let settings: Settings = serde_json::from_str(text).ok()?;
    Some(Said {
        model: settings.model,
        also: settings.env.model,
        ..Said::default()
    })
}

/// What the user's settings of Claude Code say, to notice that they changed.
pub(crate) fn claude_settings(dir: Option<&Path>) -> Said {
    dir.map(|dir| read(&dir.join("settings.json"), parse_claude))
        .unwrap_or_default()
}

fn parse_codex(text: &str) -> Option<Said> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Config {
        model: Option<String>,
        profile: Option<String>,
        profiles: HashMap<String, Profile>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Profile {
        model: Option<String>,
    }
    let mut config: Config = toml::from_str(text).ok()?;
    let own = config
        .profile
        .as_ref()
        .and_then(|name| config.profiles.remove(name));
    Some(Said {
        // A profile that is found leaves nothing to look up
        also: config.profile.filter(|_| own.is_none()),
        model: own.and_then(|p| p.model).or(config.model),
        ..Said::default()
    })
}

/// Codex: the profile's model, the configured one, else the first its picker
/// shows, which its app-server marks `isDefault`. `listed`: `models` are the
/// CLI's own.
fn codex(dir: &Path, models: &[ModelOption], listed: bool) -> Option<String> {
    let user = read(&dir.join("config.toml"), parse_codex);
    let system = read(Path::new("/etc/codex/config.toml"), parse_codex);
    let profile = match &user.also {
        Some(name) if name.contains('/') => return None,
        Some(name) => read(&dir.join(format!("{name}.config.toml")), parse_codex),
        None => Said::default(),
    };
    if user.broken || system.broken || profile.broken {
        return None;
    }
    let said = profile.model.or(user.model).or(system.model);
    said.or_else(|| Some(models.first().filter(|_| listed)?.id.clone()))
}

fn parse_agy(text: &str) -> Option<Said> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Settings {
        model: Option<String>,
    }
    let settings: Settings = serde_json::from_str(text).ok()?;
    Some(Said {
        model: settings.model,
        ..Said::default()
    })
}

/// Antigravity's settings name a model by a label. The one in `agy models`
/// can lack the version ("Gemini Hydrogen (Medium)"), but then the id has it:
/// `gemini-4-hydrogen-medium` is "Gemini 4 Hydrogen (Medium)" in small letters.
fn agy(label: &str, models: &[ModelOption]) -> Option<String> {
    let words: Vec<String> = label
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect();
    let id = words.join("-");
    let by_id = models.iter().find(|m| m.id == label || m.id == id);
    let mut by_label = models
        .iter()
        .filter(|m| m.label.eq_ignore_ascii_case(label.trim()));
    let found = by_id.or_else(|| by_label.next().filter(|_| by_label.next().is_none()))?;
    Some(found.id.clone())
}

/// A model of OpenCode: `provider/model[#variant]`, or its parts.
fn opencode_model(value: &Value) -> Option<String> {
    let id = match value {
        Value::String(id) => id.clone(),
        parts => {
            let model = parts.get("modelID").or_else(|| parts.get("model"))?;
            format!("{}/{}", parts.get("providerID")?.as_str()?, model.as_str()?)
        }
    };
    Some(id.split('#').next().unwrap_or_default().to_string())
}

fn parse_opencode(text: &str) -> Option<Said> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Config {
        model: Value,
        default_agent: Option<String>,
        agent: HashMap<String, Agent>,
    }
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct Agent {
        model: Value,
    }
    let config: Config = serde_json::from_str(text).ok()?;
    let agent = config.default_agent.as_deref().unwrap_or("build");
    Some(Said {
        model: opencode_model(&config.model),
        also: config
            .agent
            .get(agent)
            .and_then(|a| opencode_model(&a.model)),
        ..Said::default()
    })
}

fn parse_opencode_state(text: &str) -> Option<Said> {
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct State {
        recent: Vec<Value>,
    }
    let state: State = serde_json::from_str(text).ok()?;
    Some(Said {
        recent: state.recent.iter().filter_map(opencode_model).collect(),
        ..Said::default()
    })
}

/// OpenCode's TUI (v2) takes the first of these that it can use: the model of
/// the agent it starts with, the configured one, the last ones used. After
/// that comes the first of its own list, whose order nothing tells. One that
/// `opencode models` does not list says nothing about the next: that list
/// lacks a provider now and then.
fn opencode(config: &Path, state: &Path, models: &[ModelOption]) -> Option<String> {
    let files = ["config.json", "opencode.json", "opencode.jsonc"]
        .map(|name| read(&config.join(name), parse_opencode));
    let state = read(&state.join("model.json"), parse_opencode_state);
    if state.broken || files.iter().any(|f| f.broken) {
        return None;
    }
    let last = |of: fn(&Said) -> &Option<String>| files.iter().rev().find_map(|f| of(f).clone());
    [last(|f| &f.also), last(|f| &f.model)]
        .into_iter()
        .flatten()
        .chain(state.recent)
        .next()
        .filter(|id| models.iter().any(|m| m.id == *id))
}

/// `$VAR/opencode`, else `opencode` in `usual` of the home directory.
fn xdg(var: &str, usual: &str) -> Option<PathBuf> {
    let set = std::env::var_os(var).filter(|v| !v.is_empty());
    let dir = match set {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join(usual),
    };
    Some(dir.join("opencode"))
}

/// Whether the command line may choose the model itself.
fn chooses(command: &str) -> bool {
    command.split_whitespace().skip(1).any(|word| {
        let flag = word.split('=').next().unwrap_or_default();
        matches!(
            flag,
            "-m" | "--model" | "-p" | "--profile" | "-c" | "--config" | "--agent" | "--oss"
        )
    })
}

/// The id a client knows the model by: one of `models` when it is there,
/// `alias` before others that stand for the same.
pub(crate) fn known(models: &[ModelOption], id: &str, alias: Option<&str>) -> Option<String> {
    let stands = |m: &&ModelOption| m.resolved.as_deref() == Some(id);
    models
        .iter()
        .find(|m| m.id == id)
        .or_else(|| {
            models
                .iter()
                .find(|m| stands(m) && Some(m.id.as_str()) == alias)
        })
        .or_else(|| models.iter().find(stands))
        .map(|m| m.id.clone())
        .or_else(|| valid_model(id).then(|| id.to_string()))
}

fn of(entry: &AgentEntry, info: &AgentInfo) -> Option<String> {
    let kind = entry.agent_kind()?;
    let models = &info.models;
    if kind == AgentKind::Claude {
        let applied = model_lists::applied(&entry.key()?)?;
        return known(models, &applied.model, applied.alias.as_deref());
    }
    if chooses(&info.command) {
        return None;
    }
    let id = match kind {
        AgentKind::Codex => codex(&entry.dir()?, models, entry.models.is_empty())?,
        AgentKind::Agy => {
            let label = read(&entry.dir()?.join("settings.json"), parse_agy).model?;
            agy(&label, models)?
        }
        // A variant may well have settings elsewhere
        AgentKind::Opencode if entry.id == kind.as_str() => opencode(
            &xdg("XDG_CONFIG_HOME", ".config")?,
            &xdg("XDG_STATE_HOME", ".local/state")?,
            models,
        )?,
        _ => return None,
    };
    known(models, &id, None)
}

/// Adds the default model to those of `agents` whose entry names none.
pub fn fill(config: &AgentConfig, agents: &mut [AgentInfo]) {
    for info in agents.iter_mut().filter(|a| a.default_model.is_none()) {
        let entry = config.entries().iter().find(|e| e.id == info.id);
        info.default_model = entry.and_then(|e| of(e, info));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn models(ids: &[(&str, &str)]) -> Vec<ModelOption> {
        ids.iter()
            .map(|(id, label)| ModelOption::new(id, label))
            .collect()
    }

    struct Dir(PathBuf);
    impl Dir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("default-model-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        /// A length of its own each time, since the clock may not have moved.
        fn put(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn codex_takes_the_configured_model_else_the_first_of_its_picker() {
        let dir = Dir::new("codex");
        let list = models(&[("gpt-6.3-astra", ""), ("gpt-6-luna", "")]);
        let get = |listed| codex(&dir.0, &list, listed);
        assert_eq!(get(true).as_deref(), Some("gpt-6.3-astra"));
        // Not from a list that the user wrote
        assert_eq!(get(false), None);
        dir.put(
            "config.toml",
            "model = \"gpt-6-luna\"\nmodel_reasoning_effort = \"high\"\n[mcp_servers.x]\nurl = \"u\"\n",
        );
        assert_eq!(get(false).as_deref(), Some("gpt-6-luna"));
        dir.put(
            "config.toml",
            "model = \"a\"\nprofile = \"work\"\n[profiles.work]\nmodel = \"b\"\n",
        );
        assert_eq!(get(true).as_deref(), Some("b"));
        dir.put("config.toml", "model = \"a\"\nprofile = \"auto\"\n");
        assert_eq!(get(true).as_deref(), Some("a"));
        dir.put("auto.config.toml", "model = \"c\"\n");
        assert_eq!(get(true).as_deref(), Some("c"));
        dir.put("config.toml", "model = ");
        assert_eq!(get(true), None);
    }

    #[test]
    fn agy_finds_the_id_of_a_label() {
        // `agy models` of 1.6.4
        let list = models(&[
            ("gemini-4-hydrogen-high", "Gemini Hydrogen (High)"),
            ("gemini-4-hydrogen-medium", "Gemini Hydrogen (Medium)"),
            ("gemini-helium-low", "Gemini Helium (Low)"),
            ("gemini-pro-orchestrator", "Orchestrator (Carbon)"),
            ("claude-opus-5-5-high", "Claude Opus 5.5 (High)"),
        ]);
        for (label, id) in [
            (
                "Gemini 4 Hydrogen (Medium)",
                Some("gemini-4-hydrogen-medium"),
            ),
            ("Gemini Hydrogen (High)", Some("gemini-4-hydrogen-high")),
            ("Gemini Helium (Low)", Some("gemini-helium-low")),
            ("Orchestrator (Carbon)", Some("gemini-pro-orchestrator")),
            ("Claude Opus 5.5 (High)", Some("claude-opus-5-5-high")),
            ("claude-opus-5-5-high", Some("claude-opus-5-5-high")),
            // Another version is another model
            ("Gemini 3 Hydrogen (Medium)", None),
            ("Gemini 4 Hydrogen", None),
            ("", None),
        ] {
            assert_eq!(agy(label, &list).as_deref(), id, "{label}");
        }
        assert_eq!(
            parse_agy(r#"{"model":"Gemini Helium (Low)","x":[1]}"#)
                .unwrap()
                .model
                .as_deref(),
            Some("Gemini Helium (Low)")
        );
    }

    #[test]
    fn opencode_takes_what_its_tui_takes() {
        let dir = Dir::new("opencode");
        let list = models(&[("subs/terra", ""), ("free/flash", ""), ("subs/luna", "")]);
        let get = || opencode(&dir.0, &dir.0, &list);
        assert_eq!(get(), None);
        dir.put(
            "model.json",
            r#"{"recent":[{"providerID":"free","modelID":"flash"},{"providerID":"subs","modelID":"luna"}],"favorite":[]}"#,
        );
        assert_eq!(get().as_deref(), Some("free/flash"));
        dir.put(
            "opencode.json",
            r#"{"model":"subs/terra#high","provider":{"p":{"options":{"apiKey":"k"}}}}"#,
        );
        assert_eq!(get().as_deref(), Some("subs/terra"));
        dir.put("opencode.json", r#"{"model":"subs/not-there"}"#);
        assert_eq!(get(), None);
        dir.put(
            "opencode.json",
            r#"{"model":"subs/terra","agent":{"build":{"model":"free/flash"},"plan":{"model":"subs/luna"}}}"#,
        );
        assert_eq!(get().as_deref(), Some("free/flash"));
        dir.put(
            "opencode.json",
            r#"{"model":{"providerID":"subs","model":"luna","variant":"low"}}"#,
        );
        assert_eq!(get().as_deref(), Some("subs/luna"));
        // Comments are not read, so it is not known what it says
        dir.put("opencode.jsonc", "{ // mine\n \"model\": \"free/flash\" }");
        assert_eq!(get(), None);
    }

    #[test]
    fn a_model_goes_by_the_id_clients_know() {
        let mut list = models(&[("best", ""), ("opus", ""), ("claude-opus-5-5", "")]);
        list[0].resolved = Some("claude-opus-5-6".into());
        list[1].resolved = Some("claude-opus-5-6".into());
        let get = |id, alias| known(&list, id, alias);
        assert_eq!(
            get("claude-opus-5-6", Some("opus")).as_deref(),
            Some("opus")
        );
        assert_eq!(get("claude-opus-5-6", None).as_deref(), Some("best"));
        assert_eq!(
            get("claude-opus-5-5", Some("opus")).as_deref(),
            Some("claude-opus-5-5")
        );
        assert_eq!(get("other-1", None).as_deref(), Some("other-1"));
        assert_eq!(get("no model", None), None);
    }

    #[test]
    fn claude_settings_are_read_again_when_they_change() {
        let dir = Dir::new("claude");
        assert_eq!(claude_settings(Some(&dir.0)), Said::default());
        dir.put(
            "settings.json",
            r#"{"model":"opus","env":{"ANTHROPIC_MODEL":"m","TOKEN":"t"},"hooks":{}}"#,
        );
        let said = claude_settings(Some(&dir.0));
        assert_eq!(
            (said.model.as_deref(), said.also.as_deref()),
            (Some("opus"), Some("m"))
        );
        dir.put("settings.json", r#"{"model":"sonnet"}"#);
        assert_eq!(
            claude_settings(Some(&dir.0)).model.as_deref(),
            Some("sonnet")
        );
    }

    #[test]
    fn a_command_can_choose_the_model() {
        assert!(!chooses("codex"));
        assert!(!chooses("agy --dangerously-skip-permissions"));
        assert!(chooses("codex -m gpt-6-luna"));
        assert!(chooses("codex --profile=work"));
    }
}
