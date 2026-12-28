//! Handing a prompt to the turn that runs, not to the one after it: the key each agent has for it,
//! as its user bound it. See "Sending now" in `docs/design.md`.

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::Serialize;
use serde_json::Value;

use crate::model::AgentKind;

/// What a client can do with the prompts that wait in the agent's queue (`sendNow` of the
/// `state` frame).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub enum SendNow {
    /// One key hands over all of them.
    All {
        /// It may interrupt what the agent is writing.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        interrupts: bool,
    },
    /// Each by itself: the ids in the order of `queue`, `null` where there is nothing to do.
    Each { ids: Vec<Option<String>> },
}

/// What a client can take back out of the agent's queue, to edit it (`takeBack` of the `state`
/// frame).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "scope", rename_all = "lowercase")]
pub enum TakeBack {
    /// One key takes all of them.
    All,
    /// Each by itself: the ids in the order of `queue`, `null` where it cannot be done.
    Each { ids: Vec<Option<String>> },
}

/// How a prompt typed into the composer is sent right away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowKey {
    /// What to press, as `tmux send-keys` takes it.
    pub keys: Vec<String>,
    /// Plain Enter does that here already: no key hands over what waits.
    pub immediate: bool,
}

impl NowKey {
    fn enter() -> Self {
        Self {
            keys: vec!["Enter".into()],
            immediate: true,
        }
    }
}

/// The key for `agent`, whose transcript is at `transcript` (it tells which configuration
/// directory the agent runs with). An error says why there is none.
pub fn now_key(agent: AgentKind, transcript: &str) -> Result<NowKey, String> {
    match agent {
        AgentKind::Claude => {
            let dir = config_dir(transcript, 3, ".claude");
            claude_key(read_cached(&dir.join("keybindings.json")).as_deref())
        }
        AgentKind::Agy => {
            let dir = config_dir(transcript, 5, ".gemini/antigravity-cli");
            agy_key(
                read_cached(&dir.join("keybindings.json")).as_deref(),
                read_cached(&dir.join("settings.json")).as_deref(),
            )
        }
        // Enter steers the running turn in their TUIs
        AgentKind::Codex | AgentKind::Opencode => Ok(NowKey::enter()),
    }
}

/// The key that takes everything in the queue of `agent` back into its empty composer. An error
/// says why there is none.
pub fn take_back_key(agent: AgentKind, transcript: &str) -> Result<Vec<String>, String> {
    match agent {
        AgentKind::Claude => {
            let dir = config_dir(transcript, 3, ".claude");
            claude_up(read_cached(&dir.join("keybindings.json")).as_deref())
        }
        AgentKind::Agy => {
            let dir = config_dir(transcript, 5, ".gemini/antigravity-cli");
            agy_up(read_cached(&dir.join("keybindings.json")).as_deref())
        }
        AgentKind::Codex | AgentKind::Opencode => {
            Err("the queue is only reachable through the agent's server".into())
        }
    }
}

/// Claude's Up, unless its user gave it to something else in the chat.
fn claude_up(bindings: Option<&str>) -> Result<Vec<String>, String> {
    let file: Value = bindings
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or_default();
    let blocks = file["bindings"].as_array();
    let other = blocks.into_iter().flatten().any(|b| {
        b["context"] == "Chat"
            && b["bindings"]
                .get("up")
                .is_some_and(|a| a != "history:previous")
    });
    if other {
        return Err("Up is bound to something else in Claude's keybindings.json".into());
    }
    Ok(vec!["Up".into()])
}

/// agy's `navigation.up`.
fn agy_up(bindings: Option<&str>) -> Result<Vec<String>, String> {
    let file: Value = bindings
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or_default();
    let keys = match file.get("navigation.up") {
        None => tmux_chord("up"),
        Some(bound) => bound
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(tmux_chord),
    };
    keys.ok_or_else(|| {
        "no key that a terminal can send is bound to navigation.up in agy's keybindings.json".into()
    })
}

/// `up` levels above the transcript, else `fallback` in the home directory.
fn config_dir(transcript: &str, up: usize, fallback: &str) -> PathBuf {
    Path::new(transcript)
        .ancestors()
        .nth(up)
        .filter(|d| !transcript.is_empty() && !d.as_os_str().is_empty())
        .map_or_else(
            || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback),
            Path::to_path_buf,
        )
}

type Stamp = (u64, u64, i64, i64, u64);

