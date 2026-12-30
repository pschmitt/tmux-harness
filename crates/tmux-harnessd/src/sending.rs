//! Sending a prompt to an agent: the tmux path of `tmux-harness-core::send`
//! plus what only the daemon knows, which is whether the agent took the
//! prompt (the transcript shows it, or the `UserPromptSubmit` hook fired).
//! See "Sending a prompt" in `docs/design.md`.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tmux_harness_core::send::{self, SendError, SendOptions, Took};
use tmux_harness_core::send_now;

use crate::followers::{Replay, Subscription};
use crate::hub::{Hub, HubEvent};
use crate::model::{AgentKind, ChatItem, SessionInfo};
use crate::operations;
use crate::order::{self, Place, Target};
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
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct Delivery {
    /// The agent took the prompt: the transcript has it as a user item, the
    /// `UserPromptSubmit` hook fired for it, or the agent's API accepted it.
    pub delivered: bool,
    /// What showed it: `transcript`, `hook` or `api`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<Cow<'static, str>>,
    /// The agent holds the prompt in its queue ("Press up to edit queued
    /// messages") and takes it when the running turn ends. `delivered` is
    /// false until then.
    pub queued: bool,
    /// The agent was generating: the prompt steers the running turn.
    pub steered: bool,
    /// The composer was seen holding exactly the prompt before Enter.
    pub verified: bool,
    /// The draft that `force` took out of the composer, as the screen showed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub erased: Option<String>,
}

/// Why an agent's API did not take a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiFailure {
    /// It never took it: sending again is safe.
    Refused(String),
    /// No answer after it was sent: the agent may have it.
    Unknown(String),
}

impl std::fmt::Display for ApiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Refused(why) | Self::Unknown(why)) = self;
        f.write_str(why)
    }
}

/// Squashed text, for comparing a prompt with what a transcript or hook says.
fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// From this many characters on (without whitespace) a prompt found inside another text is the
/// same prompt; a short one ("yes", "1") is in many texts.
const DISTINCT: usize = 16;

/// Whether `seen` (a user item or hook prompt) is the `sent` prompt: the transcript may
/// add or strip wrappers around it, so a long prompt may be contained in the other (or most of
/// it), and a short one must be the whole text or a line of its own. Images do not
/// count: the app sends their paths, and Claude records them as `[Image #N]`.
fn same_prompt(seen: &str, sent: &str) -> bool {
    let (seen_text, seen_images) = without_images(seen);
    let (sent_text, sent_images) = without_images(sent);
    let (a, b) = (squash(&seen_text), squash(&sent_text));
    if a.is_empty() || b.is_empty() {
        // An image-only prompt
        return a.is_empty() && b.is_empty() && seen_images && sent_images;
    }
    let long = |s: &str| s.chars().count() >= DISTINCT;
    a == b
        || (long(&b) && a.contains(&b))
        || (long(&a) && a.len() * 2 >= b.len() && b.contains(&a))
        || seen
            .lines()
            .any(|line| squash(&without_images(line).0) == b)
}

/// [`same_prompt`] for an item of the transcript, whose images may have been taken
/// out of its text: one of images only has none left.
fn shows(text: &str, images: bool, sent: &str) -> bool {
    same_prompt(text, sent) || (images && text.trim().is_empty() && same_prompt("[Image #1]", sent))
}

/// How many prompts like this one wait in Claude's queue.
pub fn queued_like(hub: &Hub, pane: &str, path: &str, prompt: &str) -> usize {
    hub.claude
        .count_queued(pane, path, |q| same_prompt(q, prompt))
}

/// `text` without its image paths and `[Image #N]` placeholders, and whether it had any.
fn without_images(text: &str) -> (String, bool) {
    const EXTS: [&str; 6] = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".heic"];
    let mut had = false;
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    // `[Image #N]`
    while let Some(i) = rest.find("[Image #") {
        let after = &rest[i + 8..];
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(']') {
            out.push_str(&rest[..i]);
            out.push(' ');
            rest = &after[digits + 1..];
            had = true;
        } else {
            out.push_str(&rest[..i + 8]);
            rest = after;
        }
    }
    out.push_str(rest);
    // Image paths, bare or quoted
    let words: Vec<&str> = out
        .split_whitespace()
        .filter(|w| {
            let w = w.trim_matches(|c| c == '\'' || c == '"');
            let lower = w.to_ascii_lowercase();
            let image = (w.starts_with('/') || w.starts_with("~/"))
                && EXTS.iter().any(|e| lower.ends_with(e));
            had |= image;
            !image
        })
        .collect();
    (words.join(" "), had)
}

