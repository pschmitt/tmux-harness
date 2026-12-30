//! What Claude Code answers to a typed `/effort` or `/model`, and its effort slider.
//!
//! `/effort <level>` also saves the level as the default. Where `settings.json` cannot be
//! written (Home Manager links it into the Nix store) Claude refuses the whole command. Its
//! slider (`/effort` alone) has a key for this session only, which needs no file: `s`, and
//! Enter at `max`, which is never a default.
//!
//! The answer is in the transcript while Claude is idle. During a turn it is only a notice
//! above the composer, and the slider is nowhere but on the screen.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// From the left of the slider to the right.
const LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

const STEP_MS: u64 = 80;
const STEPS: usize = 25;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Set,
    /// In Claude's words.
    Refused(String),
}

fn outcome(line: &str) -> Option<Outcome> {
    let line = line.trim();
    if line.starts_with("Set effort level to ") || line.starts_with("Set model to ") {
        return Some(Outcome::Set);
    }
    let refused = line.starts_with("Couldn't set ")
        || line.starts_with("Unknown option: ")
        || (line.starts_with("Model '") && line.contains("' not found"));
    refused.then(|| Outcome::Refused(line.chars().take(240).collect()))
}

/// The newest answer in the transcript from the byte `from` on.
pub fn recorded(transcript: &Path, from: u64) -> Option<Outcome> {
    let mut file = std::fs::File::open(transcript).ok()?;
    file.seek(SeekFrom::Start(from)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|line| line.contains("<local-command-stdout>"))
        .filter_map(|line| {
            let record: serde_json::Value = serde_json::from_str(line).ok()?;
            let said = record["content"]
                .as_str()
                .or_else(|| record["message"]["content"].as_str())?;
            let said = said.strip_prefix("<local-command-stdout>")?;
            outcome(said.split("</local-command-stdout>").next()?)
        })
        .next_back()
}

/// The notice right above the composer, which is all there is during a turn.
pub fn notice(screen: &str) -> Option<Outcome> {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let composer = lines
        .iter()
        .rposition(|l| crate::tmux::is_composer_line(l.trim()))?;
    lines[composer.saturating_sub(4)..composer]
        .iter()
        .rev()
        .find_map(|l| outcome(l))
}

/// The open slider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slider {
    pub level: String,
    /// Applies the level to this session only.
    key: &'static str,
}

pub fn slider(screen: &str) -> Option<Slider> {
    let lines: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = &lines[lines.len().saturating_sub(8)..];
    let words: Vec<&str> = tail.iter().flat_map(|l| l.split_whitespace()).collect();
    let words = words.join(" ");
    let key = if words.contains("· s to use this session only") {
        "s"
    } else if words.contains("· enter to use this session only") {
        "Enter"
    } else {
        return None;
    };
    let level = tail.iter().enumerate().find_map(|(n, line)| {
        // A narrow pane has only the level itself
        if let Some(level) = line.trim().strip_prefix('‹') {
            return Some(level.trim_end_matches('›').trim().to_string());
        }
        let at = line.chars().position(|c| c == '▲')?;
        nearest(tail.get(n + 1)?, at)
    })?;
    Some(Slider { level, key })
}

/// The word of `line` whose middle is closest to the column `at`.
fn nearest(line: &str, at: usize) -> Option<String> {
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut gap = true;
    for (column, c) in line.chars().enumerate() {
        if c.is_whitespace() {
            gap = true;
            continue;
        }
        if gap {
            words.push((column, String::new()));
            gap = false;
        }
        words.last_mut()?.1.push(c);
    }
    words
        .into_iter()
        .min_by_key(|(start, word)| (2 * start + word.chars().count()).abs_diff(2 * at + 1))
        .map(|(_, word)| word)
}

/// The pane with the slider.
pub trait SliderPort {
    fn capture(&mut self) -> Result<String, String>;
    fn key(&mut self, key: &str) -> Result<(), String>;
    fn wait(&mut self, ms: u64);
}

pub fn has_level(level: &str) -> bool {
    LEVELS.contains(&level)
}

/// Moves the slider that is about to open to `target` and applies it to this session only.
/// The level is read after every key. On a failure the slider is closed again.
pub fn slide(port: &mut impl SliderPort, target: &str) -> Result<(), String> {
    let result = steer(port, target);
    if result.is_err() && port.capture().is_ok_and(|s| slider(&s).is_some()) {
        port.key("Escape")?;
    }
    result
}

fn steer(port: &mut impl SliderPort, target: &str) -> Result<(), String> {
    let place = |level: &str| LEVELS.iter().position(|l| *l == level);
    let to = place(target).ok_or("the effort slider has no such level")?;
    let mut now = until(port, |s| s.is_some())?
        .flatten()
        .ok_or("the effort slider did not open")?;
    for _ in 0..LEVELS.len() {
        let at = place(&now.level).ok_or_else(|| format!("unknown effort {}", now.level))?;
        if at == to {
            port.key(now.key)?;
            return match until(port, |s| s.is_none())? {
                Some(_) => Ok(()),
                None => Err("the effort slider did not close".into()),
            };
        }
        port.key(if at < to { "Right" } else { "Left" })?;
        now = until(port, |s| s.is_some_and(|s| s.level != now.level))?
            .flatten()
            .ok_or("this model does not have that effort level")?;
    }
    Err("the effort slider did not reach the level".into())
}

