//! Pending `PermissionRequest` hook requests of Claude Code.
//!
//! `tmux-harness hook --wait` posts the request and blocks on the connection.
//! The daemon keeps it here, per pane, and shows it as the session's dialog:
//! structured (the tool and its input), so it wins over the dialog read from
//! the screen, which describes the same prompt. An answer through `respond`
//! (`approve`, `deny`, `option:N`) goes back through the hook instead of as
//! keys; the TUI dialog is dismissed by Claude itself.
//!
//! A request ends in exactly one of these ways, and the first one wins:
//!
//! - answered: the hook prints the decision;
//! - cancelled, which wakes the hook with "no decision" (it exits 0 silently
//!   and the TUI dialog decides): the session moved on (any of the events in
//!   [`ends_request`]), the dialog this request was seen on is gone from the
//!   screen, the session or pane is gone, or `escape` was sent;
//! - abandoned: the hook went away (its own timeout, a signal), which drops
//!   the connection and with it the request.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::sync::oneshot;

use tmux_harness_core::model::Dialog;
use tmux_harness_core::permission::{
    Question, answered_input, hook_output, question_dialog, questions, request_dialog,
};

use crate::hub::{Hub, HubEvent};

/// The longest the daemon holds a request, whatever the hook's own timeout.
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);

/// What the denied tool call reports to the model: a plain reason.
const DENIED: &str = "The user denied this request.";

/// What a waiting hook receives: the hook output, or `None` for no decision.
type Verdict = Option<Value>;

/// Hook events after which a pending request of the pane is stale: the tool
/// ran or was refused, the turn ended or a new one began, the session ended.
pub fn ends_request(event: &Value) -> bool {
    matches!(
        ["hook_event_name", "hookEventName"]
            .iter()
            .find_map(|k| event.get(k).and_then(Value::as_str)),
        Some(
            "PreToolUse"
                | "PostToolUse"
                | "PostToolUseFailure"
                | "Stop"
                | "StopFailure"
                | "UserPromptSubmit"
                | "SessionStart"
                | "SessionEnd"
        )
    )
}

pub fn is_permission_request(event: &Value) -> bool {
    event.get("hook_event_name").and_then(Value::as_str) == Some("PermissionRequest")
}

enum Kind {
    /// An ordinary tool permission: Allow or Deny.
    Tool,
    /// `AskUserQuestion`: one dialog per question, answered in turn.
    Questions {
        list: Vec<Question>,
        next: usize,
        answers: Map<String, Value>,
    },
}

struct Pending {
    id: u64,
    tool_input: Value,
    kind: Kind,
    dialog: Dialog,
    /// The screen has shown a dialog while this request was pending.
    screen_seen: bool,
    tx: oneshot::Sender<Verdict>,
}

/// What [`Permissions::respond`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Respond {
    /// No hook request is pending (or it is gone): send the keys.
    NoRequest,
    /// The hook (or the next question) took the answer.
    Done,
    /// A pending request exists but this is not a valid answer for it.
    Refused(String),
}

#[derive(Default)]
pub struct Permissions {
    next_id: AtomicU64,
    /// Pending requests by pane, oldest first; the first one is the dialog.
    panes: Mutex<HashMap<String, Vec<Pending>>>,
}

impl Permissions {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Pending>>> {
        self.panes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the request of a `PermissionRequest` event. `None` when it is
    /// not one the phone can answer; the hook then gets no decision at once.
    fn register(&self, pane: &str, event: &Value) -> Option<(u64, oneshot::Receiver<Verdict>)> {
        let dialog = request_dialog(event)?;
        let kind = match questions(event) {
            Some(list) => Kind::Questions {
                list,
                next: 0,
                answers: Map::new(),
            },
            None => Kind::Tool,
        };
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.lock()
            .entry(pane.to_string())
            .or_default()
            .push(Pending {
                id,
                tool_input: event.get("tool_input").cloned().unwrap_or(Value::Null),
                kind,
                dialog,
                screen_seen: false,
                tx,
            });
        Some((id, rx))
    }

    /// The dialog of the oldest pending request of a pane.
    pub fn dialog(&self, pane: &str) -> Option<Dialog> {
        self.lock().get(pane)?.first().map(|p| p.dialog.clone())
    }

