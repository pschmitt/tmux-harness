//! Sending a prompt to an agent: the tmux path of `tmux-harness-core::send`
//! plus what only the daemon knows, which is whether the agent took the
//! prompt (the transcript shows it, or the `UserPromptSubmit` hook fired).
//! See "Sending a prompt" in `docs/design.md`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tmux_harness_core::send::{self, SendError, SendOptions};

use crate::followers::{Replay, Subscription};
use crate::hub::HubEvent;
use crate::model::{AgentKind, ChatItem, SessionInfo};
use crate::server::AppState;
use crate::tmux;

/// How long the transcript or the hook may take to show the prompt
/// (`TMUX_HARNESS_CONFIRM_TIMEOUT_MS` overrides it, for tests).
fn confirm_timeout() -> Duration {
    std::env::var("TMUX_HARNESS_CONFIRM_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .map_or(Duration::from_secs(10), Duration::from_millis)
}

/// The same, when only the hook can tell (no transcript is known).
fn confirm_timeout_hook_only() -> Duration {
    confirm_timeout().mul_f32(0.4)
}

/// What a successful send reports (`POST .../send` body, `sent` frame).
#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    /// The agent took the prompt: the transcript has it as a user item, the
    /// `UserPromptSubmit` hook fired for it, or the agent's API accepted it.
    pub delivered: bool,
    /// What showed it: `transcript`, `hook` or `api`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<&'static str>,
    /// The agent holds the prompt in its queue ("Press up to edit queued
    /// messages") and takes it when the running turn ends. `delivered` is
    /// false until then.
    pub queued: bool,
    /// The agent was generating: the prompt steers the running turn.
    pub steered: bool,
    /// The composer was seen holding exactly the prompt before Enter.
    pub verified: bool,
}

fn pane_locks() -> &'static Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>> {
    static LOCKS: std::sync::OnceLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        std::sync::OnceLock::new();
    LOCKS.get_or_init(Default::default)
}

/// Sends to one pane go one after the other: two pastes must not interleave.
fn pane_lock(pane: &str) -> Arc<tokio::sync::Mutex<()>> {
    pane_locks()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(pane.to_string())
        .or_default()
        .clone()
}

/// Squashed text, for comparing a prompt with what a transcript or hook says.
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether `seen` (a user item or hook prompt) is the `sent` prompt: the transcript may
/// add or strip wrappers around it, so either may contain the other.
fn same_prompt(seen: &str, sent: &str) -> bool {
    let (a, b) = (squash(seen), squash(sent));
    !a.is_empty() && !b.is_empty() && (a == b || a.contains(&b) || b.contains(&a))
}

/// Watches for the agent taking a prompt. Created before the prompt is sent, so that
/// nothing is missed.
struct Confirmer {
    pane: String,
    prompt: String,
    hub: tokio::sync::broadcast::Receiver<HubEvent>,
    transcript: Option<Subscription>,
}

impl Confirmer {
    async fn new(state: &AppState, session: &SessionInfo, prompt: &str) -> Self {
        let hub = state.hub.subscribe();
        let transcript = state
            .followers
            .follow(
                session.agent,
                &PathBuf::from(&session.transcript_path),
                &session.id,
                Replay::Nothing,
            )
            .await;
        Self {
            pane: session.pane_id.clone(),
            prompt: prompt.to_string(),
            hub,
            transcript,
        }
    }

    /// The source that showed the prompt, `None` when none did in time. The error is a
    /// transcript that is followed and did not show it.
    async fn wait(mut self) -> Result<Option<&'static str>, ()> {
        let has_transcript = self.transcript.is_some();
        let limit = if has_transcript {
            confirm_timeout()
        } else {
            confirm_timeout_hook_only()
        };
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        let mut hooks_open = true;
        loop {
            tokio::select! {
                _ = &mut deadline => {
                    return if has_transcript { Err(()) } else { Ok(None) };
                }
                event = self.hub.recv(), if hooks_open => match event {
                    Ok(HubEvent::Hook { pane_id, event }) if pane_id == self.pane => {
                        let name = ["hook_event_name", "hookEventName"]
                            .iter()
                            .find_map(|k| event.get(k).and_then(Value::as_str));
                        let prompt = event.get("prompt").and_then(Value::as_str);
                        if name == Some("UserPromptSubmit")
                            && prompt.is_some_and(|p| same_prompt(p, &self.prompt))
                        {
                            return Ok(Some("hook"));
                        }
                    }
                    // No more hooks: the transcript alone decides.
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => hooks_open = false,
                    _ => {}
                },
                update = async {
                    match self.transcript.as_mut() {
                        Some(t) => t.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let shown = update.items.iter().any(|item| matches!(
                        item,
                        ChatItem::User { text, .. } if same_prompt(text, &self.prompt)
                    ));
                    if shown {
                        return Ok(Some("transcript"));
                    }
                }
            }
        }
    }
}