/// How often the queue is looked at while a send waits to be confirmed: one `stat` each time.
const QUEUE_LOOK: Duration = Duration::from_millis(200);

/// What showed that the agent has a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    /// It took it: `hook` or `transcript`.
    Taken(&'static str),
    /// It waits in the agent's queue.
    Queued,
}

/// Watches for the agent taking a prompt. Created before the prompt is sent, so that
/// nothing is missed.
struct Confirmer {
    pane: String,
    prompt: String,
    hub: tokio::sync::broadcast::Receiver<HubEvent>,
    transcript: Option<Subscription>,
    /// Claude's records tell what waits in its queue: where they are, and how many like this one
    /// waited before.
    queue: Option<(Arc<Hub>, String, usize)>,
    /// Whether the agent is known to record every prompt: worth the long wait.
    patient: bool,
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
        let queue = (session.agent == AgentKind::Claude && !session.transcript_path.is_empty())
            .then(|| {
                let path = session.transcript_path.clone();
                let before = queued_like(&state.hub, &session.pane_id, &path, prompt);
                (state.hub.clone(), path, before)
            });
        Self {
            pane: session.pane_id.clone(),
            prompt: prompt.to_string(),
            hub,
            transcript,
            queue,
            patient: session.agent == AgentKind::Claude,
        }
    }

    /// Whether the prompt went into the queue since. Claude clears its composer first and
    /// queues a prompt with a file a moment later, when the look at the screen is over.
    fn queued(&self) -> bool {
        self.queue.as_ref().is_some_and(|(hub, path, before)| {
            queued_like(hub, &self.pane, path, &self.prompt) > *before
        })
    }

    /// What showed the prompt, `None` when nothing did in time. The error is a
    /// transcript that is followed and did not show it.
    async fn wait(mut self) -> Result<Option<Shown>, ()> {
        let has_transcript = self.transcript.is_some();
        let limit = if has_transcript && self.patient {
            confirm_timeout()
        } else {
            confirm_timeout_hook_only()
        };
        let deadline = tokio::time::sleep(limit);
        tokio::pin!(deadline);
        let mut hooks_open = true;
        let mut look = tokio::time::interval(QUEUE_LOOK);
        loop {
            tokio::select! {
                _ = look.tick(), if self.queue.is_some() => {
                    if self.queued() {
                        return Ok(Some(Shown::Queued));
                    }
                }
                _ = &mut deadline => {
                    return if has_transcript { Err(()) } else { Ok(None) };
                }
                event = self.hub.recv(), if hooks_open => match event {
                    Ok(HubEvent::Hook { pane_id, event }) if pane_id == self.pane => {
                        let name = ["hook_event_name", "hookEventName"]
                            .iter()
                            .find_map(|k| event.get(k).and_then(Value::as_str));
                        // agy has no prompt event; its model call carries the prompt
                        let prompt = match name {
                            Some("UserPromptSubmit") => event.get("prompt"),
                            Some("PreInvocation") => event.get("lastUserInput"),
                            _ => None,
                        }
                        .and_then(Value::as_str);
                        if prompt.is_some_and(|p| same_prompt(p, &self.prompt))
                        {
                            return Ok(Some(Shown::Taken("hook")));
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
                        ChatItem::User { text, images, .. } if shows(text, !images.is_empty(), &self.prompt)
                    ));
                    if shown {
                        return Ok(Some(Shown::Taken("transcript")));
                    }
                }
            }
        }
    }
}

/// What a client may ask of a send besides the text (see [`SendOptions`]).
#[derive(Clone, Debug, Default)]
pub struct Wishes {
    pub clear_first: bool,
    pub replaces: Option<String>,
    pub force: bool,
    pub when_ready: bool,
    /// Into the running turn: see [`send_now`].
    pub now: bool,
}