    /// Drops one request without telling its hook (which is gone).
    fn forget(&self, pane: &str, id: u64) {
        let mut panes = self.lock();
        if let Some(list) = panes.get_mut(pane) {
            list.retain(|p| p.id != id);
            if list.is_empty() {
                panes.remove(pane);
            }
        }
    }

    /// Wakes every hook waiting on the pane with "no decision". True when
    /// there was one.
    pub fn cancel_pane(&self, pane: &str) -> bool {
        let removed = self.lock().remove(pane).unwrap_or_default();
        let any = !removed.is_empty();
        for p in removed {
            let _ = p.tx.send(None);
        }
        any
    }

    /// Panes with a pending request, for cleanup.
    fn panes(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    /// Reports whether the pane's screen shows a dialog. A request cancels
    /// itself when the screen showed one while it was pending and does not
    /// any more (the human answered in the TUI). A request that was never
    /// seen on the screen stays, since not every prompt is recognized there.
    /// True when the request was cancelled.
    pub fn note_screen(&self, pane: &str, on_screen: bool) -> bool {
        {
            let mut panes = self.lock();
            let Some(first) = panes.get_mut(pane).and_then(|l| l.first_mut()) else {
                return false;
            };
            if on_screen {
                first.screen_seen = true;
                return false;
            }
            if !first.screen_seen {
                return false;
            }
        }
        self.cancel_pane(pane)
    }

    /// Cancels the requests of panes that are not in `live`; the panes that
    /// had some.
    pub fn cancel_missing(&self, live: &HashSet<String>) -> Vec<String> {
        let gone: Vec<String> = self
            .panes()
            .into_iter()
            .filter(|p| !live.contains(p))
            .collect();
        gone.into_iter().filter(|p| self.cancel_pane(p)).collect()
    }

    /// Answers the oldest pending request of a pane with a response action
    /// (`approve`, `deny`, `option:N`, `keys` with text for a question,
    /// `escape`).
    pub fn respond(&self, pane: &str, action: &str, text: Option<&str>) -> Respond {
        let option = action
            .strip_prefix("option:")
            .map(|n| n.parse::<usize>().unwrap_or(0));
        let step = {
            let mut panes = self.lock();
            let Some(first) = panes.get_mut(pane).and_then(|l| l.first_mut()) else {
                return Respond::NoRequest;
            };
            let deny = || Step::Verdict(hook_output(false, Some(DENIED), None));
            let choices: Option<Vec<String>> = match &first.kind {
                Kind::Tool => None,
                Kind::Questions { list, next, .. } => {
                    Some(list[*next].options.iter().map(|o| o.0.clone()).collect())
                }
            };
            match choices {
                None => match (action, option) {
                    ("approve", _) | (_, Some(1)) => Step::Verdict(hook_output(true, None, None)),
                    ("deny", _) | (_, Some(2)) => deny(),
                    ("escape", _) => Step::Cancel,
                    ("keys", _) => Step::Keys,
                    _ => Step::Refuse(format!("unknown answer for a permission: {action}")),
                },
                Some(choices) => match (action, option, text) {
                    ("deny", ..) => deny(),
                    ("escape", ..) => Step::Cancel,
                    (_, Some(n), _) if (1..=choices.len()).contains(&n) => {
                        answer(first, choices[n - 1].clone())
                    }
                    ("keys", _, Some(t)) if !t.trim().is_empty() => {
                        answer(first, t.trim().to_string())
                    }
                    _ => Step::Refuse(format!("answer with option:N, not {action}")),
                },
            }
        };
        match step {
            Step::Refuse(e) => Respond::Refused(e),
            Step::Next => Respond::Done,
            Step::Keys => Respond::NoRequest,
            Step::Cancel => {
                self.cancel_pane(pane);
                Respond::NoRequest
            }
            Step::Verdict(out) => self.finish(pane, Some(out)),
        }
    }

    /// Removes the oldest request and hands its hook `verdict`. When the hook
    /// is gone the answer cannot be delivered and the keys are the way.
    fn finish(&self, pane: &str, verdict: Verdict) -> Respond {
        let first = {
            let mut panes = self.lock();
            let Some(list) = panes.get_mut(pane) else {
                return Respond::NoRequest;
            };
            let first = list.remove(0);
            if list.is_empty() {
                panes.remove(pane);
            }
            first
        };
        match first.tx.send(verdict) {
            Ok(()) => Respond::Done,
            Err(_) => Respond::NoRequest,
        }
    }
}

/// Records an answer to the current question of `p`: the next question's
/// dialog while there is one, else the allow with all the answers.
fn answer(p: &mut Pending, label: String) -> Step {
    let Kind::Questions {
        list,
        next,
        answers,
    } = &mut p.kind
    else {
        return Step::Refuse("not a question".into());
    };
    answers.insert(list[*next].text.clone(), Value::String(label));
    *next += 1;
    if *next < list.len() {
        p.dialog = question_dialog(&list[*next]);
        Step::Next
    } else {
        let input = answered_input(&p.tool_input, answers);
        Step::Verdict(hook_output(true, None, Some(input)))
    }
}

enum Step {
    Verdict(Value),
    Next,
    Refuse(String),
    Cancel,
    Keys,
}

// ---------------------------------------------------------------------------
// With the hub

/// Puts the pane's hook dialog (or none) into its session, so clients see it
/// at once; the registry's next screen scan restores a dialog read from the
/// pane.
fn refresh_dialog(hub: &Hub, pane: &str) {
    hub.set_pane_dialog(pane, hub.permissions.dialog(pane));
}

/// Answers a pending hook request of the pane; see [`Permissions::respond`].
pub fn respond(hub: &Hub, pane: &str, action: &str, text: Option<&str>) -> Respond {
    let result = hub.permissions.respond(pane, action, text);
    refresh_dialog(hub, pane);
    result
}

/// The session moved on: wakes the hooks waiting on the pane.
pub fn cancel(hub: &Hub, pane: &str) {
    if hub.permissions.cancel_pane(pane) {
        refresh_dialog(hub, pane);
    }
}

/// Registers the request and waits for its verdict. Returns when it is
/// answered or cancelled, after [`MAX_WAIT`], or when the caller is dropped
/// (the hook closed the connection), which forgets the request.
pub async fn wait(hub: &std::sync::Arc<Hub>, pane: &str, event: &Value) -> Verdict {
    struct Forget(std::sync::Arc<Hub>, String, u64);
    impl Drop for Forget {
        fn drop(&mut self) {
            self.0.permissions.forget(&self.1, self.2);
            refresh_dialog(&self.0, &self.1);
        }
    }
    let (id, rx) = hub.permissions.register(pane, event)?;
    let _forget = Forget(hub.clone(), pane.to_string(), id);
    refresh_dialog(hub, pane);
    // The registry turns this into the `waiting` state
    hub.publish(HubEvent::Hook {
        pane_id: pane.to_string(),
        event: event.clone(),
    });
    tokio::time::timeout(MAX_WAIT, rx).await.ok()?.ok()?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn bash(cmd: &str) -> Value {
        json!({"hook_event_name": "PermissionRequest", "session_id": "s",
               "tool_name": "Bash", "tool_input": {"command": cmd}})
    }

    fn ask(questions: &[(&str, &[&str])]) -> Value {
        let qs: Vec<Value> = questions
            .iter()
            .map(|(q, opts)| {
                json!({"question": q, "header": "H", "multiSelect": false,
                       "options": opts.iter().map(|o| json!({"label": o, "description": ""})).collect::<Vec<_>>()})
            })
            .collect();
        json!({"hook_event_name": "PermissionRequest", "tool_name": "AskUserQuestion",
               "tool_input": {"questions": qs}})
    }

    fn decision(v: Verdict) -> Value {
        v.expect("a verdict")["hookSpecificOutput"]["decision"].clone()
    }

    #[test]
    fn allow_and_deny_through_the_hook() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        let d = p.dialog("%1").unwrap();
        assert_eq!(d.detail, ["ls"]);
        assert_eq!(p.respond("%1", "option:1", None), Respond::Done);
        assert_eq!(decision(rx.blocking_recv().unwrap())["behavior"], "allow");
        assert!(p.dialog("%1").is_none());

        let (_, rx) = p.register("%1", &bash("rm x")).unwrap();
        assert_eq!(p.respond("%1", "deny", None), Respond::Done);
        let d = decision(rx.blocking_recv().unwrap());
        assert_eq!(d["behavior"], "deny");
        assert_eq!(d["message"], DENIED);

        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "approve", None), Respond::Done);
        assert_eq!(decision(rx.blocking_recv().unwrap())["behavior"], "allow");
    }

    #[test]
    fn first_answer_wins() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "approve", None), Respond::Done);
        // The second answer finds nothing to answer: the caller sends keys
        assert_eq!(p.respond("%1", "deny", None), Respond::NoRequest);
        assert_eq!(decision(rx.blocking_recv().unwrap())["behavior"], "allow");
        // Cancelling afterwards changes nothing
        assert!(!p.cancel_pane("%1"));
    }

    #[test]
    fn cancel_wakes_the_hook_with_no_decision() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert!(p.cancel_pane("%1"));
        assert_eq!(rx.blocking_recv().unwrap(), None);
        assert_eq!(p.respond("%1", "approve", None), Respond::NoRequest);
    }

    #[test]
    fn an_answer_nobody_hears_falls_back_to_keys() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        drop(rx);
        assert_eq!(p.respond("%1", "approve", None), Respond::NoRequest);
        assert!(p.dialog("%1").is_none());
    }

    #[test]
    fn escape_cancels_and_sends_the_key() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "escape", None), Respond::NoRequest);
        assert_eq!(rx.blocking_recv().unwrap(), None);
    }

    #[test]
    fn bad_answers_keep_the_request() {
        let p = Permissions::default();
        let _rx = p.register("%1", &bash("ls")).unwrap();
        assert!(matches!(
            p.respond("%1", "option:9", None),
            Respond::Refused(_)
        ));
        assert!(p.dialog("%1").is_some());
        let _rx = p.register("%2", &ask(&[("Which?", &["A", "B"])])).unwrap();
        assert!(matches!(
            p.respond("%2", "approve", None),
            Respond::Refused(_)
        ));
        assert!(matches!(
            p.respond("%2", "option:3", None),
            Respond::Refused(_)
        ));
        assert!(p.dialog("%2").is_some());
    }

    #[test]
    fn questions_are_answered_one_by_one() {
        let p = Permissions::default();
        let (_, rx) = p
            .register(
                "%1",
                &ask(&[("Color?", &["Red", "Blue"]), ("Size?", &["S", "L"])]),
            )
            .unwrap();
        assert_eq!(p.dialog("%1").unwrap().question, "Color?");
        assert_eq!(p.respond("%1", "option:2", None), Respond::Done);
        assert_eq!(p.dialog("%1").unwrap().question, "Size?");
        assert_eq!(p.respond("%1", "keys", Some(" XL ")), Respond::Done);
        let d = decision(rx.blocking_recv().unwrap());
        assert_eq!(d["behavior"], "allow");
        assert_eq!(
            d["updatedInput"]["answers"],
            json!({"Color?": "Blue", "Size?": "XL"})
        );
        assert_eq!(d["updatedInput"]["questions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_question_the_phone_cannot_answer_is_not_held() {
        let p = Permissions::default();
        let mut e = ask(&[("Which?", &["A"])]);
        e["tool_input"]["questions"][0]["multiSelect"] = json!(true);
        assert!(p.register("%1", &e).is_none());
    }

    #[test]
    fn screen_dialog_that_goes_away_cancels() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        // Never on the screen (a prompt the screen rules do not know): stays
        assert!(!p.note_screen("%1", false));
        assert!(!p.note_screen("%1", true));
        // Seen, then gone: the human answered in the TUI
        assert!(p.note_screen("%1", false));
        assert_eq!(rx.blocking_recv().unwrap(), None);
    }

    #[test]
    fn missing_panes_are_cancelled() {
        let p = Permissions::default();
        let (_, a) = p.register("%1", &bash("ls")).unwrap();
        let (_, b) = p.register("%2", &bash("ls")).unwrap();
        let live: HashSet<String> = ["%2".to_string()].into();
        assert_eq!(p.cancel_missing(&live), ["%1"]);
        assert_eq!(a.blocking_recv().unwrap(), None);
        assert!(p.dialog("%2").is_some());
        drop(b);
    }

    #[test]
    fn session_events_end_requests() {
        for name in [
            "PreToolUse",
            "PostToolUse",
            "PostToolUseFailure",
            "Stop",
            "UserPromptSubmit",
            "SessionEnd",
        ] {
            assert!(ends_request(&json!({"hook_event_name": name})), "{name}");
        }
        for name in ["PermissionRequest", "Notification"] {
            assert!(!ends_request(&json!({"hook_event_name": name})), "{name}");
        }
    }
}
