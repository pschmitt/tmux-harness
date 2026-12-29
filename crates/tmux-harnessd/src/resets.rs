//! The saved resets of the accounts' usage limits: what the agents' servers tell of them, and
//! using one (`POST /v1/usage/{agent}/reset`). See "Saved resets" in `docs/design.md`.

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use serde::{Deserialize, Serialize};
use tmux_harness_core::model::AgentUsage;
use tmux_harness_core::resets::{Outcome, Resets};
use tmux_harness_core::send::SendError;

use crate::operations;
use crate::sending::ApiFailure;
use crate::server::AppState;

/// By the id of the usage entry.
static KNOWN: Mutex<Vec<(&'static str, Resets)>> = Mutex::new(Vec::new());

pub const CODEX: &str = "codex";
pub const AGY: &str = "agy";

/// Takes what an agent's server told; `None` when it tells nothing of them (any more).
pub fn note(agent: &'static str, resets: Option<Resets>) {
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known.retain(|(id, _)| *id != agent);
    known.extend(resets.map(|r| (agent, r)));
}

fn known(agent: &str) -> Option<Resets> {
    let known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    known
        .iter()
        .find(|(id, _)| *id == agent)
        .map(|k| k.1.clone())
}

/// Puts them with the limits of their account.
pub fn fill(items: &mut [AgentUsage]) {
    let now = tmux_harness_core::pace::format_iso(crate::usage_pace::now_epoch());
    for item in items {
        item.resets = known(&item.agent_id).map(|r| without_expired(r, &now));
    }
}

/// One that ran out since it was read is not there any more.
fn without_expired(mut resets: Resets, now: &str) -> Resets {
    let mut gone = 0;
    resets.list.retain(|r| {
        let there = r.expires_at.as_deref().is_none_or(|at| at > now);
        gone += if there { 0 } else { r.left };
        there
    });
    resets.available = resets.available.saturating_sub(gone);
    resets
}

/// Asks agy's server, where one is connected, and returns its answer, which has the limits as
/// well. One that cannot be asked now leaves what is known.
pub async fn refresh_agy() -> Option<serde_json::Value> {
    let answer = crate::agy_server::quota().await?.ok()?;
    note(AGY, tmux_harness_core::resets::agy(&answer));
    Some(answer)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    /// The client's name for this one use. Asked again with it, never a second one is used.
    operation_id: String,
    /// The kind to use, from `resets.list`; left out, the agent chooses.
    #[serde(default)]
    id: Option<String>,
    /// How many the client showed: with another number by now, it asks its user again.
    available: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Used {
    pub outcome: Outcome,
    /// Those that are left, when they could be read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets: Option<Resets>,
}

/// The latest uses by their operation id: `None` for one whose answer never came. In memory
/// only: after a restart, the count tells a repeated request that it was done.
static USES: LazyLock<Mutex<Uses>> = LazyLock::new(Mutex::default);
type Uses = VecDeque<(String, Option<Used>)>;
const USES_KEPT: usize = 32;

fn uses() -> std::sync::MutexGuard<'static, Uses> {
    USES.lock().unwrap_or_else(|e| e.into_inner())
}

fn remember(id: &str, used: Option<Used>) {
    let mut uses = uses();
    uses.retain(|(name, _)| name != id);
    uses.push_back((id.to_string(), used));
    if uses.len() > USES_KEPT {
        uses.pop_front();
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/usage/{agent}/reset", post(use_one))
}

async fn use_one(
    State(state): State<AppState>,
    Path(agent): Path<String>,
    Json(request): Json<Request>,
) -> Response {
    // It goes on when the client is gone
    let done = tokio::spawn(async move { run(&state, &agent, request).await }).await;
    let done = done.unwrap_or_else(|_| Err(unknown("worker join error")));
    match done {
        Ok(used) => Json(used).into_response(),
        Err(e) => {
            let status = StatusCode::from_u16(e.http_status());
            let status = status.unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            (status, Json(e.to_json())).into_response()
        }
    }
}

fn unknown(why: &str) -> SendError {
    SendError::after_enter(
        "outcome_unknown",
        format!("{why}; whether the reset was used is not known"),
    )
}

async fn run(state: &AppState, agent: &str, request: Request) -> Result<Used, SendError> {
    if !operations::valid(&request.operation_id) {
        return Err(SendError::before_write(
            "invalid_operation",
            "operationId: 1 to 64 letters, digits, - and _",
        ));
    }
    // One at a time: the second of two clients sees the count of after the first
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let before = {
        let uses = uses();
        let found = uses.iter().find(|(name, _)| *name == request.operation_id);
        found.map(|(_, used)| used.clone())
    };
    if let Some(Some(used)) = before {
        return Ok(used);
    }
    let repeated = before.is_some();
    let used = match agent {
        CODEX => crate::codex::use_reset(&request.into(), repeated).await,
        AGY => crate::agy_server::use_reset(&request.into(), repeated).await,
        _ => Err(SendError::before_write(
            "unsupported",
            "this agent lets saved resets be used in its terminal only",
        )),
    }?;
    if agent == AGY {
        crate::server::refresh_usage(state.usage_cache.clone()).await;
    }
    crate::usage_pace::publish(state).await;
    Ok(used)
}

/// What the agent's part needs of the request.
pub struct Wanted {
    pub key: String,
    pub id: Option<String>,
    pub available: u32,
}

impl From<Request> for Wanted {
    fn from(r: Request) -> Self {
        Self {
            key: r.operation_id,
            id: r.id,
            available: r.available,
        }
    }
}

impl Wanted {
    #[cfg(test)]
    pub fn new(key: &str, id: Option<&str>, available: u32) -> Self {
        Self {
            key: key.into(),
            id: id.map(Into::into),
            available,
        }
    }

    /// Whether what the user agreed to still holds, from resets read just now.
    pub fn check(&self, now: Option<&Resets>) -> Result<(), SendError> {
        let Some(now) = now else {
            return Err(SendError::before_write(
                "unsupported",
                "the agent does not tell of saved resets",
            ));
        };
        let one = now.list.iter().find(|r| Some(&r.id) == self.id.as_ref());
        if now.available != self.available || (self.id.is_some() && one.is_none()) {
            return Err(SendError::before_write(
                "resets_changed",
                "the saved resets have changed since; none was used",
            ));
        }
        match one {
            Some(r) if r.usable == Some(false) => Err(SendError::before_write(
                "reset_refused",
                r.why_not
                    .clone()
                    .unwrap_or_else(|| "it cannot be used now".into()),
            )),
            _ => Ok(()),
        }
    }

    /// Right before it is asked for: from here on only the same key may ask again.
    pub fn begin(&self) {
        remember(&self.key, None);
    }

    /// The agent answered.
    pub fn end(&self, outcome: Outcome, resets: Option<Resets>) -> Used {
        let used = Used { outcome, resets };
        remember(&self.key, Some(used.clone()));
        used
    }

    /// It did not, or refused.
    pub fn failed(&self, failure: ApiFailure) -> SendError {
        match failure {
            ApiFailure::Refused(why) => {
                uses().retain(|(name, _)| *name != self.key);
                SendError::before_write("reset_refused", why)
            }
            ApiFailure::Unknown(why) => unknown(&why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmux_harness_core::resets::Reset;

    #[test]
    fn a_kind_that_ran_out_is_not_counted() {
        let kind = |id: &str, left, at: Option<&str>| Reset {
            id: id.into(),
            left,
            expires_at: at.map(Into::into),
            ..Reset::default()
        };
        let all = Resets {
            available: 4,
            list: vec![
                kind("old", 1, Some("2026-12-01T00:00:00Z")),
                kind("new", 2, Some("2027-02-01T00:00:00Z")),
                kind("stays", 1, None),
            ],
        };
        let left = without_expired(all, "2026-12-29T00:00:00Z");
        assert_eq!((left.available, left.list.len()), (3, 2));
    }

    #[test]
    fn an_answer_is_remembered_and_a_refusal_is_not() {
        let find = |key: &str| uses().iter().find(|u| u.0 == key).map(|u| u.1.clone());
        let one = Wanted::new("remember-1", None, 1);
        one.begin();
        assert_eq!(find("remember-1"), Some(None));
        assert!(
            one.failed(ApiFailure::Unknown("lost".into()))
                .duplicate_risk
        );
        assert_eq!(find("remember-1"), Some(None));
        let used = one.end(Outcome::NoneLeft, None);
        assert_eq!(find("remember-1"), Some(Some(used)));
        let two = Wanted::new("remember-2", None, 1);
        two.begin();
        assert!(!two.failed(ApiFailure::Refused("no".into())).duplicate_risk);
        assert_eq!(find("remember-2"), None);
    }
}
