//! Pending `PermissionRequest` and `Elicitation` hook requests of Claude Code.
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
//!   and the TUI dialog decides): the agent that asked moved on (see
//!   [`Origin::ended_by`]; the events of another agent, session or tool call
//!   leave the request alone), the dialog this request was seen on is gone from the
//!   screen, the session or pane is gone, or `escape` was sent;
//! - abandoned: the hook went away (its own timeout, a signal), which drops
//!   the connection and with it the request.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Map, Value};
use tokio::sync::oneshot;

use tmux_harness_core::codex_appserver::{Approval, parse_claude_elicitation};
use tmux_harness_core::model::Dialog;
use tmux_harness_core::model::QuestionAnswer;
use tmux_harness_core::permission::{
    Question, answer_text, answered_input, hook_output, questions, questions_dialog, request_dialog,
};

use crate::hub::{Hub, HubEvent};

/// The longest the daemon holds a request, whatever the hook's own timeout.
const MAX_WAIT: Duration = Duration::from_secs(15 * 60);

/// The longest an MCP server's form is held. Claude shows its own dialog only
/// once the hook is done, so somebody who comes to the terminal must not wait long.
const MAX_WAIT_ELICITATION: Duration = Duration::from_secs(120);

/// For how long an answer that names no dialog is refused once the next
/// request has moved up: a double tap must not approve what nobody saw.
const UNSEEN: Duration = Duration::from_millis(1500);

/// What the denied tool call reports to the model: a plain reason.
const DENIED: &str = "The user denied this request.";

/// What a waiting hook receives: the hook output, or `None` for no decision.
type Verdict = Option<Value>;

fn text<'a>(event: &'a Value, keys: &[&str]) -> &'a str {
    keys.iter()
        .find_map(|k| event.get(k).and_then(Value::as_str))
        .unwrap_or_default()
}

/// Who asked: what an event is compared with to tell whether it ends the request.
#[derive(Debug, Default)]
struct Origin {
    session: String,
    /// The subagent; empty for the main agent.
    agent: String,
    tool: String,
    tool_use: String,
    input: Value,
    elicitation: bool,
}

impl Origin {
    fn of(event: &Value) -> Self {
        Self {
            session: text(event, &["session_id"]).into(),
            agent: text(event, &["agent_id"]).into(),
            tool: text(event, &["tool_name"]).into(),
            tool_use: text(event, &["tool_use_id"]).into(),
            input: event.get("tool_input").cloned().unwrap_or(Value::Null),
            elicitation: is_elicitation(event),
        }
    }

    /// Whether the event is about the same tool call: by its id where both
    /// carry one, else by the tool and its input.
    fn same_call(&self, event: &Value) -> bool {
        let id = text(event, &["tool_use_id"]);
        if !self.tool_use.is_empty() && !id.is_empty() {
            return self.tool_use == id;
        }
        // (The input of an answered question holds the answers.)
        self.tool == text(event, &["tool_name"])
            && (self.tool == "AskUserQuestion"
                || event.get("tool_input").unwrap_or(&Value::Null) == &self.input)
    }

    /// Whether `event` means that this request is over: its tool call ran or
    /// was refused, or the turn or session of the agent that asked ended.
    /// Tool calls run in parallel and subagents next to the main agent, so an
    /// event of anything else says nothing about it.
    fn ended_by(&self, event: &Value) -> bool {
        let session = text(event, &["session_id"]);
        if !session.is_empty() && !self.session.is_empty() && session != self.session {
            return false;
        }
        let same_agent = text(event, &["agent_id"]) == self.agent;
        match text(event, &["hook_event_name"]) {
            "SessionStart" => text(event, &["source"]) != "compact",
            "SessionEnd" => true,
            "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" => {
                same_agent && !self.elicitation && self.same_call(event)
            }
            "ElicitationResult" => same_agent && self.elicitation,
            "Interrupt" | "Stop" | "StopFailure" | "UserPromptSubmit" => same_agent,
            // A subagent's end is told by this event, with its id
            "SubagentStop" => !self.agent.is_empty() && same_agent,
            _ => false,
        }
    }
}

pub fn is_permission_request(event: &Value) -> bool {
    event.get("hook_event_name").and_then(Value::as_str) == Some("PermissionRequest")
}

pub fn is_elicitation(event: &Value) -> bool {
    event.get("hook_event_name").and_then(Value::as_str) == Some("Elicitation")
}

/// Claude's hook output for the answer to an elicitation (`{"action", "content"}`).
fn elicitation_output(result: &Value) -> Value {
    let mut out = result.clone();
    out["hookEventName"] = "Elicitation".into();
    serde_json::json!({ "hookSpecificOutput": out })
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
    /// An MCP server's form.
    Elicitation(Box<Approval>),
}