/// Why the queued prompts were not handed to the running turn.
#[derive(Debug, PartialEq, Eq)]
pub enum QueueError {
    Nothing,
    Dialog(String),
    Api(ApiFailure),
}

impl From<QueueError> for SendError {
    fn from(e: QueueError) -> Self {
        match e {
            QueueError::Nothing => {
                SendError::before_write("nothing_queued", "no prompt waits in the queue")
            }
            QueueError::Dialog(why) => SendError::before_write("modal_open", why),
            QueueError::Api(e) => api_error(e),
        }
    }
}

/// Hands the prompts that wait in the agent's queue to the running turn: `id` that one where the
/// agent can choose (see the `sendNow` of the `state` frame), else all of them.
pub async fn send_queued(
    state: &AppState,
    place: Place,
    target: &Target,
    id: Option<String>,
) -> Result<(), SendError> {
    let (_turn, session) = order::admit(&state.hub, place, target).await?;
    let pane = session.pane_id.clone();
    state.hub.nudge();
    let only = id.as_deref();
    let through_api = match session.agent {
        AgentKind::Codex => crate::codex::send_queued(&pane, only).await,
        AgentKind::Opencode => crate::opencode::send_queued(&pane, only).await,
        AgentKind::Claude | AgentKind::Agy => return press_queued(state, &session).await,
    };
    match through_api {
        Some(done) => Ok(done?),
        None => Err(SendError::before_write(
            "unsupported",
            "the queue is only reachable through the agent's server, which this pane is not              connected to",
        )),
    }
}

/// Queued prompts that were taken back, by the client's name for the request: they are nowhere else
/// once they left the agent, so a client whose connection broke asks again. In memory only.
static TAKEN: LazyLock<Mutex<Taken>> = LazyLock::new(Mutex::default);
type Taken = VecDeque<(String, Vec<String>)>;
/// How many are kept.
const TAKEN_KEPT: usize = 32;

fn taken() -> std::sync::MutexGuard<'static, Taken> {
    TAKEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Takes prompts out of the agent's queue to edit them: `id` that one where the agent can choose
/// (see the `takeBack` of the `state` frame), else all of them. What they say, oldest first.
pub async fn take_queued(
    state: &AppState,
    place: Place,
    target: &Target,
    id: Option<String>,
    operation: Option<String>,
) -> Result<Vec<String>, SendError> {
    if operation.as_deref().is_some_and(|o| !operations::valid(o)) {
        return Err(SendError::before_write(
            "invalid_operation",
            "operationId: 1 to 64 letters, digits, - and _",
        ));
    }
    // After the one that may still be at it
    let admitted = order::admit(&state.hub, place, target).await;
    if let Some(o) = &operation
        && let Some((_, prompts)) = taken().iter().find(|(name, _)| name == o)
    {
        return Ok(prompts.clone());
    }
    let (_turn, session) = admitted?;
    let pane = session.pane_id.clone();
    state.hub.nudge();
    let only = id.as_deref();
    let through_api = match session.agent {
        AgentKind::Codex => crate::codex::take_queued(&pane, only).await,
        AgentKind::Opencode => crate::opencode::take_queued(&pane, only).await,
        AgentKind::Claude | AgentKind::Agy => Some(Ok(key_queued(state, &session).await?)),
    };
    let prompts = through_api.ok_or_else(|| {
        SendError::before_write(
            "unsupported",
            "the queue is only reachable through the agent's server, which this pane is not \
             connected to",
        )
    })??;
    if let Some(o) = operation {
        let mut taken = taken();
        taken.push_back((o, prompts.clone()));
        if taken.len() > TAKEN_KEPT {
            taken.pop_front();
        }
    }
    Ok(prompts)
}

/// How long agy may take to write down that it has just taken a prompt up.
const AGY_WRITES: Duration = Duration::from_millis(400);

