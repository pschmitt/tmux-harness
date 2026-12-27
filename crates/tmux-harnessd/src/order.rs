//! One action at a time per pane, and only for the agent it was meant for.
//!
//! Prompts, drafts, answers, mode and model switches and closing change the
//! same terminal: each waits for the one before it, in the order in which the
//! daemon got them ([`queue`]). When its turn comes, [`admit`] checks that the
//! agent is still the one the client saw. See "Order and identity" in
//! `docs/design.md`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};
use std::task::Poll;
use std::time::Duration;

use axum::http::StatusCode;
use tmux_harness_core::send::SendError;
use tokio::sync::{Mutex as Gate, OwnedMutexGuard};

use crate::hub::Hub;
use crate::model::SessionInfo;
use crate::tmux;
use tmux_harness_core::model::MovePhase;

/// Longer than any action holds its turn.
const PATIENCE: Duration = Duration::from_secs(30);

/// Why an action was not started. Nothing was written to the pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The actions before it did not end.
    Busy,
    /// No agent runs in the pane any more.
    Gone,
    /// Another agent or conversation is there now.
    Changed,
    /// tmux did not say what runs in the pane.
    Unknown,
    /// The conversation goes to another host just now.
    Moving,
}

impl Refusal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Busy => "session_busy",
            Self::Gone => "session_not_found",
            Self::Changed => "session_changed",
            Self::Unknown => "registry_unavailable",
            Self::Moving => "moving",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Self::Busy | Self::Changed | Self::Moving => StatusCode::CONFLICT,
            Self::Gone => StatusCode::NOT_FOUND,
            Self::Unknown => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Busy => "the session is still busy with an earlier action",
            Self::Gone => "the agent has ended",
            Self::Changed => "another conversation is open there by now",
            Self::Unknown => "tmux does not answer",
            Self::Moving => {
                "the conversation is being moved to another host and is read-only until then"
            }
        }
    }
}

impl From<Refusal> for SendError {
    fn from(r: Refusal) -> Self {
        SendError::before_write(r.code(), r.message())
    }
}

impl From<Refusal> for (StatusCode, String) {
    fn from(r: Refusal) -> Self {
        (r.status(), r.message().into())
    }
}

type Waiting = Pin<Box<dyn Future<Output = OwnedMutexGuard<()>> + Send>>;

enum State {
    Ready(OwnedMutexGuard<()>),
    Waiting(Waiting),
}

/// A place in a pane's queue. Dropping it gives the place up.
pub struct Place(State);

/// The pane is this action's until it is dropped.
pub struct Turn(#[allow(dead_code)] OwnedMutexGuard<()>);

/// Queues an action for `pane`, now: call it where the order of the requests
/// is still known, before anything is spawned or awaited.
pub fn queue(pane: &str) -> Place {
    static GATES: OnceLock<Mutex<HashMap<String, Arc<Gate<()>>>>> = OnceLock::new();
    let gate = {
        let mut gates = GATES
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if gates.len() >= 64 {
            // Nobody holds or waits for these
            gates.retain(|_, gate| Arc::strong_count(gate) > 1);
        }
        gates.entry(pane.to_string()).or_default().clone()
    };
    let mut waiting: Waiting = Box::pin(gate.lock_owned());
    // The first poll takes the place in the gate's (fair) queue
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    Place(match waiting.as_mut().poll(&mut context) {
        Poll::Ready(guard) => State::Ready(guard),
        Poll::Pending => State::Waiting(waiting),
    })
}

impl Place {
    async fn turn(self) -> Result<Turn, Refusal> {
        match self.0 {
            State::Ready(guard) => Ok(Turn(guard)),
            State::Waiting(waiting) => tokio::time::timeout(PATIENCE, waiting)
                .await
                .map(Turn)
                .map_err(|_| Refusal::Busy),
        }
    }
}

/// Whom a client means.
#[derive(Clone)]
pub struct Target {
    pub session: SessionInfo,
    /// It named the conversation, not the pane: another one in the same
    /// process (after `/clear`) is not meant.
    exact: bool,
    may: May,
}

/// What an action may do to a conversation that is being moved.
#[derive(Clone, Copy, PartialEq)]
enum May {
    Nothing,
    /// While the move waits for the turn to end, which may take an answer.
    Answer,
    /// It is the move.
    All,
}

impl Target {
    /// `id` as the client gave it.
    pub fn named(session: SessionInfo, id: &str) -> Self {
        let exact = session.id == id && !unnamed(id);
        Self {
            session,
            exact,
            may: May::Nothing,
        }
    }

    /// What the pane shows, for a client that watches it.
    pub fn shown(session: SessionInfo) -> Self {
        Self {
            session,
            exact: false,
            may: May::Nothing,
        }
    }

    /// For an answer to the agent, or to stop it.
    pub fn answering(self) -> Self {
        Self {
            may: May::Answer,
            ..self
        }
    }

    /// For the move itself.
    pub fn for_the_move(self) -> Self {
        Self {
            may: May::All,
            ..self
        }
    }

    fn free(&self, hub: &Hub, now: &SessionInfo) -> bool {
        match hub.moves.of(now) {
            None => true,
            Some(_) if self.may == May::All => true,
            Some(moving) => self.may == May::Answer && moving.phase == MovePhase::Waiting,
        }
    }

    fn is(&self, now: &SessionInfo) -> bool {
        let meant = &self.session;
        meant.agent == now.agent
            && (meant.id == now.id
                || ((!self.exact || unnamed(&meant.id)) && meant.process == now.process))
    }
}

/// `claude:pane-5`: the agent has not said yet which conversation it holds.
fn unnamed(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(_, sid)| sid.starts_with("pane-"))
}