/// The file's text, read again only when it changed.
fn read_cached(path: &Path) -> Option<String> {
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, (Stamp, String)>>> =
        LazyLock::new(Default::default);
    let m = std::fs::metadata(path).ok()?;
    // Files from a package store keep their time: the inode tells
    let stamp = (m.dev(), m.ino(), m.mtime(), m.mtime_nsec(), m.len());
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((then, text)) = cache.get(path)
        && *then == stamp
    {
        return Some(text.clone());
    }
    let text = std::fs::read_to_string(path).ok()?;
    cache.insert(path.to_path_buf(), (stamp, text.clone()));
    Some(text)
}

/// A key of a keybindings file (`alt+m`) as `tmux send-keys` takes it. `None` for one that a
/// terminal cannot be told apart from another (Ctrl Enter is Enter there).
fn tmux_key(stroke: &str) -> Option<String> {
    let lower = stroke.trim().to_ascii_lowercase();
    let mut parts: Vec<&str> = lower.split('+').collect();
    let key = parts.pop().filter(|k| !k.is_empty())?;
    let (mut ctrl, mut alt, mut shift) = (false, false, false);
    for m in parts {
        match m {
            "ctrl" | "control" => ctrl = true,
            "alt" | "opt" | "option" | "meta" => alt = true,
            "shift" => shift = true,
            _ => return None,
        }
    }
    let name = match key {
        "enter" | "return" => "Enter".into(),
        "tab" => "Tab".into(),
        "esc" | "escape" => "Escape".into(),
        "space" => "Space".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "backspace" => "BSpace".into(),
        "delete" => "DC".into(),
        "pgup" | "pageup" => "PPage".into(),
        "pgdown" | "pagedown" => "NPage".into(),
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => f.to_uppercase(),
        c if c.chars().count() == 1 => {
            if shift && !ctrl {
                shift = false;
                c.to_uppercase()
            } else {
                c.into()
            }
        }
        _ => return None,
    };
    // These need the extended keys a terminal does not send
    if (ctrl && shift) || (name == "Enter" && (ctrl || shift)) {
        return None;
    }
    let mut out = String::new();
    for (on, prefix) in [(ctrl, "C-"), (alt, "M-"), (shift, "S-")] {
        if on {
            out.push_str(prefix);
        }
    }
    out.push_str(&name);
    Some(out)
}

/// A chord (`ctrl+x ctrl+s`): the keys one after the other.
fn tmux_chord(chord: &str) -> Option<Vec<String>> {
    let keys: Option<Vec<String>> = chord.split_whitespace().map(tmux_key).collect();
    keys.filter(|k| !k.is_empty())
}

/// Claude's `chat:sendNow`: what the user bound to it, else its default chord.
fn claude_key(bindings: Option<&str>) -> Result<NowKey, String> {
    const ACTION: &str = "chat:sendNow";
    const DEFAULTS: [&str; 2] = ["ctrl+enter", "ctrl+x ctrl+s"];
    let file: Value = bindings
        .and_then(|b| serde_json::from_str(b).ok())
        .unwrap_or_default();
    let mut user: Vec<(String, bool)> = Vec::new();
    for block in file["bindings"].as_array().into_iter().flatten() {
        if block["context"] != "Chat" {
            continue;
        }
        for (key, action) in block["bindings"].as_object().into_iter().flatten() {
            user.push((key.to_ascii_lowercase(), action == ACTION));
        }
    }
    let bound = user
        .iter()
        .filter(|(_, ours)| *ours)
        .map(|(k, _)| k.as_str());
    let defaults = DEFAULTS
        .into_iter()
        .filter(|d| !user.iter().any(|(k, _)| k == d));
    bound
        .chain(defaults)
        .find_map(tmux_chord)
        .map(|keys| NowKey {
            keys,
            immediate: false,
        })
        .ok_or_else(|| {
            "no key that a terminal can send is bound to chat:sendNow in Claude's keybindings.json"
                .into()
        })
}

