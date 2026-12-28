//! What waits in agy's queue. agy tells nobody, but writes each prompt to its `history.jsonl` when it
//! is submitted, and to the conversation's transcript when it is its turn: what is only in the
//! first waits. Whether anything waits at all the screen says (its hint about queued messages): a
//! prompt that was taken back to edit it stays in the history.
//!
//! Both files are read only while something waits, and then only what was added.
//!
//! The history also has the slash commands: a `/model` or `/effort` shows there at once, in the
//! transcript only with the first answer of the next turn ([`AgyChoice`]).

use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::activity::{agy_effort, parse_rfc3339_ms};
use crate::facts::queue_texts;
use crate::model::SessionInfo;
use crate::tmux::{valid_effort, valid_model};
use crate::transcript::{clean_agy_user_input, is_injected_agy_input};

/// How much of the end of a file is read at first.
const TAIL: u64 = 1024 * 1024;
/// The hint may come this much later than the history's record (milliseconds).
const LATE: u64 = 5000;

/// A file that grows by lines.
#[derive(Default)]
struct Lines {
    path: PathBuf,
    inode: u64,
    offset: u64,
}

impl Lines {
    /// The whole lines added since the last call; at first those of the end of the file. The flag
    /// says that they are of another file than before.
    fn added(&mut self, path: &Path) -> std::io::Result<(bool, String)> {
        let mut file = std::fs::File::open(path)?;
        let meta = file.metadata()?;
        let fresh = self.path != path || self.inode != meta.ino() || meta.len() < self.offset;
        if fresh {
            *self = Self {
                path: path.to_path_buf(),
                inode: meta.ino(),
                offset: meta.len().saturating_sub(TAIL),
            };
        }
        let cut = fresh && self.offset > 0;
        if meta.len() == self.offset {
            return Ok((fresh, String::new()));
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        file.take(meta.len() - self.offset).read_to_end(&mut buf)?;
        let end = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        self.offset += end as u64;
        // The first line may have begun before
        let start = if cut {
            buf[..end]
                .iter()
                .position(|b| *b == b'\n')
                .map_or(end, |i| i + 1)
        } else {
            0
        };
        Ok((
            fresh,
            String::from_utf8_lossy(&buf[start..end]).into_owned(),
        ))
    }
}

struct Prompt {
    text: String,
    /// Unix milliseconds.
    at: u64,
}

#[derive(Default)]
pub struct AgyQueue {
    history: Lines,
    transcript: Lines,
    /// The prompts of the conversation that were not delivered yet, oldest first.
    left: Vec<Prompt>,
    delivered: Vec<Prompt>,
    /// Nothing waited then (Unix milliseconds): what is older is gone.
    empty_at: u64,
}

fn words(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A prompt of the conversation `id` in agy's history; `None` for a slash command.
fn submitted(line: &str, id: &str) -> Option<Prompt> {
    if !line.contains(id) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["conversationId"] != id || v["type"] == "slash_command" {
        return None;
    }
    let at = &v["timestamp"];
    Some(Prompt {
        text: v["display"].as_str()?.trim().to_string(),
        at: at.as_u64().or_else(|| at.as_str()?.parse().ok())?,
    })
}

fn delivery(line: &str) -> Option<Prompt> {
    if !line.contains("USER_INPUT") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v["type"] != "USER_INPUT" || is_injected_agy_input(&v) {
        return None;
    }
    Some(Prompt {
        text: words(&clean_agy_user_input(v["content"].as_str()?)),
        at: parse_rfc3339_ms(v["created_at"].as_str()?)?,
    })
}

/// The conversation of a transcript, and agy's directory:
/// `…/antigravity-cli/brain/<conversation>/.system_generated/logs/transcript.jsonl`
fn place(transcript: &Path) -> Option<(&str, &Path)> {
    let mut above = transcript.ancestors().skip(3);
    let id = above.next()?.file_name()?.to_str()?;
    Some((id, above.nth(1)?))
}

/// The model and effort last chosen in a conversation with `/model` or `/effort`, until an answer
/// comes from another model than before. The turn that runs goes on with the old one.
#[derive(Default)]
pub struct AgyChoice {
    history: Lines,
    model: Option<String>,
    effort: Option<String>,
    /// The model that answered last when the choice was made.
    before: Option<String>,
}

impl AgyChoice {
    /// Reads what was added to the history; `answered`: the model of the last answer. True when
    /// the choice is another one now.
    pub fn poll(&mut self, transcript: &str, answered: Option<&str>) -> bool {
        let Some((id, home)) = place(Path::new(transcript)) else {
            return false;
        };
        let Ok((another, lines)) = self.history.added(&home.join("history.jsonl")) else {
            return false;
        };
        let old = (self.model.clone(), self.effort.clone());
        if another || self.before.as_deref() != answered {
            self.model = None;
            self.effort = None;
        }
        self.before = answered.map(str::to_string);
        // Which of the older commands still count is not known once something has answered
        if !another || answered.is_none() {
            for line in lines.lines() {
                self.command(line, id);
            }
        }
        old != (self.model.clone(), self.effort.clone())
    }

    fn command(&mut self, line: &str, id: &str) {
        if !line.contains("slash_command") || !line.contains(id) {
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        if v["conversationId"] != id || v["type"] != "slash_command" {
            return;
        }
        let mut said = v["display"].as_str().unwrap_or_default().split_whitespace();
        match (said.next(), said.next()) {
            (Some("/model"), Some(model)) if valid_model(model) => {
                self.model = Some(model.to_string());
                self.effort = agy_effort(model).map(str::to_string);
            }
            (Some("/effort"), Some(effort)) if valid_effort(effort) => {
                self.effort = Some(effort.to_string());
                // agy has a model id for each effort
                let model = self.model.as_deref().or(self.before.as_deref());
                self.model = model.map(|m| match agy_effort(m) {
                    Some(level) => format!("{}{effort}", &m[..m.len() - level.len()]),
                    None => m.to_string(),
                });
            }
            // A menu, which does not say what was chosen
            (Some("/model" | "/effort"), _) => {
                self.model = None;
                self.effort = None;
            }
            _ => {}
        }
    }

    /// Lays the choice over a session that has the model of its last answer.
    pub fn apply(&self, session: &mut SessionInfo) {
        self.lay_over(&mut session.model, &mut session.live.effort);
    }

    fn lay_over(&self, model: &mut Option<String>, effort: &mut Option<String>) {
        if *model != self.before {
            return;
        }
        if self.model.is_some() {
            *model = self.model.clone();
        }
        if self.model.is_some() || self.effort.is_some() {
            *effort = self.effort.clone();
        }
    }
}

impl AgyQueue {
    /// The prompts that wait, oldest first. `waiting`: the screen says that some do; `now` in Unix
    /// milliseconds. Empty also when the files do not tell.
    pub fn poll(&mut self, transcript: &str, waiting: bool, now: u64) -> Vec<String> {
        if !waiting {
            self.empty_at = self.empty_at.max(now.saturating_sub(LATE));
            return Vec::new();
        }
        let transcript = Path::new(transcript);
        let Some((id, home)) = place(transcript) else {
            return Vec::new();
        };
        let Ok((another, lines)) = self.transcript.added(transcript) else {
            return Vec::new();
        };
        if another {
            self.delivered.clear();
            self.left.clear();
            self.history = Lines::default();
        }
        self.delivered.extend(lines.lines().filter_map(delivery));
        let Ok((another, lines)) = self.history.added(&home.join("history.jsonl")) else {
            return Vec::new();
        };
        if another {
            self.left.clear();
        }
        self.left
            .extend(lines.lines().filter_map(|l| submitted(l, id)));
        for d in std::mem::take(&mut self.delivered) {
            self.deliver(&d);
        }
        self.left.retain(|p| p.at >= self.empty_at);
        queue_texts(self.left.iter().map(|p| p.text.clone()))
    }

    /// What waits, whole, as of the last [`Self::poll`].
    pub fn whole(&self) -> Vec<String> {
        self.left.iter().map(|p| p.text.clone()).collect()
    }

    /// Everything was taken back to edit it: the history keeps that, so nothing up to `now` counts.
    pub fn taken_back(&mut self, now: u64) {
        self.left.clear();
        self.empty_at = self.empty_at.max(now + 1);
    }

    /// Takes out what `d` delivered, one prompt or several in one, and what was before it: the
    /// queue is worked off in order.
    fn deliver(&mut self, d: &Prompt) {
        let mut rest = d.text.as_str();
        let mut gone = 0;
        // The transcript has whole seconds
        for (n, p) in self.left.iter().enumerate() {
            if p.at > d.at + 1000 {
                break;
            }
            let text = words(&p.text);
            let Some(after) = rest.strip_prefix(text.as_str()) else {
                continue;
            };
            if text.is_empty() || !(after.is_empty() || after.starts_with(' ')) {
                continue;
            }
            gone = n + 1;
            rest = after.trim_start();
            if rest.is_empty() {
                break;
            }
        }
        self.left.drain(..gone);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("brain/c1/.system_generated/logs")).unwrap();
            let home = Self(dir);
            home.add("history.jsonl", "");
            home.add(Self::LOG, "");
            home
        }
        const LOG: &str = "brain/c1/.system_generated/logs/transcript.jsonl";
        fn add(&self, name: &str, line: &str) {
            let mut options = std::fs::OpenOptions::new();
            let file = options
                .create(true)
                .append(true)
                .open(self.0.path().join(name));
            file.unwrap().write_all(line.as_bytes()).unwrap();
        }
        fn submit(&self, id: &str, text: &str, second: u64) {
            let v = json!({"display": text, "timestamp": (second * 1000 + 351).to_string(),
                "workspace": "/w", "conversationId": id});
            self.add("history.jsonl", &format!("{v}\n"));
        }
        fn deliver(&self, source: &str, text: &str, second: u64) {
            let content = format!(
                "<USER_REQUEST>\n{text}\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nx\n</ADDITIONAL_METADATA>"
            );
            let v = json!({"step_index": 1, "type": "USER_INPUT", "source": source,
                "created_at": format!("1970-01-01T00:00:{second:02}Z"), "content": content});
            self.add(Self::LOG, &format!("{v}\n"));
        }
        fn poll(&self, queue: &mut AgyQueue, waiting: bool, second: u64) -> Vec<String> {
            let path = self.0.path().join(Self::LOG);
            queue.poll(path.to_str().unwrap(), waiting, second * 1000)
        }
    }

    #[test]
    fn what_was_taken_back_does_not_wait() {
        let home = Home::new();
        let mut q = AgyQueue::default();
        home.submit("c1", "one", 2);
        home.submit("c1", "two", 3);
        assert_eq!(home.poll(&mut q, true, 4), ["one", "two"]);
        assert_eq!(q.whole(), ["one", "two"]);
        q.taken_back(4000);
        // The screen's next look says that nothing waits, then another one does
        assert!(home.poll(&mut q, false, 5).is_empty());
        home.submit("c1", "two, edited", 6);
        assert_eq!(home.poll(&mut q, true, 7), ["two, edited"]);
    }

    #[test]
    fn what_was_submitted_and_not_delivered_waits() {
        let home = Home::new();
        let mut q = AgyQueue::default();
        home.submit("c1", "Fix the\nparser", 1);
        home.deliver("USER_EXPLICIT", "Fix the\nparser", 1);
        home.submit("c1", "hi", 3);
        home.submit("c2", "Elsewhere", 4);
        let v = json!({"display": "/model", "timestamp": "4000", "conversationId": "c1", "type": "slash_command"});
        home.add("history.jsonl", &format!("{v}\n"));
        home.submit("c1", "hi", 5);
        home.submit("c1", "And  the docs", 6);
        assert_eq!(home.poll(&mut q, true, 7), ["hi", "hi", "And  the docs"]);
        // Concord's or a background task's is none of the user's
        home.deliver("SYSTEM_SDK", "hi", 8);
        assert_eq!(home.poll(&mut q, true, 8).len(), 3);
        home.deliver("USER_EXPLICIT", "hi", 9);
        assert_eq!(home.poll(&mut q, true, 9), ["hi", "And  the docs"]);
        // Several at once
        home.deliver("USER_EXPLICIT", "hi\nAnd the docs", 10);
        assert!(home.poll(&mut q, true, 10).is_empty());
    }

    #[test]
    fn a_chosen_model_counts_until_another_one_answers() {
        let home = Home::new();
        let path = home.0.path().join(Home::LOG);
        let path = path.to_str().unwrap();
        let say = |id: &str, text: &str| {
            let v = json!({"display": text, "timestamp": 1_798_397_834_590_u64,
                "workspace": "/w", "conversationId": id, "type": "slash_command"});
            home.add("history.jsonl", &format!("{v}\n"));
        };
        let shown = |c: &AgyChoice, model: Option<&str>| {
            let mut effort = model.and_then(agy_effort).map(str::to_string);
            let mut model = model.map(str::to_string);
            c.lay_over(&mut model, &mut effort);
            (model, effort)
        };
        let is = |m: &str, e: &str| (Some(m.to_string()), Some(e.to_string()));
        let low = Some("claude-sonnet-5-5-low");

        // Before the first answer: what was chosen so far counts
        say("c1", "/effort high");
        let mut c = AgyChoice::default();
        assert!(c.poll(path, None));
        assert_eq!(shown(&c, None), (None, Some("high".into())));
        assert!(c.poll(path, low));
        assert_eq!(shown(&c, low), is("claude-sonnet-5-5-low", "low"));

        // The running turn answers on with the old one
        say("c2", "/effort max");
        say("c1", "/effort medium");
        assert!(c.poll(path, low));
        assert!(!c.poll(path, low));
        assert_eq!(shown(&c, low), is("claude-sonnet-5-5-medium", "medium"));
        let medium = Some("claude-sonnet-5-5-medium");
        // The summary may be ahead of the poll
        assert_eq!(shown(&c, medium), is("claude-sonnet-5-5-medium", "medium"));
        c.poll(path, medium);
        assert_eq!(shown(&c, medium), is("claude-sonnet-5-5-medium", "medium"));

        say("c1", "/model gemini-pro-orchestrator");
        c.poll(path, medium);
        let orchestrator = (Some("gemini-pro-orchestrator".to_string()), None);
        assert_eq!(shown(&c, medium), orchestrator);
        say("c1", "/model");
        c.poll(path, medium);
        assert_eq!(shown(&c, medium), is("claude-sonnet-5-5-medium", "medium"));

        // After a restart of the daemon the old commands say nothing about a later answer
        let mut c = AgyChoice::default();
        assert!(!c.poll(path, low));
        assert_eq!(shown(&c, low), is("claude-sonnet-5-5-low", "low"));
    }

    #[test]
    fn a_prompt_taken_back_to_edit_it_waits_no_more() {
        let home = Home::new();
        let mut q = AgyQueue::default();
        home.submit("c1", "Fix it", 10);
        assert_eq!(home.poll(&mut q, true, 11), ["Fix it"]);
        assert!(home.poll(&mut q, false, 20).is_empty());
        home.submit("c1", "Fix it now", 30);
        assert_eq!(home.poll(&mut q, true, 31), ["Fix it now"]);
        // The hint comes a moment after the record
        assert!(home.poll(&mut q, false, 40).is_empty());
        home.submit("c1", "Next", 41);
        assert!(home.poll(&mut q, false, 42).is_empty());
        assert_eq!(home.poll(&mut q, true, 43), ["Next"]);
    }

    #[test]
    fn half_a_line_waits_for_the_rest_and_other_paths_say_nothing() {
        let home = Home::new();
        let mut q = AgyQueue::default();
        let line = json!({"display": "Fix it", "timestamp": "1000", "conversationId": "c1"});
        let line = line.to_string();
        home.add("history.jsonl", &line[..20]);
        assert!(home.poll(&mut q, true, 1).is_empty());
        home.add("history.jsonl", &format!("{}\n", &line[20..]));
        assert_eq!(home.poll(&mut q, true, 1), ["Fix it"]);
        assert!(q.poll("", true, 1).is_empty());
        assert!(q.poll("/x/transcript.jsonl", true, 1).is_empty());
    }
}
