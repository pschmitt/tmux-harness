//! Follows the servers inside agy: the own server of every window started with a token, and
//! the shared server for the windows attached to it. State and dialogs come from their streams,
//! and answers and stops go through their API (see `tmux_harness_core::agy_server` and
//! `docs/design.md`).
//!
//! The daemon never starts a server. What a server does not offer (prompts with the window's
//! settings, a request of an unknown kind) stays with the terminal.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::AsyncReadExt;
use tokio::sync::broadcast::{Receiver, error::RecvError};

use tmux_harness_core::agy_server::{Envelopes, Server, Track, Tracker, envelope, server_of};
use tmux_harness_core::model::{AgentKind, QuestionAnswer};
use tmux_harness_core::resets::{Outcome, Resets};
use tmux_harness_core::send::SendError;
use tmux_harness_core::state::{Action, State};

use crate::followers::raw_session_id;
use crate::hub::{Hub, HubEvent};
use crate::opencode::{exchange, open_stream};
use crate::permissions::Respond;
use crate::registry::{apply_backend_state, asks_for_folder, release_backend};
use crate::resets::{Used, Wanted};
use crate::sending::ApiFailure;

/// How long to wait before connecting to a server again while a window should have one.
const RETRY: Duration = Duration::from_secs(5);

/// Finds the server that runs a conversation for its window.
type Find = Box<dyn Fn(&str) -> Option<Server> + Send + Sync>;

static BACKEND: OnceLock<Arc<Backend>> = OnceLock::new();

/// How many panes the agent's server tells about.
pub fn attached() -> usize {
    BACKEND.get().map_or(0, |b| b.lock().attached.len())
}

/// Starts the backend, or its manager again after that ended. Call it from
/// within the runtime.
pub fn spawn(hub: Arc<Hub>) -> tokio::task::JoinHandle<()> {
    let backend = BACKEND.get_or_init(|| Arc::new(Backend::new(hub, Box::new(server_of))));
    tokio::spawn(backend.clone().run())
}

/// Answers the open request of the pane's conversation (`approve`, `deny`, `option:N`, free
/// text, all `answers`) or stops its turn (`escape`). `NoRequest` when the server has no say.
pub async fn respond(
    pane: &str,
    action: &str,
    text: Option<&str>,
    answers: Option<&[QuestionAnswer]>,
    seen: Option<&str>,
) -> Respond {
    match BACKEND.get() {
        Some(b) => b.respond(pane, action, text, answers, seen).await,
        None => Respond::NoRequest,
    }
}

/// The account's saved resets, from the server of any open window; `None` without one. The
/// inner `None`: it does not tell of any.
pub async fn resets() -> Option<Result<Option<Resets>, ApiFailure>> {
    let server = BACKEND.get()?.any()?;
    let answer = ask(&server, "RetrieveUserQuotaSummary", &json!({})).await;
    Some(answer.map(|a| tmux_harness_core::resets::agy(&a)))
}

/// Uses a saved reset. `repeated`: the same key was sent before, and its answer never came.
pub async fn use_reset(wanted: &Wanted, repeated: bool) -> Result<Used, SendError> {
    match BACKEND.get().and_then(|b| Some((b, b.any()?))) {
        Some((b, server)) => {
            let used = use_reset_of(&server, wanted, repeated).await?;
            b.hub.set_agent_limit(AgentKind::Agy, None);
            Ok(used)
        }
        None => Err(SendError::before_write(
            "reset_refused",
            "no Antigravity server is connected; open an Antigravity conversation first",
        )),
    }
}

