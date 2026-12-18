//! Agent icons, colours and labels from `~/.config/tmux-harness/config.toml`
//! (`[[agents]]` entries), with built-in defaults for the known agents. The
//! daemon does not read the file yet.

use std::path::{Path, PathBuf};

use ratatui::style::Color;
use serde::Deserialize;

/// One `[[agents]]` entry. Every field but `id` is optional.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "kebab-case")]
pub struct AgentEntry {
    pub id: String,
    pub kind: Option<String>,
    pub label: Option<String>,
    pub processes: Vec<String>,
    /// The value of the pane's `@agent` option that selects this entry.
    pub pane_agent: Option<String>,
    pub command: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct File {
    agents: Vec<AgentEntry>,
}

/// How a session's agent is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub icon: String,
    pub color: Color,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct AgentStyles {
    entries: Vec<AgentEntry>,
}

const FALLBACK_ICON: &str = "\u{f06a9}";
const FALLBACK_COLOR: Color = Color::Rgb(145, 155, 183);

fn entry(id: &str, kind: Option<&str>, label: &str, icon: &str, color: Option<&str>) -> AgentEntry {
    AgentEntry {
        id: id.into(),
        kind: kind.map(Into::into),
        label: Some(label.into()),
        processes: vec![kind.unwrap_or(id).into()],
        pane_agent: None,
        command: None,
        icon: Some(icon.into()),
        color: color.map(Into::into),
    }
}

fn builtin() -> Vec<AgentEntry> {
    let mut work = entry(
        "claude-work",
        Some("claude"),
        "Claude Work",
        "\u{ec82}",
        Some("#af87ff"),
    );
    work.pane_agent = Some("claude-work".into());
    let mut auto = entry(
        "claude-auto",
        Some("claude"),
        "Claude Auto",
        "\u{ec82}",
        Some("#005faf"),
    );
    auto.pane_agent = Some("claude-auto".into());
    vec![
        work,
        auto,
        entry(
            "claude",
            Some("claude"),
            "Claude",
            "\u{ec82}",
            Some("#f5a582"),
        ),
        entry("codex", Some("codex"), "Codex", "\u{ec81}", Some("#48cdb9")),
        entry(
            "agy",
            Some("agy"),
            "Antigravity",
            "\u{f02ad}",
            Some("#8bb5ff"),
        ),
        entry("opencode", Some("opencode"), "OpenCode", "\u{f06a9}", None),
    ]
}

/// `#rrggbb`.
pub fn parse_color(s: &str) -> Option<Color> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let n = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(Color::Rgb(n(0)?, n(2)?, n(4)?))
}

impl Default for AgentStyles {
    fn default() -> Self {
        Self { entries: builtin() }
    }
}

impl AgentStyles {
    /// The built-in entries overlaid with the entries of a config file's
    /// text: an entry with a known `id` overrides the fields it sets, any
    /// other is added.
    pub fn from_toml(text: &str) -> Result<Self, String> {
        let file: File = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut entries = builtin();
        for e in file.agents {
            match entries.iter_mut().find(|o| o.id == e.id) {
                Some(o) => {
                    o.kind = e.kind.or(o.kind.take());
                    o.label = e.label.or(o.label.take());
                    o.pane_agent = e.pane_agent.or(o.pane_agent.take());
                    o.command = e.command.or(o.command.take());
                    o.icon = e.icon.or(o.icon.take());
                    o.color = e.color.or(o.color.take());
                    if !e.processes.is_empty() {
                        o.processes = e.processes;
                    }
                }
                None => entries.push(e),
            }
        }
        Ok(Self { entries })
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

    /// Loads the file; a missing or broken one gives the defaults.
    pub fn load() -> Self {
        Self::default_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|t| Self::from_toml(&t).ok())
            .unwrap_or_default()
    }

    fn entry_for(&self, agent: &str, variant: Option<&str>) -> Option<&AgentEntry> {
        let variant = variant.filter(|v| !v.is_empty());
        variant
            .and_then(|v| {
                self.entries
                    .iter()
                    .find(|e| e.pane_agent.as_deref() == Some(v))
                    .or_else(|| self.entries.iter().find(|e| e.id == v))
            })
            .or_else(|| self.entries.iter().find(|e| e.id == agent))
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|e| e.kind.as_deref() == Some(agent) && e.pane_agent.is_none())
            })
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|e| e.processes.iter().any(|p| p == agent))
            })
    }

    /// The badge of a session: its pane's `@agent` variant first, then the
    /// agent name (an entry id), then the kind.
    pub fn badge(&self, agent: &str, variant: Option<&str>) -> Badge {
        match self.entry_for(agent, variant) {
            Some(e) => Badge {
                icon: e.icon.clone().unwrap_or_else(|| FALLBACK_ICON.into()),
                color: e
                    .color
                    .as_deref()
                    .and_then(parse_color)
                    .unwrap_or(FALLBACK_COLOR),
                label: e.label.clone().unwrap_or_else(|| agent.to_string()),
            },
            None => Badge {
                icon: FALLBACK_ICON.into(),
                color: FALLBACK_COLOR,
                label: agent.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(parse_color("#af87ff"), Some(Color::Rgb(175, 135, 255)));
        assert_eq!(parse_color("af87ff"), None);
        assert_eq!(parse_color("#af87f"), None);
        assert_eq!(parse_color("#zzzzzz"), None);
    }

    #[test]
    fn defaults_without_a_file() {
        let s = AgentStyles::default();
        assert_eq!(s.badge("claude", None).label, "Claude");
        assert_eq!(s.badge("claude", Some("claude-work")).label, "Claude Work");
        assert_eq!(
            s.badge("claude", Some("claude-auto")).color,
            Color::Rgb(0, 95, 175)
        );
        assert_eq!(s.badge("codex", None).color, Color::Rgb(72, 205, 185));
        let unknown = s.badge("mystery", None);
        assert_eq!(unknown.label, "mystery");
        assert_eq!(unknown.color, FALLBACK_COLOR);
    }

    const FILE: &str = r##"
[[agents]]
id = "claude-work"
kind = "claude"
label = "Work"
pane-agent = "cw"
color = "#010203"
icon = "W"
processes = ["claude"]

[[agents]]
id = "claude"
kind = "claude"
label = "Plain"
icon = "C"
processes = ["claude"]

[[agents]]
id = "other"
label = "Other agent"
icon = "O"
processes = ["mimo", "aider"]
"##;

    #[test]
    fn variant_then_name_then_kind() {
        let s = AgentStyles::from_toml(FILE).unwrap();
        // the pane's @agent option selects the variant
        let b = s.badge("claude", Some("cw"));
        assert_eq!((b.label.as_str(), b.icon.as_str()), ("Work", "W"));
        assert_eq!(b.color, Color::Rgb(1, 2, 3));
        // an unknown variant falls back to the agent name
        assert_eq!(s.badge("claude", Some("nope")).label, "Plain");
        // the agent name is an entry id
        assert_eq!(s.badge("claude-work", None).label, "Work");
        // the kind skips entries that are variants
        assert_eq!(s.badge("claude", None).label, "Plain");
        // process names match last
        assert_eq!(s.badge("aider", None).label, "Other agent");
        // fields the file leaves out keep their defaults
        assert_eq!(s.badge("claude", None).color, Color::Rgb(245, 165, 130));
        assert_eq!(s.badge("codex", None).label, "Codex");
    }

    #[test]
    fn bad_file_is_an_error() {
        assert!(AgentStyles::from_toml("agents = 3").is_err());
    }
}
