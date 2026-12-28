//! The Codex app-server backend: the daemon as a second client of the
//! app-server the Codex TUIs attach to.
//!
//! One WebSocket-over-Unix-socket connection per `CODEX_HOME` that has a Codex
//! pane in tmux and a control socket
//! (`$CODEX_HOME/app-server-control/app-server-control.sock`). The protocol is
//! [`ClientCore`]'s; this module owns the connections, reconnects with
//! backoff, and applies the effects: the pane's session id and rollout, its
//! state (through the registry's hook path), its approval dialog, and prompts
//! and answers routed to the thread instead of the keys.
//!
//! Without a socket (embedded TUIs, `daemon_auto_start = false`, older Codex)
//! nothing happens: the rollout tailing and the keys keep working. Every
//! entry point that routes input returns `None` when the backend does not
//! take it, and the caller falls back to the keys.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

use tmux_harness_core::activity::FailedTurn;
use tmux_harness_core::codex_appserver::{
    ClientCore, Effect, PaneCand, Plan, codex_home_of_pane, codex_thread_of_pane, hook_for_prompt,
    hook_for_status, socket_path,
};
use tmux_harness_core::facts::{codex_input_text, codex_usage};
use tmux_harness_core::mode::PermissionMode;
use tmux_harness_core::model::QuestionAnswer;
use tmux_harness_core::resets::{Outcome, Resets};
use tmux_harness_core::send::SendError;
use tmux_harness_core::state::summarize;

use crate::hub::{Hub, HubEvent};
use crate::model::AgentKind;
use crate::overlay::Binding;
use crate::resets::{Used, Wanted};
use crate::sending::{ApiFailure, QueueError};
use crate::tmux;

static BACKEND: OnceLock<Arc<Backend>> = OnceLock::new();

/// How long a request to the app-server may take.
const RPC_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a known `CODEX_HOME` of a pane is trusted.
const HOME_TTL: Duration = Duration::from_secs(60);
const NO_HOME_TTL: Duration = Duration::from_secs(10);

/// Starts the backend, or its manager again after that ended. Call it from
/// within the runtime.
pub fn spawn(hub: Arc<Hub>) -> tokio::task::JoinHandle<()> {
    let backend = BACKEND.get_or_init(|| {
        Arc::new(Backend {
            hub,
            inner: Mutex::new(Inner::default()),
            homes: Mutex::new(HashMap::new()),
        })
    });
    tokio::spawn(manage(backend.clone()))
}

/// Answers the open approval of the pane's Codex thread (`approve`, `deny`,
/// `escape` (cancel), `option:N`) or interrupts its turn (`interrupt`). `None` when the pane has
/// no attached thread or the action is for the TUI (send the keys).
pub async fn respond(
    pane_id: &str,
    action: &str,
    seen: Option<&str>,
) -> Option<Result<(), AnswerError>> {
    let backend = BACKEND.get()?;
    if action == "interrupt" {
        return backend
            .rpc(pane_id, false, |core| core.interrupt(pane_id))
            .await
            .map(|r| r.map_err(|e| AnswerError::Refused(e.to_string())));
    }
    // Codex has no call that moves a running command to the background; its
    // background terminals are listed, not started from here
    if action == "background" {
        return backend.with_slot(pane_id, |_, _| ()).map(|()| {
            Err(AnswerError::Refused(
                "Codex cannot move a running command to the background".into(),
            ))
        });
    }
    backend.with_slot(pane_id, |b, slot| {
        if is_stale(slot.core.dialog_id(pane_id), seen) {
            return Some(Err(AnswerError::Stale));
        }
        match slot.core.respond(pane_id, action) {
            Ok(Some(effects)) => {
                b.apply(slot, effects);
                Some(Ok(()))
            }
            Ok(None) => None,
            Err(e) => Some(Err(AnswerError::Refused(e))),
        }
    })?
}

/// Answers all questions of the open request of the pane's Codex thread
/// (`item/tool/requestUserInput`, an MCP elicitation form) with the
/// `answers` action. `None` when the pane has no attached thread or no such
/// request is open.
pub async fn respond_answers(
    pane_id: &str,
    answers: &[QuestionAnswer],
    seen: Option<&str>,
) -> Option<Result<(), AnswerError>> {
    let backend = BACKEND.get()?;
    backend.with_slot(pane_id, |b, slot| {
        if is_stale(slot.core.dialog_id(pane_id), seen) {
            return Some(Err(AnswerError::Stale));
        }
        match slot.core.respond_answers(pane_id, answers) {
            Ok(Some(effects)) => {
                b.apply(slot, effects);
                Some(Ok(()))
            }
            Ok(None) => None,
            Err(e) => Some(Err(AnswerError::Refused(e))),
        }
    })?
}

/// Sends a prompt to the pane's Codex thread: a new turn when it is idle,
/// steering when a turn runs. With `clear_first` the composer of the TUI is
/// emptied first, since the text is not typed into it. `None` when the pane
/// has no attached thread (send the keys).
pub async fn prompt(
    pane_id: &str,
    text: &str,
    clear_first: bool,
) -> Option<Result<(), ApiFailure>> {
    let backend = BACKEND.get()?;
    backend
        .rpc(pane_id, clear_first, |core| core.prompt(pane_id, text))
        .await
}

/// Hands the queued submissions of the pane's thread to the running turn (`only` that one):
/// taken out of the queue, then steered in; one the server refuses goes back. On an idle thread
/// the first one starts a turn. `None` when the pane has no attached thread.
pub async fn send_queued(pane_id: &str, only: Option<&str>) -> Option<Result<(), QueueError>> {
    let backend = BACKEND.get()?;
    let (items, running) = match backend.with_slot(pane_id, |_, slot| {
        let items = slot.core.queued_for_now(pane_id, only);
        (items, slot.core.turn_runs(pane_id))
    })? {
        (None, _) => return None,
        (Some(Err(why)), _) => return Some(Err(QueueError::Dialog(why))),
        (Some(Ok(items)), running) => (items, running),
    };
    if items.is_empty() {
        return Some(Err(QueueError::Nothing));
    }
    Some(backend.hand_over(pane_id, items, running).await)
}

/// Takes queued submissions of the pane's thread back to edit them (`only` that one): what they
/// say. `None` when the pane has no attached thread.
pub async fn take_queued(
    pane_id: &str,
    only: Option<&str>,
) -> Option<Result<Vec<String>, QueueError>> {
    let backend = BACKEND.get()?;
    let items =
        match backend.with_slot(pane_id, |_, slot| slot.core.queued_for_now(pane_id, only))?? {
            Ok(items) => items,
            Err(why) => return Some(Err(QueueError::Dialog(why))),
        };
    Some(backend.take_back(pane_id, items).await)
}

/// Uses a saved reset of the account's limits. `repeated`: the same key was sent before, and its
/// answer never came.
pub async fn use_reset(wanted: &Wanted, repeated: bool) -> Result<Used, SendError> {
    match BACKEND.get() {
        Some(backend) => backend.use_reset(wanted, repeated).await,
        None => Err(no_server()),
    }
}

fn no_server() -> SendError {
    SendError::before_write(
        "reset_refused",
        "no Codex app-server is connected; open a Codex conversation first",
    )
}