/// Sends `text` to the session's pane: through the agent's API when it has one attached,
/// else typed into the composer and verified. With `submit` false the text is typed as a
/// draft. Sends to one pane run one after the other.
pub async fn deliver(
    state: &AppState,
    session: &SessionInfo,
    text: &str,
    submit: bool,
    clear_first: bool,
    replaces: Option<String>,
) -> Result<Delivery, SendError> {
    let text = send::normalize_prompt(text);
    send::validate_prompt(&text)?;
    let pane_id = session.pane_id.clone();
    // The screen is about to change: the registry looks fast for a while.
    state.hub.nudge();

    if submit {
        // OpenCode's server takes the prompt without typing it into the pane.
        if let Some(result) = crate::opencode::send(&pane_id, &text, clear_first).await {
            return result.map(|()| api_delivery()).map_err(api_error);
        }
        let p = pane_id.clone();
        if let Ok(Some(label)) =
            tokio::task::spawn_blocking(move || tmux::detect_open_modal(&p)).await
        {
            return Err(SendError::before_write(
                "modal_open",
                format!("Interactive menu open in terminal ({label})"),
            ));
        }
        // A Codex thread attached through the app-server takes the prompt there.
        if !text.is_empty()
            && let Some(result) = crate::codex::prompt(&pane_id, &text, clear_first).await
        {
            return result.map(|()| api_delivery()).map_err(api_error);
        }
    }

    let confirmer = if submit && !text.is_empty() && session.agent == AgentKind::Claude {
        Some(Confirmer::new(state, session, &text).await)
    } else {
        None
    };

    let opts = SendOptions {
        replaces,
        ..SendOptions::new(session.agent, submit, clear_first)
    };
    let report = {
        let lock = pane_lock(&pane_id);
        let _guard = lock.lock().await;
        let p = pane_id.clone();
        tokio::task::spawn_blocking(move || send::send_prompt(&p, &text, &opts))
            .await
            .map_err(|_| {
                SendError::new(
                    "send_failed",
                    send::Phase::AfterEnterUnknown,
                    true,
                    "worker join error",
                )
            })??
    };

    let mut delivery = Delivery {
        queued: report.queued,
        steered: report.steered,
        verified: report.verified,
        ..Delivery::default()
    };
    if !submit {
        return Ok(delivery);
    }
    let Some(confirmer) = confirmer else {
        return Ok(delivery);
    };
    // A queued prompt reaches the transcript when the agent gets to it.
    if report.queued {
        return Ok(delivery);
    }
    match confirmer.wait().await {
        Ok(by) => {
            delivery.delivered = by.is_some();
            delivery.confirmed_by = by;
            Ok(delivery)
        }
        Err(()) => Err(SendError::after_enter(
            "delivery_unconfirmed",
            "the prompt left the composer but the transcript does not show it",
        )),
    }
}

fn api_delivery() -> Delivery {
    Delivery {
        delivered: true,
        confirmed_by: Some("api"),
        ..Delivery::default()
    }
}

/// An error of an agent's API: whether the prompt arrived is not known.
fn api_error(message: String) -> SendError {
    SendError::after_enter("send_failed", message)
}

/// The `error` frame of a failed send.
pub fn error_frame(e: &SendError) -> Value {
    let mut v = e.to_json();
    v["type"] = Value::from("error");
    v
}

/// The `sent` frame of a send that went through.
pub fn sent_frame(d: &Delivery) -> Value {
    let mut v = serde_json::to_value(d).unwrap_or_default();
    v["type"] = Value::from("sent");
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_are_compared_without_whitespace() {
        assert!(same_prompt("fix the\nfailing test", "fix the failing test"));
        assert!(same_prompt("/tmp/a.png\nlook", "look"));
        assert!(!same_prompt("something else", "fix the failing test"));
        assert!(!same_prompt("", "x"));
    }

    #[test]
    fn errors_serialize_with_phase_and_duplicate_risk() {
        let e = SendError::after_enter("delivery_unconfirmed", "m");
        let f = error_frame(&e);
        assert_eq!(f["type"], "error");
        assert_eq!(f["code"], "delivery_unconfirmed");
        assert_eq!(f["phase"], "after_enter_unknown");
        assert_eq!(f["duplicateRisk"], true);
    }
}