async fn use_reset_of(server: &Server, wanted: &Wanted, repeated: bool) -> Result<Used, SendError> {
    let refused = |why: String| SendError::before_write("reset_refused", why);
    let read = || async {
        let answer = ask(server, "RetrieveUserQuotaSummary", &json!({})).await?;
        Ok::<_, ApiFailure>(tmux_harness_core::resets::agy(&answer))
    };
    let Some(id) = &wanted.id else {
        return Err(refused("say which reset to use".into()));
    };
    if !repeated {
        let now = read().await.map_err(|e| refused(e.to_string()))?;
        wanted.check(now.as_ref())?;
    }
    wanted.begin();
    let body = json!({"resetId": id, "requestId": wanted.key});
    let left = match ask(server, "ClaimBankedQuotaReset", &body).await {
        // The last one gone, the list is left out
        Ok(answer) => tmux_harness_core::resets::agy(&answer).unwrap_or_default(),
        // Refused the second time because the first did it? The count tells
        Err(ApiFailure::Refused(why)) if repeated => match read().await {
            Ok(now) if now.as_ref().map_or(0, |r| r.available) < wanted.available => {
                now.unwrap_or_default()
            }
            Ok(_) => return Err(wanted.failed(ApiFailure::Refused(why))),
            Err(_) => return Err(wanted.failed(ApiFailure::Unknown(why))),
        },
        Err(e) => return Err(wanted.failed(e)),
    };
    crate::resets::note(crate::resets::AGY, Some(left.clone()));
    Ok(wanted.end(Outcome::Reset, Some(left)))
}

/// One call about the account.
async fn ask(server: &Server, method: &str, body: &Value) -> Result<Value, ApiFailure> {
    let body = body.to_string();
    let mut request = server.request_head(method, "application/json", body.len());
    request.push_str(&body);
    let (status, body) = exchange(&server.address(), request.as_bytes()).await?;
    let answer = serde_json::from_slice::<Value>(&body).ok();
    if (200..300).contains(&status) {
        return answer.ok_or_else(|| ApiFailure::Unknown("agy's server gave no JSON".into()));
    }
    let said = |key: &str| Some(answer.as_ref()?.get(key)?.as_str()?.to_string());
    let why = said("message").unwrap_or_else(|| format!("agy's server answered {status}"));
    // Its own server has no answer from the one behind it
    let open = [
        "unavailable",
        "deadline_exceeded",
        "unknown",
        "internal",
        "canceled",
        "aborted",
    ];
    if said("code").is_none_or(|c| open.contains(&c.as_str())) {
        Err(ApiFailure::Unknown(why))
    } else {
        Err(ApiFailure::Refused(why))
    }
}

#[derive(Default)]
struct Inner {
    /// The servers with a connected stream.
    trackers: HashMap<Server, Tracker>,
    /// The panes whose state a server owns.
    attached: HashSet<String>,
}

struct Backend {
    hub: Arc<Hub>,
    find: Find,
    inner: Mutex<Inner>,
    /// Held while the panes are written: of two passes at once, the older could end last.
    applying: Mutex<()>,
}

/// What an action does to a conversation: the method and its interaction, or none.
#[derive(Debug, PartialEq)]
enum Call {
    Interact(Value),
    Cancel,
    None,
}

/// The call for `action`, or why it is refused.
fn call_for(
    track: &Track,
    action: &str,
    text: Option<&str>,
    answers: Option<&[QuestionAnswer]>,
) -> Result<Call, String> {
    if action == "escape" {
        if let Some(skip) = track.skip() {
            return Ok(Call::Interact(skip));
        }
        if track.dialog().is_some() {
            return track.decide("deny").map(Call::Interact);
        }
        return Ok(if track.running {
            Call::Cancel
        } else {
            Call::None
        });
    }
    if let Some(given) = answers {
        return if track.asks_questions() {
            track.answers(given).map(Call::Interact)
        } else {
            Ok(Call::None)
        };
    }
    let option = action.strip_prefix("option:");
    let decides = matches!(action, "approve" | "deny") || option.is_some();
    if !track.asks_questions() {
        return if decides && track.dialog().is_some() {
            track.decide(action).map(Call::Interact)
        } else {
            Ok(Call::None)
        };
    }
    let answer = match (option, action, text) {
        (Some(key), ..) => QuestionAnswer {
            question: 0,
            options: vec![key.to_string()],
            text: None,
        },
        (_, "keys", Some(text)) => QuestionAnswer {
            question: 0,
            options: Vec::new(),
            text: Some(text.to_string()),
        },
        _ if decides => return Err(format!("answer with option:N, not {action}")),
        _ => return Ok(Call::None),
    };
    if track.dialog().is_some_and(|d| d.questions.len() != 1) {
        return Err("answer all questions at once".into());
    }
    track.answers(&[answer]).map(Call::Interact)
}