/// The agent's own key takes everything into its composer; a structured source says what that was.
async fn key_queued(state: &AppState, session: &SessionInfo) -> Result<Vec<String>, SendError> {
    let pane = session.pane_id.clone();
    refuse_while_asking(state, session)?;
    let keys = send_now::take_back_key(session.agent, &session.transcript_path)
        .map_err(|why| SendError::before_write("unsupported", why))?;
    let hub = state.hub.clone();
    let path = session.transcript_path.clone();
    let agy = session.agent == AgentKind::Agy;
    let timing = send::Timing::default();
    let nothing = || SendError::before_write("nothing_queued", "no prompt waits in the queue");
    let work = move || {
        if agy {
            if hub.agy.whole_queue(&pane, &path).is_empty() {
                return Err(nothing());
            }
            let pressed = Instant::now();
            let taken = send::take_queued(&pane, &keys, false, &timing, |shown| {
                if pressed.elapsed() < AGY_WRITES {
                    return None;
                }
                let left = hub.agy.whole_queue(&pane, &path);
                if left.is_empty() {
                    return Some(Took::Gone);
                }
                send::shows_end(shown?, &left.join("\n")).then_some(Took::Back(left))
            });
            if taken.is_ok() {
                hub.agy.taken_back(&pane);
            }
            return taken;
        }
        if hub.claude.queued(&pane, &path).is_none_or(|q| q.is_empty()) {
            return Err(nothing());
        }
        let mark = hub.claude.pops(&pane, &path);
        let mut last = 0;
        send::take_queued(&pane, &keys, true, &timing, |shown| {
            let popped = hub.claude.popped_since(&pane, &path, mark);
            // One record for each: all of them once no more come
            let whole = !popped.is_empty() && popped.len() == last;
            last = popped.len();
            if whole && shown.is_some() {
                return Some(Took::Back(popped));
            }
            let gone = popped.is_empty()
                && hub
                    .claude
                    .queued(&pane, &path)
                    .is_some_and(|q| q.is_empty());
            gone.then_some(Took::Gone)
        })
    };
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| SendError::after_enter("send_failed", "worker join error"))?
}

/// A key would go to the question, not to the composer.
fn refuse_while_asking(state: &AppState, session: &SessionInfo) -> Result<(), SendError> {
    let pane = &session.pane_id;
    let asks = session.dialog.is_some()
        || state.hub.permissions.pending(pane)
        || state.hub.agy.question(pane).is_some();
    if asks {
        return Err(SendError::before_write(
            "modal_open",
            "a question is open in the terminal",
        ));
    }
    Ok(())
}

/// The agent's own key on an empty composer.
async fn press_queued(state: &AppState, session: &SessionInfo) -> Result<(), SendError> {
    let pane = session.pane_id.clone();
    refuse_while_asking(state, session)?;
    let key = send_now::now_key(session.agent, &session.transcript_path)
        .map_err(|why| SendError::before_write("unsupported", why))?;
    if key.immediate {
        return Err(SendError::before_write(
            "unsupported",
            "agy is set to send at once (queuedMessages in its settings): no key sends what waits",
        ));
    }
    let waiting = session.agent == AgentKind::Claude
        && state
            .hub
            .claude
            .queued(&pane, &session.transcript_path)
            .is_some_and(|q| !q.is_empty());
    tokio::task::spawn_blocking(move || send::send_queued_now(&pane, &key.keys, waiting))
        .await
        .map_err(|_| SendError::after_enter("send_failed", "worker join error"))?
}