/// agy's `prompt.submit_alternate` (Alt M), which sends the opposite way of the setting
/// `queuedMessages`: with `send-immediately` it is Enter that sends at once.
fn agy_key(bindings: Option<&str>, settings: Option<&str>) -> Result<NowKey, String> {
    let json = |text: Option<&str>| -> Value {
        text.and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or_default()
    };
    if json(settings)["queuedMessages"] == "send-immediately" {
        return Ok(NowKey::enter());
    }
    let file = json(bindings);
    let keys = match file.get("prompt.submit_alternate") {
        None => tmux_chord("alt+m"),
        Some(bound) => bound
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find_map(tmux_chord),
    };
    keys.map(|keys| NowKey {
        keys,
        immediate: false,
    })
    .ok_or_else(|| {
        "no key that a terminal can send is bound to prompt.submit_alternate in agy's keybindings.json"
            .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(k: Result<NowKey, String>) -> Vec<String> {
        k.unwrap().keys
    }

    #[test]
    fn keys_as_tmux_takes_them() {
        assert_eq!(tmux_key("alt+m").as_deref(), Some("M-m"));
        assert_eq!(tmux_key("Ctrl+X").as_deref(), Some("C-x"));
        assert_eq!(tmux_key("shift+k").as_deref(), Some("K"));
        assert_eq!(tmux_key("alt+enter").as_deref(), Some("M-Enter"));
        assert_eq!(tmux_key("f5").as_deref(), Some("F5"));
        for no in [
            "ctrl+enter",
            "shift+enter",
            "ctrl+shift+a",
            "cmd+k",
            "",
            "ctrl+",
        ] {
            assert_eq!(tmux_key(no), None, "{no}");
        }
    }

    #[test]
    fn claude_as_bound() {
        assert_eq!(keys(claude_key(None)), ["C-x", "C-s"]);
        assert_eq!(keys(claude_key(Some("not json"))), ["C-x", "C-s"]);
        let own = r#"{"bindings":[{"context":"Chat","bindings":{"meta+s":"chat:sendNow"}}]}"#;
        assert_eq!(keys(claude_key(Some(own))), ["M-s"]);
        let gone = r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+x ctrl+s":null}}]}"#;
        assert!(claude_key(Some(gone)).is_err());
        let other = r#"{"bindings":[{"context":"Global","bindings":{"ctrl+x ctrl+s":null}}]}"#;
        assert_eq!(keys(claude_key(Some(other))), ["C-x", "C-s"]);
    }

    #[test]
    fn agy_as_bound_and_set() {
        assert_eq!(keys(agy_key(None, None)), ["M-m"]);
        let bound = r#"{"prompt.submit_alternate":["ctrl+enter","alt+s"]}"#;
        assert_eq!(keys(agy_key(Some(bound), Some("{}"))), ["M-s"]);
        assert!(agy_key(Some(r#"{"prompt.submit_alternate":[]}"#), None).is_err());
        let at_once = agy_key(
            Some(bound),
            Some(r#"{"queuedMessages":"send-immediately"}"#),
        );
        assert_eq!(at_once, Ok(NowKey::enter()));
    }

    #[test]
    fn up_takes_the_queue_back() {
        assert_eq!(claude_up(None).unwrap(), ["Up"]);
        let own =
            r#"{"bindings":[{"context":"Chat","bindings":{"ctrl+e":"chat:externalEditor"}}]}"#;
        assert_eq!(claude_up(Some(own)).unwrap(), ["Up"]);
        let gone = r#"{"bindings":[{"context":"Chat","bindings":{"up":null}}]}"#;
        assert!(claude_up(Some(gone)).is_err());
        assert_eq!(agy_up(None).unwrap(), ["Up"]);
        let bound = r#"{"navigation.up":["ctrl+p","up"]}"#;
        assert_eq!(agy_up(Some(bound)).unwrap(), ["C-p"]);
        assert!(agy_up(Some(r#"{"navigation.up":[]}"#)).is_err());
        assert!(take_back_key(AgentKind::Codex, "").is_err());
    }

    #[test]
    fn the_configuration_is_the_one_of_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let bindings = r#"{"bindings":[{"context":"Chat","bindings":{"alt+s":"chat:sendNow"}}]}"#;
        std::fs::write(dir.path().join("keybindings.json"), bindings).unwrap();
        let transcript = dir.path().join("projects/p/s.jsonl");
        let key = now_key(AgentKind::Claude, transcript.to_str().unwrap());
        assert_eq!(keys(key), ["M-s"]);
        std::fs::write(dir.path().join("keybindings.json"), "{}").unwrap();
        let key = now_key(AgentKind::Claude, transcript.to_str().unwrap());
        assert_eq!(keys(key), ["C-x", "C-s"]);
    }

    #[test]
    fn the_frame() {
        let each = SendNow::Each {
            ids: vec![Some("a".into()), None],
        };
        assert_eq!(
            serde_json::to_value(each).unwrap(),
            serde_json::json!({"scope": "each", "ids": ["a", null]})
        );
        let one = TakeBack::Each {
            ids: vec![None, Some("b".into())],
        };
        assert_eq!(
            serde_json::to_value(one).unwrap(),
            serde_json::json!({"scope": "each", "ids": [null, "b"]})
        );
        assert_eq!(
            serde_json::to_value(TakeBack::All).unwrap(),
            serde_json::json!({"scope": "all"})
        );
        let all = SendNow::All { interrupts: false };
        assert_eq!(
            serde_json::to_value(all).unwrap(),
            serde_json::json!({"scope": "all"})
        );
    }
}
