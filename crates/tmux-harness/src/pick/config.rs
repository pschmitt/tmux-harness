//! Agent icons, colours and labels for the picker, from the config file that
//! the daemon reads too (`tmux_harness_core::config`).

use ratatui::style::Color;
use tmux_harness_core::config::AgentConfig;

/// How a session's agent is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub icon: String,
    pub color: Color,
    pub label: String,
}

#[derive(Clone, Debug, Default)]
pub struct AgentStyles {
    config: AgentConfig,
}

const FALLBACK_ICON: &str = "\u{f06a9}";
const FALLBACK_COLOR: Color = Color::Rgb(145, 155, 183);

/// `#rrggbb`.
pub fn parse_color(s: &str) -> Option<Color> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let n = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(Color::Rgb(n(0)?, n(2)?, n(4)?))
}

impl AgentStyles {
    #[cfg(test)]
    pub fn from_toml(text: &str) -> Result<Self, String> {
        Ok(Self {
            config: AgentConfig::from_toml(text)?,
        })
    }

    /// Loads the config file; a missing or broken one gives the defaults.
    pub fn load() -> Self {
        Self {
            config: AgentConfig::load(),
        }
    }

    /// The badge of a listed session. A remote session brings the look its
    /// own daemon reports; what that leaves out comes from the local config.
    pub fn badge_of(&self, s: &super::state::Session, variant: Option<&str>) -> Badge {
        let mut b = self.badge(&s.agent, variant);
        if !s.host.is_empty() {
            if let Some(icon) = s.icon.clone().filter(|i| !i.is_empty()) {
                b.icon = icon;
            }
            if let Some(c) = s.color.as_deref().and_then(parse_color) {
                b.color = c;
            }
            if let Some(l) = s.label.clone().filter(|l| !l.is_empty()) {
                b.label = l;
            }
        }
        b
    }

    /// The badge of a session: its pane's `@agent` variant first, then the
    /// agent name (an entry id), then the kind.
    pub fn badge(&self, agent: &str, variant: Option<&str>) -> Badge {
        match self.config.resolve(agent, None, variant, None) {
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