struct Pending {
    id: u64,
    origin: Origin,
    kind: Kind,
    dialog: Dialog,
    /// The screen has shown a dialog while this request was pending.
    screen_seen: bool,
    /// When it became the dialog because the one before it was answered.
    moved_up: Option<Instant>,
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
    /// The answer is for another dialog than the open one.
    Stale,
}

pub struct Permissions {
    /// Tells the ids of this daemon run from those of an earlier one.
    run: u64,
    next_id: AtomicU64,
    /// Pending requests by pane, oldest first; the first one is the dialog.
    panes: Mutex<HashMap<String, Vec<Pending>>>,
    /// Requests of subagents whose hook was let go, so that Claude shows its
    /// own dialog; they are answered with its keys (see [`Self::release`]).
    released: Mutex<HashMap<String, Vec<Released>>>,
}

/// A request the terminal decides, kept for what the screen does not show:
/// the whole command, the description.
struct Released {
    origin: Origin,
    dialog: Dialog,
    /// The screen showed a dialog that can only be this one's.
    seen: bool,
    /// ... with its very command.
    matched: bool,
}

/// The most released requests kept per pane.
const MAX_RELEASED: usize = 16;

/// Whether the dialog on the screen is the one of the request: its command,
/// wrapped or cut off at the top, is a part of the request's.
fn same_text(request: &Dialog, screen: &Dialog) -> bool {
    let bare = |lines: &[String]| -> String {
        lines
            .iter()
            .flat_map(|l| l.chars())
            .filter(|c| !c.is_whitespace())
            .collect()
    };
    let shown = bare(&screen.detail);
    !shown.is_empty() && bare(&request.detail).contains(&shown)
}

impl Default for Permissions {
    fn default() -> Self {
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        Self {
            run,
            next_id: AtomicU64::new(0),
            panes: Mutex::default(),
            released: Mutex::default(),
        }
    }
}