/// What the slider shows once that is `right`; `None` when it does not come to that.
fn until(
    port: &mut impl SliderPort,
    right: impl Fn(Option<&Slider>) -> bool,
) -> Result<Option<Option<Slider>>, String> {
    for _ in 0..STEPS {
        let now = slider(&port.capture()?);
        if right(now.as_ref()) {
            return Ok(Some(now));
        }
        port.wait(STEP_MS);
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const IDLE: &str = include_str!("../tests/fixtures/effort/slider_2_1_358.txt");
    const WORKING: &str = include_str!("../tests/fixtures/effort/slider_working_2_1_358.txt");
    const NARROW: &str = include_str!("../tests/fixtures/effort/slider_narrow_2_1_358.txt");
    const MAX: &str = include_str!("../tests/fixtures/effort/slider_max_2_1_358.txt");
    const REFUSED: &str = include_str!("../tests/fixtures/effort/refused_working_2_1_358.txt");
    const SET: &str = include_str!("../tests/fixtures/effort/set_idle_2_1_358.txt");

    #[test]
    fn reads_the_slider() {
        for (screen, level, key) in [
            (IDLE, "xhigh", "s"),
            (WORKING, "xhigh", "s"),
            (NARROW, "xhigh", "s"),
            (MAX, "max", "Enter"),
        ] {
            let level = level.to_string();
            assert_eq!(slider(screen), Some(Slider { level, key }), "{screen}");
        }
        for screen in [REFUSED, SET, "", "· s to use this session only"] {
            assert_eq!(slider(screen), None, "{screen}");
        }
        let labels = "     low     medium     high     xhigh      max";
        for (word, level) in LEVELS.iter().map(|l| (labels.find(l).unwrap(), l)) {
            assert_eq!(nearest(labels, word + 1).as_deref(), Some(*level));
        }
    }

    #[test]
    fn reads_the_notice_of_a_turn() {
        let Some(Outcome::Refused(why)) = notice(REFUSED) else {
            panic!("no refusal in {REFUSED}");
        };
        assert!(why.starts_with("Couldn't set effort level: "), "{why}");
        // What was answered before stays on the screen: the transcript has that
        assert_eq!(notice(SET), None);
        assert_eq!(notice(""), None);
        assert_eq!(
            notice("Set effort level to medium (this session only)\n────\n❯ \n────"),
            Some(Outcome::Set)
        );
    }

    #[test]
    fn reads_the_answer_in_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let old = r#"{"type":"user","message":{"content":"<local-command-stdout>Set effort level to low</local-command-stdout>"}}"#;
        let from = old.len() as u64 + 1;
        let with = |new: &str| {
            std::fs::write(&path, format!("{old}\n{new}\n")).unwrap();
            recorded(&path, from)
        };
        assert_eq!(with(""), None);
        assert_eq!(recorded(&path, 0), Some(Outcome::Set));
        assert_eq!(
            with(
                r#"{"type":"system","subtype":"local_command","content":"<local-command-stdout>Model 'x' not found</local-command-stdout>"}"#
            ),
            Some(Outcome::Refused("Model 'x' not found".into()))
        );
        // A prompt that quotes one is none
        assert_eq!(
            with(
                r#"{"type":"user","message":{"content":"why <local-command-stdout>Couldn't set effort level"}}"#
            ),
            None
        );
        assert_eq!(recorded(&dir.path().join("none"), 0), None);
    }

    struct Fake {
        level: Option<usize>,
        levels: usize,
        keys: Vec<String>,
    }
    impl SliderPort for Fake {
        fn capture(&mut self) -> Result<String, String> {
            Ok(match self.level {
                Some(n) => format!(
                    "‹ {} ›\n←/→ · {} to use this\nsession only",
                    LEVELS[n],
                    if n == 4 { "enter" } else { "s" }
                ),
                None => "❯ ".into(),
            })
        }
        fn key(&mut self, key: &str) -> Result<(), String> {
            self.keys.push(key.into());
            self.level = match (key, self.level) {
                ("Right", Some(n)) => Some((n + 1).min(self.levels - 1)),
                ("Left", Some(n)) => Some(n.saturating_sub(1)),
                _ => None,
            };
            Ok(())
        }
        fn wait(&mut self, _: u64) {}
    }

    #[test]
    fn slides_to_a_level_for_this_session_only() {
        let run = |level, levels, target| {
            let mut fake = Fake {
                level,
                levels,
                keys: Vec::new(),
            };
            (slide(&mut fake, target).is_ok(), fake.keys.join(" "))
        };
        assert_eq!(
            run(Some(1), 5, "max"),
            (true, "Right Right Right Enter".into())
        );
        assert_eq!(run(Some(3), 5, "low"), (true, "Left Left Left s".into()));
        assert_eq!(run(Some(2), 5, "high"), (true, "s".into()));
        assert_eq!(run(Some(4), 5, "xhigh"), (true, "Left s".into()));
        // Never Enter below `max`, which saves; and it does not stay open
        assert_eq!(run(Some(2), 3, "max"), (false, "Right Escape".into()));
        assert_eq!(run(Some(2), 5, "auto"), (false, "Escape".into()));
        assert_eq!(run(None, 5, "low"), (false, String::new()));
    }
}