/// Switches the model of the pane's thread. `None` when the pane has no attached thread. A
/// server without `thread/settings/update` gets it with the next turn the app starts.
pub async fn set_model(pane_id: &str, model: &str) -> Option<Result<(), String>> {
    let backend = BACKEND.get()?;
    backend.with_slot(pane_id, |_, slot| {
        slot.core.bound_thread(pane_id).map(|_| ())
    })??;
    let done = backend
        .rpc(pane_id, false, |core| core.set_model(pane_id, model))
        .await;
    Some(done.unwrap_or(Ok(())).map_err(|e| e.to_string()))
}

/// Switches the reasoning effort of the pane's thread for the turns to come.
/// `None` when the pane has no attached thread or the server does not take it.
pub async fn set_effort(pane_id: &str, effort: &str) -> Option<Result<(), String>> {
    let backend = BACKEND.get()?;
    backend
        .rpc(pane_id, false, |core| core.set_effort(pane_id, effort))
        .await
        .map(|r| r.map_err(|e| e.to_string()))
}

/// Switches the approval policy, sandbox and collaboration mode of the pane's thread to what
/// `mode` stands for, from the next turn on. `None` when the pane has no attached thread or the
/// server refuses.
pub async fn set_mode(pane_id: &str, mode: PermissionMode) -> Option<Result<(), String>> {
    let backend = BACKEND.get()?;
    if backend.with_slot(pane_id, |_, slot| slot.core.mode(pane_id))? == Some(mode) {
        return Some(Ok(()));
    }
    backend
        .rpc(pane_id, false, |core| core.set_mode(pane_id, mode))
        .await
        .map(|r| r.map_err(|e| e.to_string()))
}