/// What the registry should hold for a conversation.
fn action_for(track: &Track, current: Option<&str>) -> Action {
    if track.dialog().is_some() {
        Action::Set(State::Waiting)
    } else if track.running {
        Action::Resume
    } else if track.failed {
        Action::Set(State::Error)
    } else {
        match current {
            Some("working" | "waiting") => Action::Finished,
            None => Action::Set(State::Idle),
            _ => Action::Ignore,
        }
    }
}

/// What the server's answer to an interaction means.
fn outcome(status: u16, body: &[u8]) -> Respond {
    if (200..300).contains(&status) {
        return Respond::Done;
    }
    let message = serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| Some(v.get("message")?.as_str()?.to_string()))
        .unwrap_or_else(|| format!("agy's server answered {status}"));
    // The step does not wait any more: answered in a window, or stopped
    if message.contains("input not registered") {
        Respond::Stale
    } else {
        Respond::Refused(message)
    }
}

fn is_agy(event: &HubEvent) -> bool {
    match event {
        HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session } => {
            session.agent == AgentKind::Agy
        }
        HubEvent::SessionReplaced { .. } | HubEvent::SessionRemoved { .. } => true,
        _ => false,
    }
}

/// Waits until something about an agy session changed.
async fn agy_changed(events: &mut Receiver<HubEvent>) {
    loop {
        match events.recv().await {
            Ok(event) if is_agy(&event) => return,
            Ok(_) => {}
            Err(RecvError::Lagged(_)) => return,
            Err(RecvError::Closed) => std::future::pending().await,
        }
    }
}

