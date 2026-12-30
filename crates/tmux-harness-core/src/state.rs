//! Agent states and the mapping from agent hook events to them.
//!
//! Claude Code and Codex share the hook payload schema: a JSON object on
//! stdin with `hook_event_name` and event-specific fields. The daemon applies
//! the resulting [`Action`] to an agent's state and mirrors it to the pane
//! options `@harness_state`, `@harness_since` and `@harness_prompt`, so it
//! survives a daemon restart.

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Waiting for the next prompt, already seen.
    Idle,
    /// Finished a turn while the user looked elsewhere.
    Done,
    /// Busy with a turn.
    Working,
    /// Blocked on the user: a permission prompt or a question.
    Waiting,
    /// The turn ended with an error.
    Error,
}

impl State {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "idle" => Some(Self::Idle),
            "done" => Some(Self::Done),
            "working" => Some(Self::Working),
            "waiting" => Some(Self::Waiting),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Done => "done",
            Self::Working => "working",
            Self::Waiting => "waiting",
            Self::Error => "error",
        }
    }

    /// How loudly a window should report this state; a window with several
    /// agents shows its most urgent one.
    pub fn urgency(self) -> u8 {
        match self {
            Self::Idle => 0,
            Self::Working => 1,
            Self::Done => 2,
            Self::Error => 3,
            Self::Waiting => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Done => "done",
            Self::Working => "working",
            Self::Waiting => "needs input",
            Self::Error => "error",
        }
    }
}

/// What a hook event does to the pane's state.
#[derive(Debug, PartialEq, Eq)]
pub enum Action {
    /// Set the state and restart the clock.
    Set(State),
    /// A new prompt: working, with the prompt as the summary.
    Prompt(String),
    /// A model call starts (agy has no prompt event): working with this
    /// prompt, unless already working (the clock and summary stay).
    Begin(String),
    /// Back to working unless already working (keeps the clock running
    /// through tool calls; ends a permission wait once the tool ran).
    Resume,
    /// The turn ended: `done`, or `idle` when the user is looking at it.
    Finished,
    /// The agent says it is at rest, without telling that a turn ended: ends
    /// `working` like `Finished`, a wait or an unknown state as `idle`.
    Settle,
    /// The session ended: forget everything.
    Clear,
    Ignore,
}