/// Makes the shared app-server of `home` let go of a thread that no terminal
/// shows any more. It keeps one loaded and locked for a while, and would go on
/// from what it has in memory should the conversation come back from another
/// host. Archiving unloads it at once; the rollout is put back right after.
pub async fn release(home: &Path, thread: &str) -> Result<(), String> {
    let sock = socket_path(home);
    if !sock.exists() {
        return Ok(());
    }
    let work = async {
        let stream = UnixStream::connect(&sock)
            .await
            .map_err(|e| e.to_string())?;
        let (mut ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
            .await
            .map_err(|e| e.to_string())?;
        let client = serde_json::json!({"clientInfo":
            {"name": "tmux-harness", "version": env!("CARGO_PKG_VERSION")}});
        let thread = serde_json::json!({ "threadId": thread });
        let calls = [
            ("initialize", client),
            ("thread/archive", thread.clone()),
            ("thread/unarchive", thread),
        ];
        for (id, (method, params)) in calls.into_iter().enumerate() {
            let request = serde_json::json!({"id": id, "method": method, "params": params});
            ws.send(Message::text(request.to_string()))
                .await
                .map_err(|e| e.to_string())?;
            loop {
                let Some(message) = ws.next().await else {
                    return Err(format!("no answer to {method}"));
                };
                let Message::Text(text) = message.map_err(|e| e.to_string())? else {
                    continue;
                };
                let answer: Value = serde_json::from_str(&text).unwrap_or_default();
                // (Requests of the server have a method, and ids of their own)
                if answer.get("method").is_some() || answer["id"] != id {
                    continue;
                }
                if let Some(error) = answer.get("error") {
                    return Err(format!("{method}: {}", error["message"]));
                }
                break;
            }
            if id == 0 {
                let ready = serde_json::json!({"method": "initialized"});
                ws.send(Message::text(ready.to_string()))
                    .await
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    };
    tokio::time::timeout(RPC_TIMEOUT, work)
        .await
        .unwrap_or_else(|_| Err("no answer".into()))
}

/// Why an answer did not reach the thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnswerError {
    /// It is for another dialog than the open one.
    Stale,
    Refused(String),
}

/// Whether an answer to the dialog `seen` is not one to the `open` request.
fn is_stale(open: Option<&str>, seen: Option<&str>) -> bool {
    seen.is_some() && open.is_some() && open != seen
}

/// The methods of the app-servers this daemon does not know.
/// Names come from the server: no more than these are kept.
const MOST_UNKNOWN: usize = 64;
static UNKNOWN_METHODS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// How many panes a connected app-server tells about.
pub fn attached() -> usize {
    BACKEND.get().map_or(0, |b| {
        let inner = lock(&b.inner);
        let connected = inner.clients.values().filter(|slot| slot.tx.is_some());
        connected.map(|slot| slot.panes.len()).sum()
    })
}

pub fn unknown_methods() -> Vec<String> {
    lock(&UNKNOWN_METHODS).iter().cloned().collect()
}

fn note_unknown(core: &mut ClientCore) {
    for method in std::mem::take(&mut core.unknown_methods) {
        let mut known = lock(&UNKNOWN_METHODS);
        if known.len() < MOST_UNKNOWN && known.insert(method.clone()) {
            tracing::warn!(%method, "the Codex app-server sent something this daemon does not know");
        }
    }
}

// ---------------------------------------------------------------------------

struct Backend {
    hub: Arc<Hub>,
    inner: Mutex<Inner>,
    /// Pane to its `CODEX_HOME`'s socket, as of when.
    homes: Mutex<HashMap<String, (Option<PathBuf>, Instant)>>,
}

#[derive(Default)]
struct Inner {
    clients: HashMap<PathBuf, Slot>,
    /// The socket each Codex pane of the last pass uses.
    pane_sock: HashMap<String, PathBuf>,
    /// Bound panes whose connection is gone, and since when.
    lost: HashMap<String, Instant>,
}

/// How long a pane keeps its thread without a connection (an app-server that restarts comes
/// back sooner). After that hooks of another thread count again.
const KEEP_BINDING: Duration = Duration::from_secs(30);

/// One app-server socket.
struct Slot {
    core: ClientCore,
    panes: Vec<PaneCand>,
    /// Frames for the connection's writer; `None` while not connected.
    tx: Option<mpsc::UnboundedSender<String>>,
    running: bool,
    retry_at: Instant,
    backoff: Duration,
    waiters: HashMap<u64, oneshot::Sender<Result<Value, String>>>,
}

impl Slot {
    fn new() -> Self {
        Self {
            core: ClientCore::new(),
            panes: Vec::new(),
            tx: None,
            running: false,
            retry_at: Instant::now(),
            backoff: Duration::from_secs(1),
            waiters: HashMap::new(),
        }
    }
}

/// The local UTC offset for the clock time of a limit's reset; asked of `date`
/// at most every ten minutes.
/// A turn ended with an error, says the rollout: no hook does (see `Activity::failed_turn`).
/// The session stops working, and a usage limit holds for every Codex session.
pub fn turn_failed(hub: &Hub, pane_id: &str, turn: &FailedTurn) {
    let Some(session) = hub.find(pane_id) else {
        return;
    };
    // A later turn may be running already
    if matches!(session.state.as_deref(), Some("working" | "waiting"))
        && session.since.is_none_or(|since| since <= turn.at)
    {
        hub.publish(HubEvent::Hook {
            pane_id: pane_id.to_string(),
            event: serde_json::json!({
                "hook_event_name": "StopFailure",
                "origin": "codex-rollout",
            }),
        });
    }
    if !turn.usage_limit {
        return;
    }
    let resets_at = turn.resets_at(utc_offset().unwrap_or(0));
    // Read again after a restart: an old one is over. Without a time, the longest short window
    if resets_at.unwrap_or(turn.at + 5 * 3600) > unix_now() {
        hub.set_agent_limit(
            tmux_harness_core::model::AgentKind::Codex,
            Some(tmux_harness_core::model::LimitInfo {
                since: turn.at,
                detail: Some(turn.text.clone()),
                auto_resume: None,
                resets_at,
            }),
        );
    }
}

fn utc_offset() -> Option<i64> {
    static CACHE: Mutex<Option<(Instant, Option<i64>)>> = Mutex::new(None);
    let mut cache = lock(&CACHE);
    if let Some((at, offset)) = *cache
        && at.elapsed() < Duration::from_secs(600)
    {
        return offset;
    }
    let offset = crate::usage_pace::local_offset(crate::usage_pace::now_epoch());
    *cache = Some((Instant::now(), offset));
    offset
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A request in flight, or the reason there is none.
enum Prepared {
    Fallback,
    Refuse(String),
    Rpc {
        id: u64,
        frame: Value,
        reply: oneshot::Receiver<Result<Value, String>>,
    },
}

impl Backend {
    /// Runs `f` on the connected slot of the pane's socket.
    fn with_slot<R>(&self, pane: &str, f: impl FnOnce(&Backend, &mut Slot) -> R) -> Option<R> {
        let mut inner = lock(&self.inner);
        let sock = inner.pane_sock.get(pane)?.clone();
        let slot = inner.clients.get_mut(&sock)?;
        slot.tx.as_ref()?;
        slot.core.now = unix_now();
        Some(f(self, slot))
    }

    /// One pane of each connected app-server.
    fn account_panes(&self) -> Vec<String> {
        let inner = lock(&self.inner);
        let connected = |sock: &PathBuf| inner.clients.get(sock).is_some_and(|s| s.tx.is_some());
        let mut each: HashMap<&PathBuf, &String> = HashMap::new();
        for (pane, sock) in inner.pane_sock.iter().filter(|(_, s)| connected(s)) {
            each.entry(sock).or_insert(pane);
        }
        each.into_values().cloned().collect()
    }

    /// A request about the account, through the app-server of `pane`.
    async fn account_ask(
        &self,
        pane: &str,
        plan: impl FnOnce(&mut ClientCore) -> Plan,
    ) -> Result<Value, ApiFailure> {
        match self.ask(pane, false, plan).await {
            Some(Ok(answer)) => answer.map_err(ApiFailure::Refused),
            Some(Err(e)) => Err(e),
            None => Err(ApiFailure::Refused(
                "the Codex app-server is not connected".into(),
            )),
        }
    }

    async fn read_resets(&self, pane: &str) -> Result<Option<Resets>, ApiFailure> {
        let answer = self.account_ask(pane, ClientCore::read_limits).await?;
        self.with_slot(pane, |b, slot| {
            let effects = slot.core.limits_read(&answer);
            b.apply(slot, effects);
        });
        let credits = &answer["rateLimitResetCredits"];
        Ok(tmux_harness_core::resets::codex(credits))
    }

    async fn use_reset(&self, wanted: &Wanted, repeated: bool) -> Result<Used, SendError> {
        let panes = self.account_panes();
        let pane = match panes.as_slice() {
            [] => return Err(no_server()),
            [pane] => pane,
            // Each may be signed in to another account
            _ => {
                return Err(SendError::before_write(
                    "reset_refused",
                    "Codex runs with several homes here; use the reset in its terminal",
                ));
            }
        };
        if !repeated {
            let now = self.read_resets(pane).await;
            let now = now.map_err(|e| SendError::before_write("reset_refused", e.to_string()))?;
            wanted.check(now.as_ref())?;
        }
        wanted.begin();
        let plan = |core: &mut ClientCore| core.use_reset(wanted.id.as_deref(), &wanted.key);
        let answer = self.account_ask(pane, plan).await;
        let answer = answer.map_err(|e| wanted.failed(e))?;
        let Some(outcome) = tmux_harness_core::resets::codex_outcome(&answer) else {
            let why = "Codex gave an answer that is not known";
            return Err(wanted.failed(ApiFailure::Unknown(why.into())));
        };
        if outcome == Outcome::Reset {
            self.hub.set_agent_limit(AgentKind::Codex, None);
        }
        Ok(wanted.end(outcome, self.read_resets(pane).await.ok().flatten()))
    }

    /// Plans a request for the pane, and sends it: `None` to fall back to
    /// the keys, also when the server refuses it.
    async fn rpc(
        &self,
        pane: &str,
        clear_composer: bool,
        plan: impl FnOnce(&mut ClientCore) -> Plan,
    ) -> Option<Result<(), ApiFailure>> {
        match self.ask(pane, clear_composer, plan).await? {
            Ok(Ok(_)) => Some(Ok(())),
            Ok(Err(why)) => {
                tracing::debug!(pane, %why, "codex app-server refused the request");
                None
            }
            Err(e) => Some(Err(e)),
        }
    }

    /// The server's answer to a planned request: its result or why it refused. `None` to fall
    /// back to the keys.
    async fn ask(
        &self,
        pane: &str,
        clear_composer: bool,
        plan: impl FnOnce(&mut ClientCore) -> Plan,
    ) -> Option<Result<Result<Value, String>, ApiFailure>> {
        let prepared = self.with_slot(pane, |_, slot| match plan(&mut slot.core) {
            Plan::Fallback => Prepared::Fallback,
            Plan::Refuse(why) => Prepared::Refuse(why),
            Plan::Rpc(id, frame) => {
                let (tx, reply) = oneshot::channel();
                slot.waiters.insert(id, tx);
                Prepared::Rpc { id, frame, reply }
            }
        })?;
        let (id, frame, reply) = match prepared {
            Prepared::Fallback => return None,
            Prepared::Refuse(why) => return Some(Err(ApiFailure::Refused(why))),
            Prepared::Rpc { id, frame, reply } => (id, frame, reply),
        };
        if clear_composer {
            let pane = pane.to_string();
            let _ = tokio::task::spawn_blocking(move || {
                tmux::send_text_opts(&pane, AgentKind::Codex, "", false, true)
            })
            .await;
        }
        let sent = self.with_slot(pane, |_, slot| {
            slot.tx
                .as_ref()
                .is_some_and(|tx| tx.send(frame.to_string()).is_ok())
        });
        if sent != Some(true) {
            self.forget(pane, id);
            return None;
        }
        match tokio::time::timeout(RPC_TIMEOUT, reply).await {
            Ok(Ok(answer)) => Some(Ok(answer)),
            // The connection went away after the frame was sent: typing the prompt too could
            // send it twice
            Ok(Err(_)) => Some(Err(ApiFailure::Unknown(
                "the connection to the Codex app-server was lost".into(),
            ))),
            Err(_) => {
                self.forget(pane, id);
                Some(Err(ApiFailure::Unknown(
                    "the Codex app-server did not answer".into(),
                )))
            }
        }
    }

    /// One request that has to work, for [`send_queued`].
    async fn need(
        &self,
        pane: &str,
        plan: impl FnOnce(&mut ClientCore) -> Plan,
    ) -> Result<Value, QueueError> {
        match self.ask(pane, false, plan).await {
            Some(Ok(Ok(v))) => Ok(v),
            Some(Ok(Err(why))) => Err(QueueError::Api(ApiFailure::Refused(why))),
            Some(Err(e)) => Err(QueueError::Api(e)),
            None => Err(QueueError::Api(ApiFailure::Refused(
                "the Codex app-server is not connected".into(),
            ))),
        }
    }

    async fn take_back(
        &self,
        pane: &str,
        items: Vec<(String, Value)>,
    ) -> Result<Vec<String>, QueueError> {
        let mut texts = Vec::new();
        for (submission, input) in items {
            // More than text would be lost
            let Some(text) = codex_input_text(&input) else {
                continue;
            };
            match self
                .need(pane, |core| core.delete_queued(pane, &submission))
                .await
            {
                // The agent took it in the meantime
                Ok(deleted) if deleted["deleted"] == false => {}
                Ok(_) => texts.push(text),
                Err(e) if texts.is_empty() => return Err(e),
                // Those before are out of the queue: they have to get back to the user
                Err(e) => {
                    tracing::warn!(pane, error = ?e, "only some queued prompts were taken back");
                    break;
                }
            }
        }
        if texts.is_empty() {
            return Err(QueueError::Nothing);
        }
        Ok(texts)
    }

    async fn hand_over(
        &self,
        pane: &str,
        items: Vec<(String, Value)>,
        running: bool,
    ) -> Result<(), QueueError> {
        for (submission, input) in items {
            if !running {
                self.need(pane, |core| core.start_queued(pane, &submission))
                    .await?;
                // The rest follows that turn
                return Ok(());
            }
            let deleted = self
                .need(pane, |core| core.delete_queued(pane, &submission))
                .await?;
            // The agent took it in the meantime
            if deleted["deleted"] == false {
                continue;
            }
            if let Err(e) = self.need(pane, |core| core.steer_input(pane, &input)).await {
                if matches!(e, QueueError::Api(ApiFailure::Refused(_))) {
                    self.need(pane, |core| core.requeue(pane, &submission, &input))
                        .await?;
                }
                return Err(e);
            }
        }
        Ok(())
    }

    fn forget(&self, pane: &str, id: u64) {
        self.with_slot(pane, |_, slot| slot.waiters.remove(&id));
    }

    // -- the effects ---------------------------------------------------------

    fn apply(&self, slot: &mut Slot, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Send(frame) => {
                    if let Some(tx) = &slot.tx {
                        let _ = tx.send(frame.to_string());
                    }
                }
                Effect::Reply { id, result } => {
                    if let Some(waiter) = slot.waiters.remove(&id) {
                        let _ = waiter.send(result.map_err(|e| e.message));
                    }
                }
                Effect::Bind {
                    pane_id,
                    thread_id,
                    path,
                } => {
                    let binding = Binding {
                        agent: AgentKind::Codex,
                        session_id: thread_id,
                        transcript_path: path,
                    };
                    if self.hub.overlay.bind(&pane_id, binding) {
                        self.refresh(&pane_id, false);
                    }
                }
                Effect::Unbind { pane_id } => self.unbind(&pane_id),
                Effect::Status {
                    pane_id,
                    status,
                    initial,
                } => {
                    let Some(binding) = self.hub.overlay.binding(&pane_id) else {
                        continue;
                    };
                    let current = self.hub.find(&pane_id).and_then(|s| s.state);
                    if let Some(event) =
                        hook_for_status(&status, current.as_deref(), initial, &binding.session_id)
                    {
                        self.hub.publish(HubEvent::Hook { pane_id, event });
                    }
                }
                Effect::Prompt { pane_id, text } => {
                    let Some(binding) = self.hub.overlay.binding(&pane_id) else {
                        continue;
                    };
                    let known = self.hub.find(&pane_id).is_some_and(|s| {
                        s.state.as_deref() == Some("working")
                            && s.prompt.as_deref() == Some(summarize(&text, 160).as_str())
                    });
                    if !known {
                        self.hub.publish(HubEvent::Hook {
                            pane_id,
                            event: hook_for_prompt(&text, &binding.session_id),
                        });
                    }
                }
                Effect::Compaction { pane_id, on } => {
                    let Some(binding) = self.hub.overlay.binding(&pane_id) else {
                        continue;
                    };
                    self.hub.publish(HubEvent::Hook {
                        pane_id,
                        event: serde_json::json!({
                            "hook_event_name": if on { "PreCompact" } else { "PostCompact" },
                            "session_id": binding.session_id,
                            "origin": "codex-app-server",
                        }),
                    });
                }
                Effect::Dialog { pane_id, dialog } => {
                    self.hub.overlay.set_dialog(&pane_id, dialog);
                    self.refresh(&pane_id, true);
                }
                Effect::Facts { pane_id, facts } => {
                    self.hub.set_pane_facts(&pane_id, *facts);
                }
                Effect::RateLimits { snapshot } => {
                    // A window at 100 % is the usage limit: `live.limitHit` of every Codex session.
                    // A snapshot without windows does not end the one a failed turn told
                    let codex = tmux_harness_core::model::AgentKind::Codex;
                    let limit = tmux_harness_core::facts::codex_limit(&snapshot, unix_now());
                    let told = self
                        .hub
                        .agent_limit(codex)
                        .is_some_and(|l| l.detail.is_some());
                    if limit.is_some() || !told {
                        self.hub.set_agent_limit(codex, limit);
                    }
                    if let Some(usage) = codex_usage(&snapshot, utc_offset()) {
                        crate::server::push_usage(usage);
                    }
                }
                Effect::ResetCredits { credits } => {
                    let resets = tmux_harness_core::resets::codex(&credits);
                    crate::resets::note(crate::resets::CODEX, resets);
                }
            }
        }
    }

    fn unbind(&self, pane_id: &str) {
        self.hub.overlay.unbind(pane_id);
        self.hub.set_pane_facts(pane_id, Default::default());
        self.refresh(pane_id, true);
        // Back to what the process tree says
        self.hub.request_rescan();
    }

    /// Unbinds the panes that no connection serves for longer than `keep`.
    fn unbind_lost(&self, inner: &mut Inner, keep: Duration) {
        let mut bound = self.hub.overlay.bound(AgentKind::Codex);
        bound.retain(|pane| {
            !inner
                .clients
                .values()
                .any(|slot| slot.tx.is_some() && slot.panes.iter().any(|p| p.pane_id == *pane))
        });
        inner.lost.retain(|pane, _| bound.contains(pane));
        for pane in bound {
            let since = *inner.lost.entry(pane.clone()).or_insert_with(Instant::now);
            if since.elapsed() >= keep {
                inner.lost.remove(&pane);
                self.unbind(&pane);
            }
        }
    }

    /// Publishes the pane's session again with what the overlay says now.
    fn refresh(&self, pane_id: &str, dialog: bool) {
        let Some(session) = self.hub.find(pane_id) else {
            return;
        };
        let mut next = self.hub.overlay.apply(session);
        if dialog {
            next.dialog = self.hub.overlay.dialog(pane_id);
        }
        self.hub.upsert_session(next);
    }

    // -- the connections -----------------------------------------------------

    /// The control socket of the pane's Codex, if it can be told.
    fn socket_of(&self, pane_id: &str) -> Option<PathBuf> {
        if let Some((sock, at)) = lock(&self.homes).get(pane_id) {
            let ttl = if sock.is_some() {
                HOME_TTL
            } else {
                NO_HOME_TTL
            };
            if at.elapsed() < ttl {
                return sock.clone();
            }
        }
        let Ok(rows) = tmux::list_pane_rows(Some(pane_id)) else {
            // Unknown, not "none": the last answer stays, the next call asks again
            return lock(&self.homes).get(pane_id).and_then(|(s, _)| s.clone());
        };
        let sock = rows
            .first()
            .map(|r| r.pane_pid)
            .and_then(codex_home_of_pane)
            .map(|home| socket_path(&home));
        lock(&self.homes).insert(pane_id.to_string(), (sock.clone(), Instant::now()));
        sock
    }

    /// Looks at the Codex panes: the sockets they use, connections to start
    /// and to drop, the panes each connection serves. Blocking.
    fn pass(self: &Arc<Self>) {
        let sessions: Vec<_> = self
            .hub
            .sessions()
            .into_iter()
            .filter(|s| s.agent == AgentKind::Codex)
            .collect();
        // The pane processes, for the rollout each Codex has open
        let pane_pids: HashMap<String, u32> = if sessions.is_empty() {
            HashMap::new()
        } else {
            let Ok(rows) = tmux::list_pane_rows(None) else {
                // Nothing is known about the panes: the connections stay
                return;
            };
            rows.into_iter().map(|r| (r.pane_id, r.pane_pid)).collect()
        };
        let mut by_sock: HashMap<PathBuf, Vec<PaneCand>> = HashMap::new();
        let mut pane_sock = HashMap::new();
        for s in &sessions {
            if let Some(sock) = self.socket_of(&s.pane_id) {
                pane_sock.insert(s.pane_id.clone(), sock.clone());
                let thread = pane_pids
                    .get(&s.pane_id)
                    .and_then(|pid| codex_thread_of_pane(*pid));
                by_sock.entry(sock).or_default().push(PaneCand {
                    pane_id: s.pane_id.clone(),
                    cwd: s.cwd.clone(),
                    thread,
                });
            }
        }
        lock(&self.homes).retain(|pane, _| sessions.iter().any(|s| s.pane_id == *pane));

        let mut inner = lock(&self.inner);
        inner.pane_sock = pane_sock;
        for (sock, panes) in &by_sock {
            let slot = inner.clients.entry(sock.clone()).or_insert_with(Slot::new);
            slot.panes = panes.clone();
            if slot.tx.is_some() {
                slot.core.now = unix_now();
                let effects = slot.core.set_panes(panes.clone());
                self.apply(slot, effects);
            } else if !slot.running && Instant::now() >= slot.retry_at && socket_exists(sock) {
                slot.running = true;
                tokio::spawn(run_client(self.clone(), sock.clone()));
            }
        }
        for (sock, slot) in inner.clients.iter_mut() {
            if !by_sock.contains_key(sock) {
                slot.panes.clear();
                // Dropping the sender ends the connection
                slot.tx = None;
            }
        }
        inner
            .clients
            .retain(|_, slot| slot.running || !slot.panes.is_empty());
        self.unbind_lost(&mut inner, KEEP_BINDING);
    }
}

fn socket_exists(path: &Path) -> bool {
    std::fs::metadata(path).is_ok()
}

/// Runs a pass shortly after a Codex session changes, and every 5 s. Nothing
/// wakes it in between: one timer, set to the next thing due.
async fn manage(backend: Arc<Backend>) {
    use tokio::time::Instant as At;
    const DEBOUNCE: Duration = Duration::from_millis(500);
    const EVERY: Duration = Duration::from_secs(5);
    let mut events = backend.hub.subscribe();
    let mut dirty_at = Some(At::now());
    let mut periodic = At::now() + EVERY;
    loop {
        let deadline = dirty_at.map_or(periodic, |d| d.min(periodic));
        tokio::select! {
            event = events.recv() => match event {
                Ok(HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session })
                    if session.agent == AgentKind::Codex => {
                    dirty_at.get_or_insert(At::now() + DEBOUNCE);
                }
                Ok(HubEvent::SessionRemoved { id, .. }) if id.starts_with("codex:") => {
                    dirty_at.get_or_insert(At::now() + DEBOUNCE);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    dirty_at.get_or_insert(At::now() + DEBOUNCE);
                }
                Err(broadcast::error::RecvError::Closed) => return,
                Ok(_) => {}
            },
            _ = tokio::time::sleep_until(deadline) => {
                dirty_at = None;
                periodic = At::now() + EVERY;
                let worker = backend.clone();
                let result = tokio::task::spawn_blocking(move || worker.pass()).await;
                backend.hub.note_pass_result("codex", result);
            }
        }
    }
}