impl Backend {
    fn new(hub: Arc<Hub>, find: Find) -> Self {
        Self {
            hub,
            find,
            inner: Mutex::new(Inner::default()),
            applying: Mutex::new(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A connected server; all are signed in to the same account.
    fn any(&self) -> Option<Server> {
        self.lock().trackers.keys().next().cloned()
    }

    /// The windows with a server to follow: the server, the conversation and the pane.
    fn windows(&self) -> Vec<(Server, String, String)> {
        self.hub
            .sessions()
            .into_iter()
            .filter(|s| s.agent == AgentKind::Agy)
            .filter_map(|s| {
                let id = raw_session_id(&s.id)?;
                Some(((self.find)(&id)?, id, s.pane_id))
            })
            .collect()
    }

    /// Keeps one connection to every server that a window uses.
    async fn run(self: Arc<Self>) {
        let mut events = self.hub.subscribe();
        // They end with this manager: the next one opens its own
        let mut streams: HashMap<Server, tokio::task::JoinSet<()>> = HashMap::new();
        loop {
            let wanted: HashSet<Server> = self.windows().into_iter().map(|w| w.0).collect();
            streams.retain(|server, stream| {
                let keep = wanted.contains(server);
                if !keep {
                    self.lock().trackers.remove(server);
                }
                keep && stream.try_join_next().is_none()
            });
            for server in &wanted {
                if !streams.contains_key(server) {
                    let (me, to) = (self.clone(), server.clone());
                    let mut stream = tokio::task::JoinSet::new();
                    stream.spawn(async move { me.follow(&to).await });
                    streams.insert(server.clone(), stream);
                }
            }
            // A window opened or switched, or the registry's own pass wrote a state
            self.apply().await;
            let missing = self.lock().trackers.len() < wanted.len();
            tokio::select! {
                () = agy_changed(&mut events) => {}
                () = tokio::time::sleep(RETRY), if missing => {}
            }
        }
    }

    /// Follows one server until its stream ends.
    async fn follow(self: &Arc<Self>, server: &Server) {
        let (me, to) = (self.clone(), server.clone());
        let ended = crate::supervise::contained(async move { me.stream(&to).await }).await;
        if let Ok(Err(e)) = &ended {
            tracing::debug!(?server, "agy: no server connection: {e}");
        }
        self.hub
            .note_pass_result("agy.connection", ended.map(|_| ()));
        let was_connected = self.lock().trackers.remove(server).is_some();
        if was_connected {
            // Tells `run` too, through the session it gives back
            self.apply().await;
        }
        // Not at once again
        tokio::time::sleep(RETRY).await;
    }

    /// One connection. The server sends nothing while nothing happens, so silence is no error.
    async fn stream(self: &Arc<Self>, server: &Server) -> Result<(), String> {
        let body = envelope(b"{}");
        let mut request = server
            .request_head(
                "JetboxSubscribeToSummaries",
                "application/connect+json",
                body.len(),
            )
            .into_bytes();
        request.extend(body);
        let mut conn = open_stream(&server.address(), &request).await?;
        self.lock()
            .trackers
            .insert(server.clone(), Tracker::default());
        tracing::debug!(?server, "agy: following");
        let mut envelopes = Envelopes::default();
        let mut buf = vec![0u8; 16 * 1024];
        let mut bytes = conn.decode(&[])?;
        loop {
            let mut changed = false;
            for message in envelopes.feed(&bytes)? {
                if let Some(tracker) = self.lock().trackers.get_mut(server) {
                    changed |= tracker.apply(&message);
                }
            }
            if changed {
                self.apply().await;
            }
            if conn.finished() {
                return Err("the stream ended".into());
            }
            let n = conn
                .stream
                .read(&mut buf)
                .await
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("the connection closed".into());
            }
            bytes = conn.decode(&buf[..n])?;
        }
    }

    async fn apply(self: &Arc<Self>) {
        let me = self.clone();
        let result = tokio::task::spawn_blocking(move || me.apply_all()).await;
        self.hub.note_pass_result("agy", result);
    }

    /// Writes state and dialog of every attached pane. Blocking: it writes pane options.
    fn apply_all(&self) {
        let _one = self.applying.lock().unwrap_or_else(|e| e.into_inner());
        let windows = self.windows();
        let (plan, gone) = {
            let mut inner = self.lock();
            let plan: Vec<(String, Track)> = windows
                .into_iter()
                .filter_map(|(server, id, pane)| {
                    let track = inner.trackers.get(&server)?.get(&id)?;
                    // The server knows nothing of the question for the folder
                    (track.supported() && !self.asks_for_folder(&pane))
                        .then(|| (pane, track.clone()))
                })
                .collect();
            let now: HashSet<String> = plan.iter().map(|(p, _)| p.clone()).collect();
            let gone: Vec<String> = inner.attached.difference(&now).cloned().collect();
            inner.attached = now;
            (plan, gone)
        };
        for pane in gone {
            if self.asks_for_folder(&pane) {
                // The question on the screen stays
                self.hub.set_backend(&pane, false);
            } else {
                release_backend(&self.hub, &pane);
            }
        }
        for (pane, track) in plan {
            self.hub.set_backend(&pane, true);
            apply_backend_state(&self.hub, &pane, None, track.dialog(), |current| {
                action_for(&track, current)
            });
        }
    }

    fn asks_for_folder(&self, pane: &str) -> bool {
        let session = self.hub.find(pane);
        asks_for_folder(session.and_then(|s| s.dialog).as_ref())
    }

    fn target(&self, pane: &str) -> Option<(Server, String, Track)> {
        if self.asks_for_folder(pane) {
            return None;
        }
        let (server, id, _) = self.windows().into_iter().find(|(_, _, p)| p == pane)?;
        let track = self.lock().trackers.get(&server)?.get(&id)?.clone();
        track.supported().then_some((server, id, track))
    }

    async fn respond(
        self: &Arc<Self>,
        pane: &str,
        action: &str,
        text: Option<&str>,
        answers: Option<&[QuestionAnswer]>,
        seen: Option<&str>,
    ) -> Respond {
        let Some((server, conversation, track)) = self.target(pane) else {
            return Respond::NoRequest;
        };
        let call = match call_for(&track, action, text, answers) {
            Ok(call) => call,
            Err(e) => return Respond::Refused(e),
        };
        let open = track.dialog().and_then(|d| d.id);
        if action != "escape" && seen.is_some() && seen != open.as_deref() {
            return Respond::Stale;
        }
        let (method, body) = match call {
            Call::None => return Respond::NoRequest,
            Call::Cancel => (
                "CancelCascadeInvocation",
                json!({"cascadeId": conversation}),
            ),
            Call::Interact(interaction) => (
                "HandleCascadeUserInteraction",
                json!({"cascadeId": conversation, "interaction": interaction}),
            ),
        };
        let body = body.to_string();
        let mut request = server.request_head(method, "application/json", body.len());
        request.push_str(&body);
        let result = match exchange(&server.address(), request.as_bytes()).await {
            Ok((status, body)) => outcome(status, &body),
            Err(e) => Respond::Refused(e.to_string()),
        };
        if matches!(result, Respond::Done | Respond::Stale) && open.is_some() {
            // Over at once instead of with the next message, unless that came first
            if let Some(t) = self
                .lock()
                .trackers
                .get_mut(&server)
                .and_then(|t| t.get_mut(&conversation))
                && t.dialog().and_then(|d| d.id) == open
            {
                t.answered();
            }
            self.apply().await;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tmux_harness_core::model::SessionInfo;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    const CID: &str = "5a629d28-f346-47e3-ae22-4b0f391398c0";

    fn recorded(pred: impl Fn(&Value) -> bool) -> Value {
        include_str!("../../tmux-harness-core/tests/fixtures/agy/server-summaries-1.6.1.jsonl")
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .map(|m| {
                let summary = m["updates"].as_object().unwrap().values().next().unwrap();
                json!({"updates": {CID: summary}})
            })
            .find(pred)
            .unwrap()
    }

    fn asking(kind: &str) -> Value {
        recorded(|m| {
            m["updates"][CID]["waitingSteps"][0]["step"]["requestedInteraction"]
                .get(kind)
                .is_some()
        })
    }

    fn plain(status: &str) -> Value {
        json!({"updates": {CID: {"trajectoryId": "t", "status": format!("CASCADE_RUN_STATUS_{status}")}}})
    }

    fn track(message: &Value) -> Track {
        let mut t = Tracker::default();
        t.apply(message);
        t.get(CID).unwrap().clone()
    }

    #[test]
    fn actions_become_calls() {
        let ask = track(&asking("askQuestion"));
        let permission = track(&asking("permission"));
        let (running, idle) = (track(&plain("RUNNING")), track(&plain("IDLE")));
        let call = |t: &Track, a: &str| call_for(t, a, None, None);
        assert_eq!(call(&running, "escape"), Ok(Call::Cancel));
        assert_eq!(call(&idle, "escape"), Ok(Call::None));
        assert!(matches!(call(&ask, "escape"), Ok(Call::Interact(v))
            if v["askQuestion"]["responses"][0]["skipped"] == true));
        assert!(matches!(call(&permission, "escape"), Ok(Call::Interact(v))
            if v["permission"]["allow"] == false));
        assert!(call(&ask, "approve").is_err() && call(&ask, "option:1").is_err());
        assert!(matches!(
            call(&permission, "option:1"),
            Ok(Call::Interact(_))
        ));
        assert!(call(&permission, "option:7").is_err());
        for a in ["approve", "option:1", "background"] {
            assert_eq!(call(&running, a), Ok(Call::None), "{a}");
        }
        assert_eq!(
            call_for(&permission, "answers", None, Some(&[])),
            Ok(Call::None)
        );
    }

    #[test]
    fn a_request_that_is_over_is_stale() {
        let over = br#"{"code":"unknown","message":"input not registered for step 5"}"#;
        assert_eq!(outcome(500, over), Respond::Stale);
        assert_eq!(outcome(200, b"{}"), Respond::Done);
        assert_eq!(
            outcome(404, b"x"),
            Respond::Refused("agy's server answered 404".into())
        );
    }

    /// An account's calls: how often a reset was claimed. The first claim is done, but its
    /// answer gets lost; the same request again is refused.
    async fn account(claims: Arc<Mutex<Vec<Value>>>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let full: Value = serde_json::from_str(include_str!(
                "../../tmux-harness-core/tests/fixtures/agy/quota-banked-resets-1.6.4.json"
            ))
            .unwrap();
            loop {
                let (mut call, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = call.read(&mut buf).await.unwrap();
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let mut answer = full.clone();
                let mut status = "200 OK";
                if text.contains("/ClaimBankedQuotaReset ") {
                    let body = text.split("\r\n\r\n").nth(1).unwrap();
                    let mut claims = claims.lock().unwrap();
                    claims.push(serde_json::from_str(body).unwrap());
                    if claims.len() == 1 {
                        continue;
                    }
                    status = "400 Bad Request";
                    answer = json!({"code": "failed_precondition", "message": "already claimed"});
                } else if !claims.lock().unwrap().is_empty() {
                    answer["response"]["bankedResets"][1]["remainingCount"] = json!(1);
                }
                let body = answer.to_string();
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                call.write_all((head + &body).as_bytes()).await.unwrap();
            }
        });
        let text =
            format!(r#"{{"protocolVersion":1,"pid":1,"port":{port},"csrfToken":"made-up"}}"#);
        Server::parse(&text).unwrap()
    }

    #[tokio::test]
    async fn a_reset_is_claimed_once_and_only_as_it_was_shown() {
        let claims = Arc::new(Mutex::new(Vec::new()));
        let server = account(claims.clone()).await;
        let wanted = |id: &str, available| Wanted::new("agy-key", Some(id), available);
        let code = |r: Result<Used, SendError>| r.unwrap_err().code;
        let changed = use_reset_of(&server, &wanted("reset-5h", 2), false).await;
        assert_eq!(code(changed), "resets_changed");
        let gone = use_reset_of(&server, &wanted("reset-used", 3), false).await;
        assert_eq!(code(gone), "resets_changed");
        // Not allowed yet, with the agent's reason
        let early = use_reset_of(&server, &wanted("reset-week", 3), false).await;
        assert_eq!(code(early), "reset_refused");
        assert!(claims.lock().unwrap().is_empty());

        let lost = use_reset_of(&server, &wanted("reset-5h", 3), false).await;
        assert_eq!(code(lost), "outcome_unknown");
        let used = use_reset_of(&server, &wanted("reset-5h", 3), true)
            .await
            .unwrap();
        assert_eq!(used.outcome, Outcome::Reset);
        assert_eq!(used.resets.unwrap().available, 2);
        let sent = json!({"resetId": "reset-5h", "requestId": "agy-key"});
        assert_eq!(*claims.lock().unwrap(), [sent.clone(), sent]);
    }

    async fn until(what: &str, pred: impl Fn() -> bool) {
        let start = Instant::now();
        while !pred() {
            assert!(start.elapsed() < Duration::from_secs(10), "no {what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Streams what it is told to and records the calls; an empty message ends the stream.
    async fn fake() -> (u16, mpsc::UnboundedSender<Value>, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let seen = calls.clone();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf).await.unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            loop {
                tokio::select! {
                    message = rx.recv() => {
                        let Some(message) = message.filter(|m| !m.is_null()) else { return };
                        let body = envelope(message.to_string().as_bytes());
                        let mut chunk = format!("{:x}\r\n", body.len()).into_bytes();
                        chunk.extend(body);
                        chunk.extend(b"\r\n");
                        stream.write_all(&chunk).await.unwrap();
                    }
                    call = listener.accept() => {
                        let (mut call, _) = call.unwrap();
                        let n = call.read(&mut buf).await.unwrap();
                        seen.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).into());
                        call.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                            .await
                            .unwrap();
                    }
                }
            }
        });
        (port, tx, calls)
    }

    #[tokio::test]
    async fn follows_a_window_and_answers_through_the_server() {
        crate::followers::isolate_tmux();
        let (port, tx, calls) = fake().await;
        let hub = Arc::new(Hub::new());
        let session: SessionInfo = serde_json::from_value(json!({
            "id": format!("agy:{CID}"), "agent": "agy", "tmuxSession": "$1", "windowId": "@1",
            "windowIndex": 0, "windowName": "a", "paneId": "%77", "cwd": "/w",
            "transcriptPath": "/x/t.jsonl",
        }))
        .unwrap();
        hub.upsert_session(session);
        let server = Server::parse(&format!(
            r#"{{"protocolVersion":1,"pid":1,"port":{port},"csrfToken":"made-up"}}"#
        ))
        .unwrap();
        let backend = Arc::new(Backend::new(
            hub.clone(),
            Box::new(move |id| (id == CID).then(|| server.clone())),
        ));
        tokio::spawn(backend.clone().run());
        let state = |want: &'static str| {
            let hub = hub.clone();
            move || hub.find("%77").unwrap().state.as_deref() == Some(want)
        };

        tx.send(plain("RUNNING")).unwrap();
        until("work", state("working")).await;
        assert!(hub.is_backend("%77"));
        tx.send(asking("askQuestion")).unwrap();
        until("wait", state("waiting")).await;
        let id = hub.find("%77").unwrap().dialog.unwrap().id.unwrap();
        let given = [
            QuestionAnswer {
                question: 0,
                options: vec!["2".into()],
                text: None,
            },
            QuestionAnswer {
                question: 1,
                options: vec!["1".into()],
                text: None,
            },
        ];
        let answer = |seen: Option<String>| {
            let (b, given) = (backend.clone(), given.clone());
            async move {
                b.respond("%77", "answers", None, Some(&given), seen.as_deref())
                    .await
            }
        };
        assert_eq!(answer(Some("another".into())).await, Respond::Stale);
        assert!(calls.lock().unwrap().is_empty());
        assert_eq!(answer(Some(id)).await, Respond::Done);
        // Shown at once, before the stream says so
        assert!(hub.find("%77").unwrap().dialog.is_none());
        assert!(calls.lock().unwrap()[0].contains("/HandleCascadeUserInteraction "));
        until("work", state("working")).await;
        assert_eq!(
            backend.respond("%77", "escape", None, None, None).await,
            Respond::Done
        );
        assert!(calls.lock().unwrap()[1].contains("/CancelCascadeInvocation "));

        // A request the daemon cannot answer gives the pane back to the terminal
        let mut unknown = plain("RUNNING");
        unknown["updates"][CID]["waitingSteps"] =
            json!([{"stepIndex": 9, "step": {"requestedInteraction": {"deploy": {}}}}]);
        tx.send(unknown).unwrap();
        until("release", || !hub.is_backend("%77")).await;
        tx.send(plain("RUNNING")).unwrap();
        until("return", || hub.is_backend("%77")).await;
        until("work", state("working")).await;
        // The question for the folder is on the screen only
        let mut session = hub.find("%77").unwrap();
        session.dialog = tmux_harness_core::dialog::detect_dialog(include_str!(
            "../../tmux-harness-core/tests/fixtures/agy/trust-1.6.1.txt"
        ));
        assert!(session.dialog.is_some());
        hub.upsert_session(session.clone());
        until("ask", || !hub.is_backend("%77")).await;
        tx.send(plain("IDLE")).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(hub.find("%77").unwrap().dialog.is_some());
        // The answer is for the terminal
        assert_eq!(
            backend
                .respond("%77", "option:1", None, None, Some("screen-1"))
                .await,
            Respond::NoRequest
        );
        session.dialog = None;
        hub.upsert_session(session);
        until("answered", || {
            hub.is_backend("%77") && hub.find("%77").unwrap().state.as_deref() != Some("working")
        })
        .await;
        tx.send(plain("RUNNING")).unwrap();
        until("work", state("working")).await;
        // So does the end of the server
        tx.send(Value::Null).unwrap();
        until("release", || !hub.is_backend("%77")).await;
        until("forget", || hub.find("%77").unwrap().state.is_none()).await;
        assert_eq!(answer(None).await, Respond::NoRequest);
    }
}