/// Sends `text` to the session's pane: through the agent's API when it has one attached,
/// else typed into the composer and verified. With `submit` false the text is typed as a
/// draft. It waits for its turn (see [`crate::order`]), which ends when the prompt left the
/// composer: the next action does not wait for the agent to confirm it.
pub async fn deliver(
    state: &AppState,
    place: Place,
    target: &Target,
    text: &str,
    submit: bool,
    wishes: Wishes,
) -> Result<Delivery, SendError> {
    let Wishes {
        clear_first,
        replaces,
        force,
        when_ready,
        now,
    } = wishes;
    let text = send::normalize_prompt(text);
    send::validate_prompt(&text)?;
    let (turn, session) = order::admit(&state.hub, place, target).await?;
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

    if submit && state.hub.agy.question(&pane_id).is_some() {
        return Err(SendError::before_write(
            "modal_open",
            "a question is open in the terminal",
        ));
    }
    // What the TUI runs itself (`/clear`, `!ls`) is no prompt; Claude's transcript has it anyway
    let command = text.starts_with(['/', '!']);
    let confirmer =
        if submit && !text.is_empty() && (session.agent == AgentKind::Claude || !command) {
            Some(Confirmer::new(state, &session, &text).await)
        } else {
            None
        };

    // Commands are run by the TUI itself, at once or when it can
    let submit_keys = if submit && now && !command {
        send_now::now_key(session.agent, &session.transcript_path)
            .map_err(|why| SendError::before_write("unsupported", why))?
            .keys
    } else {
        vec!["Enter".into()]
    };

    let opts = SendOptions {
        replaces,
        force,
        when_ready,
        submit_keys,
        ..SendOptions::new(session.agent, submit, clear_first)
    };
    let report = {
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
    drop(turn);

    let mut delivery = Delivery {
        queued: report.queued,
        steered: report.steered,
        verified: report.verified,
        erased: report.erased,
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
        Ok(shown) => {
            match shown {
                Some(Shown::Taken(by)) => {
                    delivery.delivered = true;
                    delivery.confirmed_by = Some(Cow::Borrowed(by));
                }
                Some(Shown::Queued) => delivery.queued = true,
                None => {}
            }
            Ok(delivery)
        }
        // Only Claude's transcript is known to show every prompt at once; the others are told
        // as not confirmed
        Err(()) if session.agent != AgentKind::Claude => Ok(delivery),
        Err(()) => Err(SendError::after_enter(
            "delivery_unconfirmed",
            "the prompt left the composer but the transcript does not show it",
        )),
    }
}

fn api_delivery() -> Delivery {
    Delivery {
        delivered: true,
        confirmed_by: Some("api".into()),
        ..Delivery::default()
    }
}

/// An error of an agent's API, with whether the prompt may have arrived.
fn api_error(e: ApiFailure) -> SendError {
    match e {
        ApiFailure::Refused(why) => SendError::before_write("send_failed", why),
        ApiFailure::Unknown(why) => SendError::after_enter("send_failed", why),
    }
}

/// [`deliver`] with `submit`, once per `id`.
pub async fn submit(
    state: AppState,
    place: Place,
    target: Target,
    text: String,
    wishes: Wishes,
    id: Option<String>,
) -> Result<Delivery, SendError> {
    if id.as_deref().is_some_and(|id| !operations::valid(id)) {
        return Err(SendError::before_write(
            "invalid_operation",
            "operationId: 1 to 64 letters, digits, - and _",
        ));
    }
    let send = async move {
        deliver(&state, place, &target, &text, true, wishes)
            .await
            .inspect_err(|e| crate::server::log_failed_send(&target.session, e))
    };
    match id {
        Some(id) => operations::operations().once(id, send).await,
        None => order::complete(send)
            .await
            .unwrap_or_else(|| Err(SendError::after_enter("send_failed", "worker join error"))),
    }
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
        // A short prompt is in many texts
        assert!(!same_prompt("yes, and then deploy it", "yes"));
        assert!(!same_prompt("1", "option 1 please"));
        assert!(same_prompt("<note>\nyes\n</note>", "yes"));
        assert!(same_prompt(
            "<wrapped> fix the failing test now </wrapped>",
            "fix the failing test now"
        ));
        assert!(!same_prompt(
            "fix the failing test",
            &"fix the failing test and then ".repeat(5)
        ));
        // Claude records an image the app sent by path as a placeholder
        assert!(same_prompt(
            "[Image #40] Here's an interesting bug",
            "/home/u/.cache/tmux-harness/uploads/e4c8_pasted.jpg Here's an interesting bug"
        ));
        assert!(same_prompt(
            "[Image #3]\n[Image #4] two shots",
            "'/u/a.png' /u/b.JPEG two shots"
        ));
        assert!(same_prompt("[Image #7]", "/u/only.png"));
        assert!(shows("", true, "/u/only.png"));
        assert!(!shows("", true, "look at this"));
        assert!(!shows("", false, "/u/only.png"));
        assert!(!same_prompt("[Image #7]", "look at this"));
        assert!(!same_prompt(
            "[Image #7] other text",
            "/u/a.png look at this"
        ));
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
