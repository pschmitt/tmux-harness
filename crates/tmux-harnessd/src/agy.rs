//! What agy's hooks and its OSC 7501 reports say about a pane beyond the state: the questions of
//! `ask_question`, and what a block is about.
//!
//! The hooks are the authority on working and done. An OSC report counts for what they do not
//! tell: that agy is blocked (its own permission prompt fires no hook), and that the block is
//! over. Its `working` means less than the hooks' (it stays while a background task runs, also
//! after `Stop`), so it is not taken as one.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use tmux_harness_core::agy_question::{self, Port};
use tmux_harness_core::agy_queue::{AgyChoice, AgyQueue};
use tmux_harness_core::model::{Dialog, QuestionAnswer, SessionInfo};
use tmux_harness_core::send::paste_text;

use crate::hub::Hub;
use crate::permissions::Respond;
use crate::tmux;

#[derive(Default)]
struct Pane {
    /// A hook of agy arrived: the hooks work.
    hooked: bool,
    question: Option<Dialog>,
    /// The question was reported blocked by OSC 7501; the next other report ends it.
    question_blocked: bool,
    /// What the last `blocked` report was about.
    block: Option<Dialog>,
}

#[derive(Default)]
pub struct Agy {
    panes: Mutex<HashMap<String, Pane>>,
    queues: Mutex<HashMap<String, AgyQueue>>,
    choices: Mutex<HashMap<String, AgyChoice>>,
}

/// The dialog of a `blocked` report: its message, without options (the screen has those).
fn block_dialog(event: &Value) -> Option<Dialog> {
    let text = |k: &str| {
        event
            .get(k)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    };
    let message = text("message")?;
    let title = match text("kind") {
        Some("auth") => "Sign-in",
        Some("permission") => "Permission",
        _ => "Question",
    };
    Some(
        Dialog {
            title: Some(title.into()),
            question: message.to_string(),
            ..Default::default()
        }
        .with_content_id(),
    )
}

impl Agy {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pane>> {
        self.panes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Folds an event of the pane. False when it must not move the session's state (whose
    /// current value is `state`).
    pub fn on_event(&self, pane: &str, event: &Value, state: Option<&str>) -> bool {
        let mut panes = self.lock();
        let p = panes.entry(pane.to_string()).or_default();
        let osc = event.get("hook_event_name").and_then(Value::as_str) == Some("OscState");
        if !osc {
            p.hooked = true;
            if let Some(asked) = agy_question::parse(event) {
                p.question = Some(asked);
                p.question_blocked = false;
                return true;
            }
            if let Some(q) = &p.question {
                if !agy_question::ended_by(q, event) {
                    // Another call of the same turn: agy still waits
                    return false;
                }
                p.question = None;
            }
            return true;
        }
        if event.get("state").and_then(Value::as_str) == Some("blocked") {
            p.question_blocked = p.question.is_some();
            p.block = block_dialog(event);
            return true;
        }
        p.block = None;
        if p.question.is_some() {
            if !p.question_blocked {
                // Sent before the form opened
                return false;
            }
            p.question = None;
        }
        !p.hooked || state == Some("waiting")
    }

    /// The questions agy asks in the pane.
    pub fn question(&self, pane: &str) -> Option<Dialog> {
        self.lock().get(pane)?.question.clone()
    }

    /// What agy says it is blocked on, for when neither a hook nor the screen has the dialog.
    pub fn block(&self, pane: &str) -> Option<Dialog> {
        self.lock().get(pane)?.block.clone()
    }

    fn queues(&self) -> std::sync::MutexGuard<'_, HashMap<String, AgyQueue>> {
        self.queues.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The prompts in agy's queue; `waiting`: the screen says that there are some.
    pub fn queued(&self, pane: &str, transcript: &str, waiting: bool) -> Vec<String> {
        let mut queues = self.queues();
        let queue = queues.entry(pane.to_string()).or_default();
        queue.poll(transcript, waiting, unix_ms())
    }

    /// What waits in agy's queue, whole, by its files alone.
    pub fn whole_queue(&self, pane: &str, transcript: &str) -> Vec<String> {
        let mut queues = self.queues();
        let queue = queues.entry(pane.to_string()).or_default();
        queue.poll(transcript, true, unix_ms());
        queue.whole()
    }

    /// The queue was taken back to edit it, which agy's files do not say.
    pub fn taken_back(&self, pane: &str) {
        if let Some(queue) = self.queues().get_mut(pane) {
            queue.taken_back(unix_ms());
        }
    }

    fn choices(&self) -> std::sync::MutexGuard<'_, HashMap<String, AgyChoice>> {
        self.choices.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Reads which model and effort were chosen; true when that is another one now.
    pub fn chosen(&self, pane: &str, transcript: &str, answered: Option<&str>) -> bool {
        let mut choices = self.choices();
        let choice = choices.entry(pane.to_string()).or_default();
        choice.poll(transcript, answered)
    }

    /// Lays the choice over the session, which has the model of its last answer.
    pub fn apply_choice(&self, session: &mut SessionInfo) {
        if let Some(choice) = self.choices().get(&session.pane_id) {
            choice.apply(session);
        }
    }