/// One connection's life: connect, serve, and note the backoff.
async fn run_client(backend: Arc<Backend>, sock: PathBuf) {
    let started = Instant::now();
    let (me, to) = (backend.clone(), sock.clone());
    let served = crate::supervise::contained(async move { serve(&me, &to).await }).await;
    match &served {
        Ok(Ok(())) => tracing::debug!(sock = %sock.display(), "codex app-server connection closed"),
        Ok(Err(e)) => {
            tracing::debug!(sock = %sock.display(), error = %e, "codex app-server connection failed")
        }
        // Counted below; it is opened again like a lost one
        Err(_) => {}
    }
    backend
        .hub
        .note_pass_result("codex.connection", served.map(|_| ()));
    let mut inner = lock(&backend.inner);
    if let Some(slot) = inner.clients.get_mut(&sock) {
        slot.running = false;
        // Left by a connection that panicked; without it a new one is opened
        slot.tx = None;
        slot.backoff = if started.elapsed() > Duration::from_secs(30) {
            Duration::from_secs(1)
        } else {
            (slot.backoff * 2).min(Duration::from_secs(60))
        };
        slot.retry_at = Instant::now() + slot.backoff;
    }
}

async fn serve(backend: &Arc<Backend>, sock: &Path) -> Result<(), String> {
    let stream = UnixStream::connect(sock).await.map_err(|e| e.to_string())?;
    let (ws, _) = tokio_tungstenite::client_async("ws://localhost/", stream)
        .await
        .map_err(|e| e.to_string())?;
    let (mut sink, mut source) = ws.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    {
        let mut inner = lock(&backend.inner);
        let Some(slot) = inner.clients.get_mut(sock) else {
            return Ok(());
        };
        slot.core = ClientCore::new();
        slot.core.now = unix_now();
        slot.tx = Some(tx);
        let panes = slot.panes.clone();
        let mut effects = slot.core.start();
        effects.extend(slot.core.set_panes(panes));
        backend.apply(slot, effects);
        tracing::info!(sock = %sock.display(), "attached to the codex app-server");
    }

    let mut ping = tokio::time::interval(Duration::from_secs(15));
    let result = loop {
        tokio::select! {
            msg = source.next() => match msg {
                Some(Ok(Message::Text(text))) => {
                    let mut inner = lock(&backend.inner);
                    if let Some(slot) = inner.clients.get_mut(sock) {
                        slot.core.now = unix_now();
                        let effects = slot.core.on_frame(text.as_str());
                        note_unknown(&mut slot.core);
                        backend.apply(slot, effects);
                    }
                }
                Some(Ok(Message::Close(_))) | None => break Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => break Err(e.to_string()),
            },
            out = rx.recv() => match out {
                Some(text) => {
                    if let Err(e) = sink.send(Message::text(text)).await {
                        break Err(e.to_string());
                    }
                }
                // The pass dropped the connection: no pane needs it
                None => break Ok(()),
            },
            _ = ping.tick() => {
                if let Err(e) = sink.send(Message::Ping(Default::default())).await {
                    break Err(e.to_string());
                }
            }
        }
    };

    let mut inner = lock(&backend.inner);
    if let Some(slot) = inner.clients.get_mut(sock) {
        slot.tx = None;
        let effects = slot.core.disconnected();
        backend.apply(slot, effects);
        // Dropping the senders tells the callers waiting for an answer
        slot.waiters.clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionInfo;
    use serde_json::json;
    use tokio::net::UnixListener;

    fn codex_session(pane: &str, cwd: &str) -> SessionInfo {
        SessionInfo {
            id: format!("codex:pane-{}", pane.trim_start_matches('%')),
            agent: AgentKind::Codex,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: pane.into(),
            cwd: cwd.into(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: String::new(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
            dialog: None,
            model: None,
            tasks: Vec::new(),
            artifacts: Vec::new(),
            look: Default::default(),
            live: Default::default(),
            panels: Vec::new(),
            process: None,
        }
    }

    /// A fake app-server: one thread `t1` that asks for an approval once it
    /// is resumed. Everything the client sends goes to `seen`.
    async fn fake_server(listener: UnixListener, seen: mpsc::UnboundedSender<Value>) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        // More requests, one after each answer, once a turn starts
        let mut later: std::collections::VecDeque<Value> = [
            json!({"method": "item/tool/requestUserInput", "id": 6, "params": {
                "threadId": "t1", "turnId": "u2", "itemId": "i2", "isBlocking": true,
                "questions": [{"id": "q", "header": "Pick", "question": "Which?",
                    "options": [{"label": "A", "description": "first"}, {"label": "B", "description": "second"}]}]}}),
            json!({"method": "item/fileChange/requestApproval", "id": 7, "params": {
                "threadId": "t1", "turnId": "u2", "itemId": "i3", "reason": "write elsewhere"}}),
            json!({"method": "item/permissions/requestApproval", "id": 8, "params": {
                "threadId": "t1", "turnId": "u2", "itemId": "i4", "cwd": "/home/user/p",
                "permissions": {"network": {"enabled": true}}}}),
            json!({"method": "mcpServer/elicitation/request", "id": 9, "params": {
                "serverName": "deploy", "threadId": "t1", "mode": "form", "message": "Deploy?",
                "requestedSchema": {"type": "object", "required": ["env"], "properties": {
                    "env": {"type": "string", "enum": ["dev", "prod"]}, "dry": {"type": "boolean"}}}}}),
            json!({"method": "mcpServer/elicitation/request", "id": 10, "params": {
                "serverName": "deploy", "threadId": "t1", "mode": "url", "message": "Sign in",
                "elicitationId": "e1", "url": "https://example.com/auth"}}),
        ]
        .into();
        let thread = |path: Value| {
            json!({"id": "t1", "cwd": "/home/user/p", "path": path, "ephemeral": false,
                   "parentThreadId": null, "status": {"type": "idle"}})
        };
        while let Some(Ok(msg)) = ws.next().await {
            let Message::Text(text) = msg else { continue };
            let frame: Value = serde_json::from_str(text.as_str()).unwrap();
            let _ = seen.send(frame.clone());
            let id = frame.get("id").cloned();
            let reply =
                |result: Value| Message::text(json!({"id": id, "result": result}).to_string());
            match frame.get("method").and_then(Value::as_str) {
                Some("initialize") => ws
                    .send(reply(json!({"codexHome": "/home/user/.codex"})))
                    .await
                    .unwrap(),
                Some("thread/loaded/list") => ws
                    .send(reply(json!({"data": ["t1"], "nextCursor": null})))
                    .await
                    .unwrap(),
                Some("thread/read") => ws
                    .send(reply(json!({"thread": thread(json!(null))})))
                    .await
                    .unwrap(),
                Some("thread/resume") => {
                    ws.send(reply(json!({"thread": thread(json!("/home/user/.codex/sessions/rollout-t1.jsonl"))}))).await.unwrap();
                    for m in [
                        json!({"method": "thread/status/changed", "params": {"threadId": "t1", "status": {"type": "active", "activeFlags": ["waitingOnApproval"]}}}),
                        json!({"method": "item/commandExecution/requestApproval", "id": 5, "params": {
                            "kind": "command", "threadId": "t1", "turnId": "u1", "itemId": "i1",
                            "command": "touch a.txt", "cwd": "/home/user/p",
                            "availableDecisions": ["accept", "cancel"]}}),
                    ] {
                        ws.send(Message::text(m.to_string())).await.unwrap();
                    }
                }
                Some("turn/start") => {
                    ws.send(reply(json!({"turn": {"id": "u2"}}))).await.unwrap();
                    if let Some(next) = later.pop_front() {
                        ws.send(Message::text(next.to_string())).await.unwrap();
                    }
                }
                Some("turn/interrupt") => ws.send(reply(json!({}))).await.unwrap(),
                None if frame.get("result").is_some() && frame["id"] != 5 => {
                    let resolved = json!({"method": "serverRequest/resolved", "params": {"threadId": "t1", "requestId": frame["id"]}});
                    ws.send(Message::text(resolved.to_string())).await.unwrap();
                    if let Some(next) = later.pop_front() {
                        ws.send(Message::text(next.to_string())).await.unwrap();
                    }
                }
                None if frame.get("result").is_some() => {
                    for m in [
                        json!({"method": "serverRequest/resolved", "params": {"threadId": "t1", "requestId": 5}}),
                        json!({"method": "thread/status/changed", "params": {"threadId": "t1", "status": {"type": "idle"}}}),
                    ] {
                        ws.send(Message::text(m.to_string())).await.unwrap();
                    }
                }
                _ => {}
            }
        }
    }

    async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
        for _ in 0..200 {
            if let Some(v) = f() {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for {what}");
    }

    async fn next_result(seen: &mut mpsc::UnboundedReceiver<Value>) -> Value {
        loop {
            let f = seen.recv().await.unwrap();
            if f.get("result").is_some() {
                return f;
            }
        }
    }

    #[test]
    fn a_pane_without_a_connection_loses_its_thread() {
        let hub = Arc::new(Hub::new());
        hub.upsert_session(codex_session("%1", "/p"));
        let binding = Binding {
            agent: AgentKind::Codex,
            session_id: "t1".into(),
            transcript_path: None,
        };
        hub.overlay.bind("%1", binding);
        let backend = Backend {
            hub: hub.clone(),
            inner: Mutex::new(Inner::default()),
            homes: Mutex::new(HashMap::new()),
        };
        let mut inner = lock(&backend.inner);
        let mut slot = Slot::new();
        slot.panes = vec![PaneCand {
            pane_id: "%1".into(),
            cwd: "/p".into(),
            thread: None,
        }];
        slot.tx = Some(mpsc::unbounded_channel().0);
        inner.clients.insert("/sock".into(), slot);
        let other = json!({"hook_event_name": "Stop", "session_id": "t2"});
        // Connected: kept, whatever the time
        backend.unbind_lost(&mut inner, Duration::ZERO);
        assert!(hub.overlay.is_foreign_hook("%1", &other));
        // Lost just now: kept for a while, then the pane's hooks count again
        inner.clients.clear();
        backend.unbind_lost(&mut inner, KEEP_BINDING);
        assert!(hub.overlay.is_foreign_hook("%1", &other));
        backend.unbind_lost(&mut inner, Duration::ZERO);
        assert!(!hub.overlay.is_foreign_hook("%1", &other));
        assert!(inner.lost.is_empty());
    }

    #[tokio::test]
    async fn a_thread_that_left_is_unloaded() {
        let home = tempfile::tempdir().unwrap();
        // No server: nothing holds it
        assert_eq!(release(home.path(), "t1").await, Ok(()));
        let sock = socket_path(home.path());
        std::fs::create_dir(sock.parent().unwrap()).unwrap();
        let listener = UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for refuse in [false, true] {
                let (stream, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let request: Value = serde_json::from_str(&text).unwrap();
                    let method = request["method"].as_str().unwrap().to_owned();
                    let answer = if refuse && method == "thread/archive" {
                        json!({"id": request["id"], "error": {"message": "busy"}})
                    } else {
                        json!({"id": request["id"], "result": {}})
                    };
                    if request.get("id").is_some() {
                        let event = json!({"method": "thread/archived", "params": {}});
                        ws.send(Message::text(event.to_string())).await.unwrap();
                        ws.send(Message::text(answer.to_string())).await.unwrap();
                    }
                    seen.push((method, request["params"]["threadId"].clone()));
                }
            }
            seen
        });
        assert_eq!(release(home.path(), "t1").await, Ok(()));
        let refused = release(home.path(), "t1").await.unwrap_err();
        assert!(refused.contains("busy"), "{refused}");
        let seen = server.await.unwrap();
        let first: Vec<&str> = seen[..4].iter().map(|(m, _)| m.as_str()).collect();
        let all = [
            "initialize",
            "initialized",
            "thread/archive",
            "thread/unarchive",
        ];
        assert_eq!(first, all);
        assert_eq!((&seen[2].1, &seen[3].1), (&json!("t1"), &json!("t1")));
    }

    /// An account with two saved resets. The connection breaks at the first use, which it does
    /// all the same, and it uses one for a key only once.
    async fn account_server(listener: UnixListener, asked: Arc<Mutex<Vec<Value>>>) {
        let (mut left, mut keys) = (2, Vec::new());
        'connection: loop {
            let (stream, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            while let Some(Ok(message)) = ws.next().await {
                let Message::Text(text) = message else {
                    continue;
                };
                let request: Value = serde_json::from_str(&text).unwrap();
                let result = match request["method"].as_str() {
                    Some("account/rateLimits/read") => json!({
                        "rateLimits": {"limitId": "codex", "primary":
                            {"usedPercent": if left == 2 { 100 } else { 0 }, "windowDurationMins": 300}},
                        "rateLimitResetCredits": {"availableCount": left, "credits": null}}),
                    Some("account/rateLimitResetCredit/consume") => {
                        asked.lock().unwrap().push(request["params"].clone());
                        let key = request["params"]["idempotencyKey"].clone();
                        if keys.contains(&key) {
                            json!({"outcome": "alreadyRedeemed"})
                        } else if left == 1 {
                            json!({"outcome": "nothingToReset"})
                        } else {
                            left -= 1;
                            keys.push(key);
                            continue 'connection;
                        }
                    }
                    Some("thread/loaded/list") => json!({"data": [], "nextCursor": null}),
                    _ => json!({}),
                };
                if request.get("id").is_some() {
                    let answer = json!({"id": request["id"], "result": result});
                    ws.send(Message::text(answer.to_string())).await.unwrap();
                }
            }
        }
    }

    #[tokio::test]
    async fn a_lost_answer_never_uses_a_second_reset() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s.sock");
        let asked = Arc::new(Mutex::new(Vec::new()));
        let listener = UnixListener::bind(&sock).unwrap();
        tokio::spawn(account_server(listener, asked.clone()));
        let backend = Arc::new(Backend {
            hub: Arc::new(Hub::new()),
            inner: Mutex::new(Inner::default()),
            homes: Mutex::new(HashMap::new()),
        });
        let wanted = |key: &str, available| Wanted::new(key, None, available);
        let none = backend.use_reset(&wanted("none", 2), false).await;
        assert_eq!(none.unwrap_err().code, "reset_refused");
        let connect = || async {
            {
                let mut inner = lock(&backend.inner);
                let mut slot = Slot::new();
                slot.running = true;
                inner.clients.insert(sock.clone(), slot);
                inner.pane_sock.insert("%1".into(), sock.clone());
            }
            tokio::spawn(run_client(backend.clone(), sock.clone()));
            until("a connection", || backend.account_panes().first().cloned()).await;
        };
        connect().await;
        // Another count than the user saw: nothing is asked for
        let changed = backend.use_reset(&wanted("a", 3), false).await;
        assert_eq!(changed.unwrap_err().code, "resets_changed");
        assert!(asked.lock().unwrap().is_empty());

        let lost = backend.use_reset(&wanted("a", 2), false).await.unwrap_err();
        assert_eq!(
            (lost.code.as_str(), lost.duplicate_risk),
            ("outcome_unknown", true)
        );
        until("its end", || {
            (!lock(&backend.inner).clients[&sock].running).then_some(())
        })
        .await;
        connect().await;
        let used = backend.use_reset(&wanted("a", 2), true).await.unwrap();
        assert_eq!(used.outcome, Outcome::Reset);
        assert_eq!(used.resets.unwrap().available, 1);
        let keys: Vec<Value> = asked
            .lock()
            .unwrap()
            .iter()
            .map(|p| p["idempotencyKey"].clone())
            .collect();
        assert_eq!(keys, ["a", "a"]);
        let nothing = backend.use_reset(&wanted("b", 1), false).await.unwrap();
        assert_eq!(nothing.outcome, Outcome::NothingToReset);
        assert_eq!(nothing.resets.unwrap().available, 1);
    }

    #[tokio::test]
    async fn attaches_answers_approvals_and_sends_prompts() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("app-server-control.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let (seen_tx, mut seen) = mpsc::unbounded_channel();
        let server = tokio::spawn(fake_server(listener, seen_tx));

        let hub = Arc::new(Hub::new());
        let mut events = hub.subscribe();
        hub.upsert_session(codex_session("%1", "/home/user/p"));
        let backend = Arc::new(Backend {
            hub: hub.clone(),
            inner: Mutex::new(Inner::default()),
            homes: Mutex::new(HashMap::new()),
        });
        {
            let mut inner = lock(&backend.inner);
            let mut slot = Slot::new();
            slot.panes = vec![PaneCand {
                pane_id: "%1".into(),
                cwd: "/home/user/p".into(),
                thread: None,
            }];
            slot.running = true;
            inner.clients.insert(sock.clone(), slot);
            inner.pane_sock.insert("%1".into(), sock.clone());
        }
        assert!(BACKEND.set(backend.clone()).is_ok());
        tokio::spawn(run_client(backend.clone(), sock.clone()));

        // Bound by directory; the rollout path arrives with the resume
        let session = until("the dialog", || {
            hub.find("%1").filter(|s| s.dialog.is_some())
        })
        .await;
        assert_eq!(session.id, "codex:t1");
        assert_eq!(
            session.transcript_path,
            "/home/user/.codex/sessions/rollout-t1.jsonl"
        );
        let dialog = session.dialog.unwrap();
        assert_eq!(dialog.detail[0], "touch a.txt");
        assert_eq!(dialog.options.len(), 2);

        // Hook events for the registry's state machine: the thread was idle
        // when bound (no state yet), then it waits on the approval
        let mut hooks = Vec::new();
        while let Ok(ev) = events.try_recv() {
            if let HubEvent::Hook { pane_id, event } = ev {
                assert_eq!(pane_id, "%1");
                hooks.push(event["hook_event_name"].as_str().unwrap().to_string());
            }
        }
        assert_eq!(hooks, ["SessionStart", "PermissionRequest"]);

        // The TUI is not asked: a prompt now is refused, option 2 cancels
        assert!(matches!(prompt("%1", "hello", false).await, Some(Err(_))));
        assert_eq!(
            respond("%1", "option:2", Some("codex-t1-4")).await,
            Some(Err(AnswerError::Stale))
        );
        assert_eq!(
            respond("%1", "option:2", dialog.id.as_deref()).await,
            Some(Ok(()))
        );
        let answer = loop {
            let f = seen.recv().await.unwrap();
            if f.get("result").is_some() {
                break f;
            }
        };
        assert_eq!(answer, json!({"id": 5, "result": {"decision": "cancel"}}));
        until("the dialog to close", || {
            hub.find("%1").filter(|s| s.dialog.is_none())
        })
        .await;
        // Not an approval answer: left to the keys
        assert_eq!(respond("%1", "escape", None).await, None);

        // Idle again: a prompt becomes a turn
        until("idle", || {
            let seen_idle = std::iter::from_fn(|| events.try_recv().ok()).any(
                |e| matches!(e, HubEvent::Hook { event, .. } if event["hook_event_name"] == "Stop"),
            );
            seen_idle.then_some(())
        })
        .await;
        assert_eq!(prompt("%1", "hello", false).await, Some(Ok(())));
        let turn = loop {
            let f = seen.recv().await.unwrap();
            if f["method"] == "turn/start" {
                break f;
            }
        };
        assert_eq!(turn["params"]["threadId"], "t1");
        assert_eq!(turn["params"]["input"][0]["text"], "hello");
        // A question of the agent: structured, answered at once
        let session = until("the question", || {
            hub.find("%1")
                .filter(|s| s.dialog.as_ref().is_some_and(|d| !d.questions.is_empty()))
        })
        .await;
        let q = &session.dialog.unwrap().questions[0];
        assert_eq!(q.question, "Which?");
        assert_eq!(q.options[1].label, "B");
        let answer = |keys: &[&str], text: Option<&str>, question| QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(str::to_string),
        };
        // A bad answer keeps it open
        assert!(matches!(
            respond_answers("%1", &[answer(&["9"], None, 0)], None).await,
            Some(Err(_))
        ));
        assert_eq!(
            respond_answers("%1", &[answer(&["2"], None, 0)], None).await,
            Some(Ok(()))
        );
        assert_eq!(
            next_result(&mut seen).await,
            json!({"id": 6, "result": {"answers": {"q": {"answers": ["B"]}}}})
        );

        // A file change: approve
        until("the file change", || {
            hub.find("%1").filter(|s| {
                s.dialog
                    .as_ref()
                    .is_some_and(|d| d.title.as_deref() == Some("File changes"))
            })
        })
        .await;
        // Answers need a question
        assert_eq!(
            respond_answers("%1", &[answer(&["1"], None, 0)], None).await,
            None
        );
        assert_eq!(respond("%1", "approve", None).await, Some(Ok(())));
        assert_eq!(
            next_result(&mut seen).await,
            json!({"id": 7, "result": {"decision": "accept"}})
        );

        // Permissions: the session-wide grant
        until("the permissions", || {
            hub.find("%1").filter(|s| {
                s.dialog
                    .as_ref()
                    .is_some_and(|d| d.title.as_deref() == Some("Permissions"))
            })
        })
        .await;
        assert_eq!(respond("%1", "option:2", None).await, Some(Ok(())));
        assert_eq!(
            next_result(&mut seen).await,
            json!({"id": 8, "result": {"permissions": {"network": {"enabled": true}}, "scope": "session"}})
        );

        // An MCP elicitation form: typed content
        let session = until("the form", || {
            hub.find("%1").filter(|s| {
                s.dialog.as_ref().is_some_and(|d| {
                    d.title.as_deref() == Some("MCP: deploy") && !d.questions.is_empty()
                })
            })
        })
        .await;
        assert_eq!(session.dialog.unwrap().questions.len(), 2);
        // Questions are in key order: dry, env
        assert_eq!(
            respond_answers(
                "%1",
                &[answer(&["1"], None, 0), answer(&["2"], None, 1)],
                None
            )
            .await,
            Some(Ok(()))
        );
        assert_eq!(
            next_result(&mut seen).await,
            json!({"id": 9, "result": {"action": "accept", "content": {"dry": true, "env": "prod"}}})
        );

        // Escape cancels an open request instead of typing into the TUI
        until("the url request", || {
            hub.find("%1").filter(|s| {
                s.dialog
                    .as_ref()
                    .is_some_and(|d| d.detail == ["https://example.com/auth"])
            })
        })
        .await;
        assert_eq!(respond("%1", "escape", None).await, Some(Ok(())));
        assert_eq!(
            next_result(&mut seen).await,
            json!({"id": 10, "result": {"action": "cancel"}})
        );
        until("the dialog to close", || {
            hub.find("%1").filter(|s| s.dialog.is_none())
        })
        .await;

        // A pane the backend does not serve
        assert_eq!(prompt("%9", "x", false).await, None);
        assert_eq!(respond_answers("%9", &[], None).await, None);
        assert_eq!(respond("%9", "approve", None).await, None);

        // The connection goes away: the session keeps its id, nothing hangs
        server.abort();
        until("the connection to end", || {
            (lock(&backend.inner).clients[&sock].tx.is_none()).then_some(())
        })
        .await;
        assert_eq!(prompt("%1", "x", false).await, None);
        assert_eq!(hub.find("%1").unwrap().id, "codex:t1");
    }
}