impl Permissions {
    /// The id of a request's dialog; each question of a request has its own.
    fn dialog_id(run: u64, id: u64, question: usize) -> String {
        format!("hook-{run:x}-{id}-{question}")
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Pending>>> {
        self.panes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Records the request of a `PermissionRequest` event. `None` when it is
    /// not one the phone can answer; the hook then gets no decision at once.
    fn register(&self, pane: &str, event: &Value) -> Option<(u64, oneshot::Receiver<Verdict>)> {
        let (kind, mut dialog) = if is_elicitation(event) {
            let form = parse_claude_elicitation(event)?;
            let dialog = form.dialog.clone();
            (Kind::Elicitation(Box::new(form)), dialog)
        } else {
            let dialog = request_dialog(event)?;
            match questions(event) {
                Some(list) => (
                    Kind::Questions {
                        list,
                        next: 0,
                        answers: Map::new(),
                    },
                    dialog,
                ),
                None => (Kind::Tool, dialog),
            }
        };
        let (tx, rx) = oneshot::channel();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        dialog.id = Some(Self::dialog_id(self.run, id, 0));
        self.lock()
            .entry(pane.to_string())
            .or_default()
            .push(Pending {
                id,
                origin: Origin::of(event),
                kind,
                dialog,
                screen_seen: false,
                moved_up: None,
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

    /// Whether a request of the pane is open.
    pub fn pending(&self, pane: &str) -> bool {
        self.lock().contains_key(pane)
    }

    /// Whether the pane's agent waits for an answer, here or in the terminal.
    pub fn asks(&self, pane: &str) -> bool {
        self.pending(pane) || self.lock_released().contains_key(pane)
    }

    fn lock_released(&self) -> std::sync::MutexGuard<'_, HashMap<String, Vec<Released>>> {
        self.released.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes a subagent's tool request that is not to be held: Claude shows a
    /// subagent's dialog only once the hook is done, so holding it hides the
    /// prompt from the terminal. False for any other request.
    pub fn release(&self, pane: &str, event: &Value) -> bool {
        let origin = Origin::of(event);
        if origin.agent.is_empty() || !is_permission_request(event) || questions(event).is_some() {
            return false;
        }
        let Some(dialog) = request_dialog(event) else {
            return false;
        };
        let mut released = self.lock_released();
        let list = released.entry(pane.to_string()).or_default();
        if list.len() >= MAX_RELEASED {
            list.remove(0);
        }
        list.push(Released {
            origin,
            dialog,
            seen: false,
            matched: false,
        });
        true
    }

    /// The screen's dialog with the whole command and the description, when it
    /// is one of a released request. Its id, options and keys stay.
    pub fn complete(&self, pane: &str, mut screen: Dialog) -> Dialog {
        let released = self.lock_released();
        let Some(list) = released.get(pane) else {
            return screen;
        };
        let known = match list.iter().find(|r| same_text(&r.dialog, &screen)) {
            Some(r) => r,
            // The command is above the pane's top: only one can be meant
            None if screen.detail.is_empty() && screen.kind.is_none() && list.len() == 1 => {
                &list[0]
            }
            None => return screen,
        };
        screen.title = known.dialog.title.clone();
        screen.detail = known.dialog.detail.clone();
        screen
    }

    /// Forgets the released requests that `over` names.
    fn drop_released(&self, pane: &str, over: impl Fn(&Released) -> bool) {
        let mut released = self.lock_released();
        if let Some(list) = released.get_mut(pane) {
            list.retain(|r| !over(r));
            if list.is_empty() {
                released.remove(pane);
            }
        }
    }

    /// Wakes the hooks whose request `event` ended (see [`Origin::ended_by`])
    /// with "no decision". True when there was one.
    pub fn on_event(&self, pane: &str, event: &Value) -> bool {
        self.drop_released(pane, |r| r.origin.ended_by(event));
        let ended: Vec<Pending> = {
            let mut panes = self.lock();
            let Some(list) = panes.get_mut(pane) else {
                return false;
            };
            let (ended, open) = std::mem::take(list)
                .into_iter()
                .partition(|p| p.origin.ended_by(event));
            *list = open;
            if list.is_empty() {
                panes.remove(pane);
            }
            ended
        };
        let any = !ended.is_empty();
        for p in ended {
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
    /// True when the request was cancelled. A warning the screen shows with
    /// the request is not in the hook's payload: it is taken from there.
    pub fn note_screen(&self, pane: &str, screen: Option<&Dialog>) -> bool {
        // Those that were on the screen and are not any more were answered there
        self.drop_released(pane, |r| match screen {
            None => r.seen,
            Some(s) => r.matched && !s.detail.is_empty() && !same_text(&r.dialog, s),
        });
        if let Some(s) = screen
            && let Some(list) = self.lock_released().get_mut(pane)
        {
            let only = list.len() == 1;
            for r in list.iter_mut() {
                r.matched |= same_text(&r.dialog, s);
                r.seen |= only || r.matched;
            }
        }
        {
            let mut panes = self.lock();
            let Some(list) = panes.get_mut(pane) else {
                return false;
            };
            let only = list.len() == 1;
            let Some(first) = list.first_mut() else {
                return false;
            };
            if let Some(s) = screen {
                first.screen_seen = true;
                if s.warning.is_some()
                    && matches!(first.kind, Kind::Tool)
                    && (same_text(&first.dialog, s) || only && s.detail.is_empty())
                {
                    first.dialog.warning.clone_from(&s.warning);
                }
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
        self.lock_released().retain(|pane, _| live.contains(pane));
        let gone: Vec<String> = self
            .panes()
            .into_iter()
            .filter(|p| !live.contains(p))
            .collect();
        gone.into_iter().filter(|p| self.cancel_pane(p)).collect()
    }

    /// Answers the oldest pending request of a pane with a response action
    /// (`approve`, `deny`, `option:N`, `keys` with text for a question,
    /// `escape`). `dialog` is the id of the dialog the user saw.
    pub fn respond(
        &self,
        pane: &str,
        action: &str,
        text: Option<&str>,
        dialog: Option<&str>,
    ) -> Respond {
        let option = action
            .strip_prefix("option:")
            .map(|n| n.parse::<usize>().unwrap_or(0));
        let (id, step) = {
            let mut panes = self.lock();
            let Some(first) = panes.get_mut(pane).and_then(|l| l.first_mut()) else {
                return Respond::NoRequest;
            };
            // (Escape is for whatever is open)
            if action != "escape" && first.is_stale(dialog) {
                return Respond::Stale;
            }
            if let Kind::Elicitation(form) = &first.kind {
                let result = match (action, text) {
                    ("keys", Some(t)) => form.answer_questions(&[QuestionAnswer {
                        question: 0,
                        options: Vec::new(),
                        text: Some(t.to_string()),
                    }]),
                    _ => form.answer(action),
                };
                let out = match result {
                    Ok(r) => elicitation_output(&r),
                    Err(e) => return Respond::Refused(e),
                };
                let id = first.id;
                drop(panes);
                return self.finish(pane, id, Some(out));
            }
            let deny = || Step::Verdict(hook_output(false, Some(DENIED), None));
            let choices: Option<Vec<String>> = match &first.kind {
                Kind::Tool | Kind::Elicitation(_) => None,
                Kind::Questions { list, next, .. } => {
                    Some(list[*next].options.iter().map(|o| o.0.clone()).collect())
                }
            };
            let step = match choices {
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
            };
            (first.id, step)
        };
        match step {
            Step::Refuse(e) => Respond::Refused(e),
            Step::Next => Respond::Done,
            Step::Keys => Respond::NoRequest,
            Step::Cancel => {
                self.cancel_pane(pane);
                Respond::NoRequest
            }
            Step::Verdict(out) => self.finish(pane, id, Some(out)),
        }
    }

    /// Answers all questions of the oldest pending `AskUserQuestion` request
    /// of a pane at once (`{"action":"answers"}`). Every question needs
    /// exactly one answer; any problem refuses it and keeps the request.
    pub fn respond_answers(
        &self,
        pane: &str,
        given: &[QuestionAnswer],
        dialog: Option<&str>,
    ) -> Respond {
        let (id, verdict) = {
            let mut panes = self.lock();
            let Some(first) = panes.get_mut(pane).and_then(|l| l.first_mut()) else {
                return Respond::NoRequest;
            };
            if first.is_stale(dialog) {
                return Respond::Stale;
            }
            if let Kind::Elicitation(form) = &first.kind {
                let out = match form.answer_questions(given) {
                    Ok(r) => elicitation_output(&r),
                    Err(e) => return Respond::Refused(e),
                };
                let id = first.id;
                drop(panes);
                return self.finish(pane, id, Some(out));
            }
            let Kind::Questions { list, .. } = &first.kind else {
                return Respond::Refused("answers need a question".into());
            };
            let mut answers = Map::new();
            let mut seen = vec![false; list.len()];
            for a in given {
                let Some(q) = list.get(a.question) else {
                    return Respond::Refused(format!("no question {}", a.question));
                };
                if std::mem::replace(&mut seen[a.question], true) {
                    return Respond::Refused(format!("question {} answered twice", a.question));
                }
                match answer_text(q, a) {
                    Ok(text) => answers.insert(q.text.clone(), Value::String(text)),
                    Err(e) => return Respond::Refused(e),
                };
            }
            if let Some(missing) = seen.iter().position(|s| !s) {
                return Respond::Refused(format!("question {missing} has no answer"));
            }
            let output = hook_output(
                true,
                None,
                Some(answered_input(&first.origin.input, &answers)),
            );
            (first.id, output)
        };
        self.finish(pane, id, Some(verdict))
    }

    /// Removes request `id` and hands its hook `verdict`. When the hook
    /// is gone the answer cannot be delivered and the keys are the way.
    fn finish(&self, pane: &str, id: u64, verdict: Verdict) -> Respond {
        let first = {
            let mut panes = self.lock();
            let Some(list) = panes.get_mut(pane) else {
                return Respond::NoRequest;
            };
            let Some(at) = list.iter().position(|p| p.id == id) else {
                return Respond::NoRequest;
            };
            let first = list.remove(at);
            if let Some(next) = list.first_mut() {
                next.moved_up = Some(Instant::now());
            } else {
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

impl Pending {
    /// Whether an answer to the dialog `seen` is not one to this request.
    /// Without an id (older clients) only a request nobody can have seen yet
    /// is refused.
    fn is_stale(&self, seen: Option<&str>) -> bool {
        match seen {
            Some(id) => self.dialog.id.as_deref() != Some(id),
            None => self.moved_up.is_some_and(|t| t.elapsed() < UNSEEN),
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
        // `hook-RUN-N-QUESTION`: the same request, its next question
        let base = p.dialog.id.as_deref().and_then(|id| id.rsplit_once('-'));
        let id = base.map(|(base, _)| format!("{base}-{next}"));
        p.dialog = Dialog {
            id,
            ..questions_dialog(list, *next)
        };
        Step::Next
    } else {
        let input = answered_input(&p.origin.input, answers);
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
pub fn respond(
    hub: &Hub,
    pane: &str,
    action: &str,
    text: Option<&str>,
    dialog: Option<&str>,
) -> Respond {
    // (Without a request the dialog, if any, is another source's)
    let ours = hub.permissions.pending(pane);
    let result = hub.permissions.respond(pane, action, text, dialog);
    if ours {
        refresh_dialog(hub, pane);
        resume(hub, pane, &result);
    }
    result
}

/// Answers all questions of a pending `AskUserQuestion` request of the pane;
/// see [`Permissions::respond_answers`].
pub fn respond_answers(
    hub: &Hub,
    pane: &str,
    answers: &[QuestionAnswer],
    dialog: Option<&str>,
) -> Respond {
    let ours = hub.permissions.pending(pane);
    let result = hub.permissions.respond_answers(pane, answers, dialog);
    if ours {
        refresh_dialog(hub, pane);
        resume(hub, pane, &result);
    }
    result
}

/// After an answer: the agent goes on, unless it has another request open.
fn resume(hub: &Hub, pane: &str, result: &Respond) {
    if *result == Respond::Done && !hub.permissions.pending(pane) {
        hub.publish(crate::hub::HubEvent::Hook {
            pane_id: pane.to_string(),
            event: serde_json::json!({"hook_event_name": "PermissionAnswered"}),
        });
    }
}

/// Withdraws the pane's requests: they were answered in the terminal.
pub fn withdraw(hub: &Hub, pane: &str) {
    if hub.permissions.cancel_pane(pane) {
        refresh_dialog(hub, pane);
    }
}

/// A hook event of the pane: wakes the hooks whose request it ended.
pub fn on_event(hub: &Hub, pane: &str, event: &Value) {
    if hub.permissions.on_event(pane, event) {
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
    if hub.permissions.release(pane, event) {
        hub.publish(HubEvent::Hook {
            pane_id: pane.to_string(),
            event: event.clone(),
        });
        return None;
    }
    let (id, rx) = hub.permissions.register(pane, event)?;
    let _forget = Forget(hub.clone(), pane.to_string(), id);
    refresh_dialog(hub, pane);
    // The registry turns this into the `waiting` state
    hub.publish(HubEvent::Hook {
        pane_id: pane.to_string(),
        event: event.clone(),
    });
    let limit = if is_elicitation(event) {
        MAX_WAIT_ELICITATION
    } else {
        MAX_WAIT
    };
    tokio::time::timeout(limit, rx).await.ok()?.ok()?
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
        assert_eq!(p.respond("%1", "option:1", None, None), Respond::Done);
        assert_eq!(decision(rx.blocking_recv().unwrap())["behavior"], "allow");
        assert!(p.dialog("%1").is_none());

        let (_, rx) = p.register("%1", &bash("rm x")).unwrap();
        assert_eq!(p.respond("%1", "deny", None, None), Respond::Done);
        let d = decision(rx.blocking_recv().unwrap());
        assert_eq!(d["behavior"], "deny");
        assert_eq!(d["message"], DENIED);

        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "approve", None, None), Respond::Done);
        assert_eq!(decision(rx.blocking_recv().unwrap())["behavior"], "allow");
    }

    #[test]
    fn first_answer_wins() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "approve", None, None), Respond::Done);
        // The second answer finds nothing to answer: the caller sends keys
        assert_eq!(p.respond("%1", "deny", None, None), Respond::NoRequest);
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
        assert_eq!(p.respond("%1", "approve", None, None), Respond::NoRequest);
    }

    #[test]
    fn an_answer_nobody_hears_falls_back_to_keys() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        drop(rx);
        assert_eq!(p.respond("%1", "approve", None, None), Respond::NoRequest);
        assert!(p.dialog("%1").is_none());
    }

    #[test]
    fn escape_cancels_and_sends_the_key() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        assert_eq!(p.respond("%1", "escape", None, None), Respond::NoRequest);
        assert_eq!(rx.blocking_recv().unwrap(), None);
    }

    #[test]
    fn bad_answers_keep_the_request() {
        let p = Permissions::default();
        let _rx = p.register("%1", &bash("ls")).unwrap();
        assert!(matches!(
            p.respond("%1", "option:9", None, None),
            Respond::Refused(_)
        ));
        assert!(p.dialog("%1").is_some());
        let _rx = p.register("%2", &ask(&[("Which?", &["A", "B"])])).unwrap();
        assert!(matches!(
            p.respond("%2", "approve", None, None),
            Respond::Refused(_)
        ));
        assert!(matches!(
            p.respond("%2", "option:3", None, None),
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
        assert_eq!(p.respond("%1", "option:2", None, None), Respond::Done);
        assert_eq!(p.dialog("%1").unwrap().question, "Size?");
        assert_eq!(p.respond("%1", "keys", Some(" XL "), None), Respond::Done);
        let d = decision(rx.blocking_recv().unwrap());
        assert_eq!(d["behavior"], "allow");
        assert_eq!(
            d["updatedInput"]["answers"],
            json!({"Color?": "Blue", "Size?": "XL"})
        );
        assert_eq!(d["updatedInput"]["questions"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn a_question_without_options_is_not_held() {
        let p = Permissions::default();
        assert!(p.register("%1", &ask(&[("Which?", &[])])).is_none());
    }

    fn pick(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        }
    }

    fn mixed() -> Value {
        json!({"hook_event_name": "PermissionRequest", "tool_name": "AskUserQuestion",
            "tool_input": {"questions": [
                {"question": "Apply?", "header": "Apply", "multiSelect": false,
                 "options": [{"label": "Now (Recommended)", "description": "at once"},
                             {"label": "Later", "description": "after a reboot"}]},
                {"question": "Which hosts?", "header": "Hosts", "multiSelect": true,
                 "options": [{"label": "a", "description": ""}, {"label": "b", "description": ""},
                             {"label": "c", "description": ""}]},
                {"question": "Anything else?", "header": "Else", "multiSelect": false,
                 "options": [{"label": "No", "description": ""}]}]}})
    }

    #[test]
    fn the_pending_dialog_is_structured() {
        let p = Permissions::default();
        let _rx = p.register("%1", &mixed()).unwrap();
        let d = p.dialog("%1").unwrap();
        assert_eq!(d.question, "Apply?");
        assert_eq!(d.questions.len(), 3);
        assert!(d.questions[0].options[0].recommended);
        assert_eq!(d.questions[0].options[0].label, "Now");
        assert_eq!(d.questions[0].options[0].description, "at once");
        assert!(d.questions[1].multi_select);
        // Answering one by one moves the flat fields on, not the list
        assert_eq!(p.respond("%1", "option:2", None, None), Respond::Done);
        let d = p.dialog("%1").unwrap();
        assert_eq!(d.question, "Which hosts?");
        assert_eq!(d.questions.len(), 3);
    }

    #[test]
    fn all_answers_at_once() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &mixed()).unwrap();
        let given = [
            pick(0, &["1"], None),
            pick(1, &["3", "1"], None),
            pick(2, &[], Some("see /tmp/shot.png")),
        ];
        assert_eq!(p.respond_answers("%1", &given, None), Respond::Done);
        let d = decision(rx.blocking_recv().unwrap());
        assert_eq!(d["behavior"], "allow");
        assert_eq!(
            d["updatedInput"]["answers"],
            json!({"Apply?": "Now (Recommended)", "Which hosts?": "a, c",
                   "Anything else?": "see /tmp/shot.png"})
        );
        assert_eq!(d["updatedInput"]["questions"].as_array().unwrap().len(), 3);
        assert!(p.dialog("%1").is_none());
    }

    #[test]
    fn a_multi_select_question_does_not_decline_the_hook() {
        let p = Permissions::default();
        let mut e = ask(&[("Which?", &["A", "B"])]);
        e["tool_input"]["questions"][0]["multiSelect"] = json!(true);
        let (_, rx) = p.register("%1", &e).unwrap();
        assert_eq!(
            p.respond_answers("%1", &[pick(0, &["1", "2"], None)], None),
            Respond::Done
        );
        assert_eq!(
            decision(rx.blocking_recv().unwrap())["updatedInput"]["answers"],
            json!({"Which?": "A, B"})
        );
    }

    #[test]
    fn bad_answer_sets_keep_the_request() {
        let p = Permissions::default();
        let _rx = p.register("%1", &mixed()).unwrap();
        let ok = [
            pick(0, &["1"], None),
            pick(1, &["2"], None),
            pick(2, &["1"], None),
        ];
        for bad in [
            vec![pick(0, &["1"], None)],
            vec![ok[0].clone(), ok[1].clone(), pick(3, &["1"], None)],
            vec![ok[0].clone(), ok[0].clone(), ok[1].clone(), ok[2].clone()],
            vec![pick(0, &["1", "2"], None), ok[1].clone(), ok[2].clone()],
            vec![ok[0].clone(), ok[1].clone(), pick(2, &["5"], None)],
        ] {
            assert!(
                matches!(p.respond_answers("%1", &bad, None), Respond::Refused(_)),
                "{bad:?}"
            );
        }
        assert!(p.dialog("%1").is_some());
        // A tool permission takes no answers
        let _rx2 = p.register("%2", &bash("ls")).unwrap();
        assert!(matches!(
            p.respond_answers("%2", &ok, None),
            Respond::Refused(_)
        ));
        assert_eq!(p.respond_answers("%9", &ok, None), Respond::NoRequest);
        assert_eq!(p.respond_answers("%1", &ok, None), Respond::Done);
    }

    #[test]
    fn the_one_at_a_time_path_still_works_after_a_refusal() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &mixed()).unwrap();
        assert!(matches!(
            p.respond_answers("%1", &[pick(0, &["9"], None)], None),
            Respond::Refused(_)
        ));
        assert_eq!(p.respond("%1", "option:1", None, None), Respond::Done);
        assert_eq!(p.respond("%1", "option:2", None, None), Respond::Done);
        assert_eq!(p.respond("%1", "keys", Some("x"), None), Respond::Done);
        assert_eq!(
            decision(rx.blocking_recv().unwrap())["updatedInput"]["answers"],
            json!({"Apply?": "Now (Recommended)", "Which hosts?": "b", "Anything else?": "x"})
        );
    }

    #[test]
    fn screen_dialog_that_goes_away_cancels() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &bash("ls")).unwrap();
        // Never on the screen (a prompt the screen rules do not know): stays
        assert!(!p.note_screen("%1", None));
        assert!(!p.note_screen("%1", Some(&Dialog::default())));
        // Seen, then gone: the human answered in the TUI
        assert!(p.note_screen("%1", None));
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

    fn event(name: &str, more: Value) -> Value {
        let mut e = json!({"hook_event_name": name, "session_id": "s"});
        for (k, v) in more.as_object().unwrap() {
            e[k] = v.clone();
        }
        e
    }

    fn subagents(command: &str) -> Value {
        let mut e = bash(command);
        e["agent_id"] = json!("sub1");
        e
    }

    fn on_screen(lines: &[&str]) -> Dialog {
        Dialog {
            id: Some("screen-1".into()),
            question: "Do you want to proceed?".into(),
            detail: lines.iter().map(|l| l.to_string()).collect(),
            warning: Some("Look twice.".into()),
            ..Dialog::default()
        }
    }

    #[test]
    fn a_subagents_request_is_left_to_the_terminal() {
        let p = Permissions::default();
        assert!(!p.release("%1", &bash("ls")), "the main agent's is held");
        assert!(!p.release("%1", &event("PreToolUse", json!({"agent_id": "a"}))));
        assert!(p.release("%1", &subagents("first --one\nsecond --two")));
        assert!(!p.pending("%1") && p.asks("%1"));

        // The screen shows the end of the command, wrapped
        let screen = on_screen(&["second", " --two"]);
        assert!(!p.note_screen("%1", Some(&screen)));
        let shown = p.complete("%1", screen.clone());
        assert_eq!(shown.id, screen.id);
        assert_eq!(shown.warning, screen.warning);
        assert!(shown.detail.iter().any(|l| l == "first --one"));
        let other = on_screen(&["rm x"]);
        assert_eq!(p.complete("%1", other.clone()), other);

        // Answered there
        p.note_screen("%1", None);
        assert!(!p.asks("%1"));
        assert_eq!(p.complete("%1", screen.clone()), screen);
    }

    #[test]
    fn a_released_request_ends_with_its_tool_or_the_next_dialog() {
        let p = Permissions::default();
        p.release("%1", &subagents("ls"));
        p.release("%1", &subagents("pwd"));
        p.note_screen("%1", Some(&on_screen(&["ls"])));
        p.note_screen("%1", Some(&on_screen(&["pwd"])));
        assert_eq!(p.lock_released()["%1"].len(), 1);
        let mut done = subagents("pwd");
        done["hook_event_name"] = json!("PostToolUse");
        p.on_event("%1", &done);
        assert!(!p.asks("%1"));
        p.release("%1", &subagents("ls"));
        p.cancel_missing(&HashSet::new());
        assert!(!p.asks("%1"));
    }

    #[test]
    fn the_screens_warning_joins_the_request() {
        let p = Permissions::default();
        let _rx = p.register("%1", &bash("rm -r x")).unwrap();
        p.note_screen("%1", Some(&on_screen(&["another"])));
        assert_eq!(p.dialog("%1").unwrap().warning, None);
        p.note_screen("%1", Some(&on_screen(&["rm -r x"])));
        let d = p.dialog("%1").unwrap();
        assert_eq!(d.warning.as_deref(), Some("Look twice."));
        assert_ne!(d.id.as_deref(), Some("screen-1"));
    }

    #[test]
    fn only_events_about_the_request_end_it() {
        let ls = json!({"tool_name": "Bash", "tool_input": {"command": "ls"}});
        let ends = |e: Value| {
            let p = Permissions::default();
            let _rx = p.register("%1", &bash("ls")).unwrap();
            let ended = p.on_event("%1", &e);
            assert_eq!(ended, p.dialog("%1").is_none());
            ended
        };
        for e in [
            event("PostToolUse", ls.clone()),
            event("PermissionDenied", ls.clone()),
            event("Stop", json!({})),
            event("Interrupt", json!({})),
            event("UserPromptSubmit", json!({"prompt": "x"})),
            event("SessionStart", json!({"source": "clear"})),
            event("SessionEnd", json!({})),
        ] {
            assert!(ends(e.clone()), "{e}");
        }
        let mut sub = ls.clone();
        sub["agent_id"] = json!("sub1");
        for e in [
            // Another call of a parallel batch, a subagent's, another session's
            event("PreToolUse", json!({"tool_name": "Read", "tool_input": {}})),
            event(
                "PostToolUse",
                json!({"tool_name": "Read", "tool_input": {}}),
            ),
            event("PostToolUse", sub),
            event("Stop", json!({"agent_id": "sub1"})),
            event("Stop", json!({"session_id": "nested"})),
            event("SessionEnd", json!({"session_id": "nested"})),
            event("SessionStart", json!({"source": "compact"})),
            event("Notification", json!({})),
        ] {
            assert!(!ends(e.clone()), "{e}");
        }
    }

    #[test]
    fn tool_use_ids_outrank_the_input() {
        let mut e = bash("ls");
        e["tool_use_id"] = json!("t1");
        let p = Permissions::default();
        let _rx = p.register("%1", &e).unwrap();
        let done = |id: &str| {
            event(
                "PostToolUse",
                json!({"tool_name": "Bash", "tool_input": {"command": "ls"}, "tool_use_id": id}),
            )
        };
        assert!(!p.on_event("%1", &done("t2")));
        assert!(p.on_event("%1", &done("t1")));
    }

    #[test]
    fn an_answer_goes_only_to_the_dialog_it_names() {
        let p = Permissions::default();
        let (_, a) = p.register("%1", &bash("ls A")).unwrap();
        let (_, mut b) = p.register("%1", &bash("rm B")).unwrap();
        let seen = p.dialog("%1").unwrap().id.unwrap();
        assert_eq!(p.respond("%1", "approve", None, Some(&seen)), Respond::Done);
        assert_eq!(decision(a.blocking_recv().unwrap())["behavior"], "allow");
        // The double tap: `rm B` moved up and nobody has seen it
        assert_eq!(
            p.respond("%1", "approve", None, Some(&seen)),
            Respond::Stale
        );
        assert_eq!(p.respond("%1", "approve", None, None), Respond::Stale);
        assert!(b.try_recv().is_err());
        let next = p.dialog("%1").unwrap();
        assert_eq!(next.detail, ["rm B"]);
        assert_eq!(
            p.respond("%1", "deny", None, next.id.as_deref()),
            Respond::Done
        );
        assert_eq!(decision(b.blocking_recv().unwrap())["behavior"], "deny");
    }

    #[test]
    fn each_question_has_its_own_id() {
        let p = Permissions::default();
        let _rx = p
            .register("%1", &ask(&[("A?", &["1", "2"]), ("B?", &["1", "2"])]))
            .unwrap();
        let first = p.dialog("%1").unwrap().id.unwrap();
        assert_eq!(
            p.respond("%1", "option:1", None, Some(&first)),
            Respond::Done
        );
        assert_ne!(p.dialog("%1").unwrap().id.unwrap(), first);
        assert_eq!(
            p.respond("%1", "option:1", None, Some(&first)),
            Respond::Stale
        );
    }

    fn form() -> Value {
        // The documented payload (code.claude.com/docs/en/hooks, "Elicitation input")
        json!({"hook_event_name": "Elicitation", "session_id": "s",
            "mcp_server_name": "my-mcp-server", "message": "Please provide your username",
            "mode": "form", "requested_schema": {"type": "object", "properties": {
                "username": {"type": "string", "title": "Username"}}}})
    }

    #[test]
    fn an_elicitation_form_is_answered_through_the_hook() {
        let p = Permissions::default();
        let (_, rx) = p.register("%1", &form()).unwrap();
        let d = p.dialog("%1").unwrap();
        assert_eq!(d.title.as_deref(), Some("MCP: my-mcp-server"));
        assert_eq!(d.questions.len(), 1);
        assert_eq!(
            p.respond_answers("%1", &[pick(0, &[], Some("alice"))], d.id.as_deref()),
            Respond::Done
        );
        assert_eq!(
            rx.blocking_recv().unwrap().unwrap(),
            json!({"hookSpecificOutput": {"hookEventName": "Elicitation",
                   "action": "accept", "content": {"username": "alice"}}})
        );
        let (_, rx) = p.register("%1", &form()).unwrap();
        assert_eq!(p.respond("%1", "deny", None, None), Respond::Done);
        assert_eq!(
            rx.blocking_recv().unwrap().unwrap()["hookSpecificOutput"]["action"],
            "decline"
        );
        // An `accept` from the hook would keep the URL from opening: the TUI's
        let mut url = form();
        url["mode"] = json!("url");
        assert!(p.register("%1", &url).is_none());
    }
}