    pub fn retain(&self, live: &std::collections::HashSet<String>) {
        self.lock().retain(|pane, _| live.contains(pane));
        self.queues().retain(|pane, _| live.contains(pane));
        self.choices().retain(|pane, _| live.contains(pane));
    }
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

struct PanePort<'a>(&'a str);

impl Port for PanePort<'_> {
    fn screen(&mut self) -> Option<String> {
        tmux::capture_plain(self.0, 0)
    }
    fn keys(&mut self, keys: &[&str]) -> Result<(), String> {
        tmux::send_keys(self.0, keys)
    }
    fn paste(&mut self, text: &str) -> Result<(), String> {
        paste_text(self.0, text).map_err(|e| e.message)
    }
    fn wait(&mut self) {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Answers the open questions of the pane. `seen` is the id of the dialog the user saw.
pub async fn respond_answers(
    hub: &Hub,
    pane: &str,
    answers: &[QuestionAnswer],
    seen: Option<&str>,
) -> Respond {
    let Some(dialog) = hub.agy.question(pane) else {
        return Respond::NoRequest;
    };
    if seen.is_some_and(|id| dialog.id.as_deref() != Some(id)) {
        return Respond::Stale;
    }
    hub.nudge();
    let (p, given) = (pane.to_string(), answers.to_vec());
    let done = tokio::task::spawn_blocking(move || {
        agy_question::answer(&mut PanePort(&p), &dialog, &given)
    });
    match done.await {
        Ok(Ok(())) => Respond::Done,
        Ok(Err(e)) => Respond::Refused(e),
        Err(_) => Respond::Refused("worker join error".into()),
    }
}

/// `option:N` and free text (`keys`) for a form of one question; `None` for what the TUI takes
/// as a key (`escape`) and when no question is open.
pub async fn respond(
    hub: &Hub,
    pane: &str,
    action: &str,
    text: Option<&str>,
    seen: Option<&str>,
) -> Option<Respond> {
    let dialog = hub.agy.question(pane)?;
    let answer = match (action, action.strip_prefix("option:"), text) {
        (_, Some(key), _) => QuestionAnswer {
            question: 0,
            options: vec![key.to_string()],
            text: None,
        },
        ("keys", _, Some(text)) => QuestionAnswer {
            question: 0,
            options: Vec::new(),
            text: Some(text.to_string()),
        },
        ("approve" | "deny", ..) => {
            return Some(Respond::Refused(format!(
                "answer with option:N, not {action}"
            )));
        }
        _ => return None,
    };
    if dialog.questions.len() != 1 {
        return Some(Respond::Refused("answer all questions at once".into()));
    }
    Some(respond_answers(hub, pane, &[answer], seen).await)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask() -> Value {
        json!({"hookEventName": "PreToolUse", "stepIdx": 8, "conversationId": "c1",
            "toolCall": {"id": "call_1", "name": "ask_question", "args": {"questions": [
                {"question": "Which?", "options": ["A", "B"], "is_multi_select": false}]}}})
    }

    fn osc(state: &str) -> Value {
        json!({"hook_event_name": "OscState", "state": state, "kind": "question", "message": "Which?"})
    }

    #[test]
    fn a_question_stays_until_its_result() {
        let a = Agy::default();
        assert!(a.on_event("%1", &ask(), Some("working")));
        assert_eq!(a.question("%1").unwrap().options[1].label, "B");
        // `working` sent before the form opened, and a parallel call, end nothing
        assert!(!a.on_event("%1", &osc("working"), Some("waiting")));
        let other = json!({"hookEventName": "PostToolUse", "stepIdx": 7,
            "toolCall": {"id": "call_0", "name": "run_command"}});
        assert!(!a.on_event("%1", &other, Some("waiting")));
        assert!(a.question("%1").is_some());
        let mut done = ask();
        done["hookEventName"] = json!("PostToolUse");
        assert!(a.on_event("%1", &done, Some("waiting")));
        assert!(a.question("%1").is_none());
    }

    #[test]
    fn a_question_skipped_in_the_terminal_ends_with_the_block() {
        let a = Agy::default();
        a.on_event("%1", &ask(), None);
        a.on_event("%1", &osc("blocked"), Some("waiting"));
        assert!(a.question("%1").is_some());
        assert!(a.on_event("%1", &osc("working"), Some("waiting")));
        assert!(a.question("%1").is_none() && a.block("%1").is_none());
    }

    #[test]
    fn osc_moves_the_state_only_out_of_a_wait_once_hooks_work() {
        let a = Agy::default();
        // Without hooks it is all there is
        assert!(a.on_event("%1", &osc("working"), Some("idle")));
        a.on_event("%1", &json!({"hookEventName": "Stop"}), Some("working"));
        // A background task keeps it `working` after `Stop`
        assert!(!a.on_event("%1", &osc("working"), Some("done")));
        assert!(!a.on_event("%1", &osc("idle"), Some("working")));
        assert!(a.on_event("%1", &osc("blocked"), Some("working")));
        assert_eq!(a.block("%1").unwrap().question, "Which?");
        assert!(a.on_event("%1", &osc("working"), Some("waiting")));
    }
}