pub fn action_for(event: &Value) -> Action {
    // Claude and Codex send snake_case keys, Antigravity (agy) camelCase ones
    let name = event
        .get("hook_event_name")
        .or_else(|| event.get("hookEventName"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let field = |k: &str| event.get(k).and_then(Value::as_str).unwrap_or_default();
    match name {
        "PreInvocation" => Action::Begin(summarize(field("lastUserInput"), 160)),
        "PostInvocation" => Action::Resume,
        // A compaction restarts the session in the middle of a turn
        "SessionStart" if field("source") == "compact" => Action::Ignore,
        "SessionStart" => Action::Set(State::Idle),
        "UserPromptSubmit" => Action::Prompt(summarize(field("prompt"), 160)),
        // Claude runs background subagents in the same session and tags their hook events with
        // `agent_id`: their tool calls must not make a finished main turn look busy again
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" if !field("agent_id").is_empty() => {
            Action::Ignore
        }
        // agy asks with a tool of its own and has no other hook for it
        "PreToolUse" if crate::agy_question::is_question(event) => Action::Set(State::Waiting),
        "PreToolUse" | "PostToolUse" | "PostToolUseFailure" => Action::Resume,
        "PermissionRequest" => Action::Set(State::Waiting),
        // agy's OSC 7501 status, reported by `tmux-harness osc-tap` (see `osc7501`)
        "OscState" => match crate::osc7501::OscStatus::parse(field("state")) {
            Some(crate::osc7501::OscStatus::Working) => Action::Resume,
            Some(crate::osc7501::OscStatus::Idle | crate::osc7501::OscStatus::Done) => {
                Action::Settle
            }
            Some(status) => Action::Set(status.state()),
            None => Action::Ignore,
        },
        // The tool was refused (the auto-mode classifier, a rule): the dialog, if any, is over
        // and the model goes on
        "PermissionDenied" => Action::Resume,
        // The daemon's own, after it answered a held request: no hook says so before the tool ends
        "PermissionAnswered" => Action::Resume,
        // An MCP server asks the user for input: a wait, like a permission prompt; the
        // answer is given in the TUI
        "Elicitation" => Action::Set(State::Waiting),
        "ElicitationResult" => Action::Resume,
        // Esc or Ctrl+C ended the turn; Claude fires no `Stop` for it
        "Interrupt" => Action::Finished,
        // A subagent finished; the main turn goes on (its own `Stop` ends it)
        "SubagentStop" | "SubagentStart" => Action::Ignore,
        "Notification" => match field("notification_type") {
            "permission_prompt" | "elicitation_dialog" => Action::Set(State::Waiting),
            "" if field("message").contains("permission") => Action::Set(State::Waiting),
            _ => Action::Ignore,
        },
        "Stop" => Action::Finished,
        "StopFailure" => Action::Set(State::Error),
        "SessionEnd" => Action::Clear,
        _ => Action::Ignore,
    }
}

/// What a hook event says about a compaction of the conversation: `Some(true)` when Claude is
/// about to compact (`PreCompact`), `Some(false)` when it ended (`PostCompact`, or the
/// `SessionStart` with source `compact` that follows) or the session moved on.
pub fn compaction_of(event: &Value) -> Option<bool> {
    let name = event
        .get("hook_event_name")
        .or_else(|| event.get("hookEventName"))
        .and_then(Value::as_str)?;
    match name {
        "PreCompact" => Some(true),
        "PostCompact" | "Stop" | "StopFailure" | "SessionEnd" | "UserPromptSubmit" => Some(false),
        "SessionStart" => Some(false),
        _ => None,
    }
}

/// One line of at most `max` characters: whitespace collapsed, control
/// characters dropped, and safe to pass to tmux as a single argument (tmux
/// splits commands at arguments that end with `;`).
pub fn summarize(text: &str, max: usize) -> String {
    let mut out = String::new();
    for word in text.split_whitespace() {
        let word: String = word.chars().filter(|c| !c.is_control()).collect();
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word);
        if out.chars().count() > max {
            break;
        }
    }
    if out.chars().count() > max {
        out = out.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
    }
    while out.ends_with(';') {
        out.pop();
    }
    if out == "{" || out == "}" {
        out.clear();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn maps_claude_events() {
        assert_eq!(
            action_for(&json!({"hook_event_name": "UserPromptSubmit", "prompt": "fix\n the  bug"})),
            Action::Prompt("fix the bug".into())
        );
        assert_eq!(
            action_for(
                &json!({"hook_event_name": "Notification", "notification_type": "permission_prompt"})
            ),
            Action::Set(State::Waiting)
        );
        assert_eq!(
            action_for(
                &json!({"hook_event_name": "Notification", "notification_type": "idle_prompt"})
            ),
            Action::Ignore
        );
        assert_eq!(
            action_for(&json!({"hook_event_name": "PostToolUse"})),
            Action::Resume
        );
        assert_eq!(
            action_for(&json!({"hook_event_name": "Stop"})),
            Action::Finished
        );
        assert_eq!(
            action_for(&json!({"hook_event_name": "SessionStart", "source": "compact"})),
            Action::Ignore
        );
        assert_eq!(
            action_for(&json!({"hook_event_name": "SessionEnd"})),
            Action::Clear
        );
        assert_eq!(action_for(&json!({})), Action::Ignore);
        assert_eq!(
            action_for(&json!({"hookEventName": "PreInvocation", "lastUserInput": "fix\n it"})),
            Action::Begin("fix it".into())
        );
        assert_eq!(
            action_for(&json!({"hookEventName": "Stop"})),
            Action::Finished
        );
    }

    #[test]
    fn newer_claude_events_map_to_states() {
        let on = |name: &str| action_for(&json!({"hook_event_name": name}));
        assert_eq!(on("PermissionDenied"), Action::Resume);
        assert_eq!(on("Elicitation"), Action::Set(State::Waiting));
        assert_eq!(on("ElicitationResult"), Action::Resume);
        assert_eq!(on("Interrupt"), Action::Finished);
        // A subagent's end does not end the main turn
        assert_eq!(on("SubagentStop"), Action::Ignore);
        assert_eq!(on("PostModelSwitch"), Action::Ignore);
        let osc = |state: &str| action_for(&json!({"hook_event_name": "OscState", "state": state}));
        assert_eq!(osc("blocked"), Action::Set(State::Waiting));
        assert_eq!(osc("working"), Action::Resume);
        assert_eq!(osc("done"), Action::Settle);
        assert_eq!(osc("idle"), Action::Settle);
        assert_eq!(osc("nonsense"), Action::Ignore);
    }

    #[test]
    fn summarize_is_tmux_safe() {
        assert_eq!(summarize("a;", 10), "a");
        assert_eq!(summarize("{", 10), "");
        assert_eq!(summarize("one two three", 7), "one tw…");
        assert_eq!(summarize("x\u{7}y", 10), "xy");
    }

    #[test]
    fn urgency_orders_states() {
        assert!(State::Waiting.urgency() > State::Done.urgency());
        assert!(State::Done.urgency() > State::Working.urgency());
        for s in ["idle", "done", "working", "waiting", "error"] {
            assert_eq!(State::parse(s).unwrap().as_str(), s);
        }
    }

    #[test]
    fn subagent_tool_calls_do_not_resume_the_main_turn() {
        let ev = json!({"hook_event_name": "PreToolUse", "agent_id": "a1b2", "agent_type": "general-purpose"});
        assert!(matches!(action_for(&ev), Action::Ignore));
        let main = json!({"hook_event_name": "PreToolUse"});
        assert!(matches!(action_for(&main), Action::Resume));
        let perm = json!({"hook_event_name": "PermissionRequest", "agent_id": "a1b2"});
        assert!(matches!(action_for(&perm), Action::Set(State::Waiting)));
    }

    #[test]
    fn compaction_hooks_start_and_end_a_compaction() {
        let on = |name: &str| compaction_of(&json!({"hook_event_name": name}));
        assert_eq!(on("PreCompact"), Some(true));
        for end in [
            "PostCompact",
            "Stop",
            "StopFailure",
            "SessionEnd",
            "UserPromptSubmit",
        ] {
            assert_eq!(on(end), Some(false), "{end}");
        }
        assert_eq!(
            compaction_of(&json!({"hook_event_name": "SessionStart", "source": "compact"})),
            Some(false)
        );
        assert_eq!(on("PreToolUse"), None);
        // A compaction is no turn: the state is left alone
        assert_eq!(
            action_for(&json!({"hook_event_name": "PreCompact"})),
            Action::Ignore
        );
    }
}