/// Waits for the turn, then finds the session as it is by now. An agent that
/// was replaced a moment ago is looked for once more.
pub async fn admit(
    hub: &Hub,
    place: Place,
    target: &Target,
) -> Result<(Turn, SessionInfo), Refusal> {
    let turn = place.turn().await?;
    let pane = &target.session.pane_id;
    if let Some(now) = hub.find(pane)
        && target.is(&now)
        && runs(&now).await?
    {
        if !target.free(hub, &now) {
            return Err(Refusal::Moving);
        }
        return Ok((turn, now));
    }
    if !hub.rescan().await {
        return Err(Refusal::Unknown);
    }
    let now = hub.find(pane).ok_or(Refusal::Gone)?;
    if !target.is(&now) {
        return Err(Refusal::Changed);
    }
    if !runs(&now).await? {
        return Err(Refusal::Gone);
    }
    if !target.free(hub, &now) {
        return Err(Refusal::Moving);
    }
    Ok((turn, now))
}

/// Whether the session's agent still runs in its pane. A new tmux server
/// numbers its panes from the start: the pane id alone says nothing.
async fn runs(session: &SessionInfo) -> Result<bool, Refusal> {
    let Some(process) = session.process else {
        return Ok(true);
    };
    let pane = session.pane_id.clone();
    match tokio::task::spawn_blocking(move || tmux::runs_in(&pane, process)).await {
        Ok(Ok(runs)) => Ok(runs),
        _ => Err(Refusal::Unknown),
    }
}

/// Runs an action to its end, also when the client that asked for it is gone,
/// and lets a shutdown wait for it. `None`: it panicked.
pub async fn complete<T: Send + 'static>(
    action: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    let counted = crate::shutdown::working();
    tokio::spawn(async move {
        let _counted = counted;
        action.await
    })
    .await
    .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentKind, Process};

    fn session(id: &str, pid: u32) -> SessionInfo {
        SessionInfo {
            process: Some(Process {
                pane_pid: 1,
                pid,
                started: 1,
            }),
            ..SessionInfo::bare(AgentKind::Claude, id, "%900")
        }
    }

    #[tokio::test]
    async fn turns_go_in_the_order_of_the_queue() {
        let first = queue("%901").turn().await.unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let places: Vec<_> = (0..8).map(|n| (n, queue("%901"))).collect();
        // Another pane does not wait
        queue("%902").turn().await.unwrap();
        // Awaited the other way round
        for (n, place) in places.into_iter().rev() {
            let tx = tx.clone();
            tokio::spawn(async move {
                let _turn = place.turn().await.unwrap();
                tx.send(n).unwrap();
            });
            tokio::task::yield_now().await;
        }
        assert!(rx.try_recv().is_err());
        drop(first);
        for n in 0..8 {
            assert_eq!(rx.recv().await, Some(n));
        }
    }

    #[tokio::test]
    async fn a_place_that_is_given_up_does_not_block_the_next() {
        let first = queue("%903").turn().await.unwrap();
        let given_up = queue("%903");
        let next = queue("%903");
        drop(given_up);
        drop(first);
        next.turn().await.unwrap();
    }

    #[tokio::test]
    async fn an_action_outlives_its_client() {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let action = complete(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            tx.send(()).unwrap();
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(5), action)
                .await
                .is_err()
        );
        rx.await.unwrap();
    }

    #[test]
    fn a_client_means_the_agent_it_saw() {
        let (a, b) = ("claude:a", "claude:b");
        let named = Target::named(session(a, 5), a);
        assert!(named.is(&session(a, 5)));
        assert!(named.is(&session(a, 6)), "restarted with its conversation");
        assert!(!named.is(&session(b, 5)), "after /clear");
        for by_pane in [
            Target::named(session(a, 5), "%900"),
            Target::shown(session(a, 5)),
        ] {
            assert!(by_pane.is(&session(b, 5)));
            assert!(!by_pane.is(&session(b, 6)), "another agent in the pane");
        }
        // The conversation got its name meanwhile
        let new = Target::named(session("claude:pane-900", 5), "claude:pane-900");
        assert!(new.is(&session(a, 5)));
        assert!(!new.is(&session(a, 6)));
        let other = SessionInfo {
            agent: AgentKind::Codex,
            ..session(a, 5)
        };
        assert!(!named.is(&other));
    }
}
