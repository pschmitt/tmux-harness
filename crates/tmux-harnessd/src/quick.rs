//! Quick chats, as far as the daemon takes care of them: it trusts the scratch
//! folder it made, closes those that are finished for a while, and moves one
//! to the other conversations when it is to be kept. See "Quick chats" in
//! `docs/design.md`.
//!
//! Nothing polls: they are followed by the hub's events, and the only timer is
//! for the next one that is due.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use tmux_harness_core::activity::TaskStatus;
use tmux_harness_core::model::SessionInfo;
use tmux_harness_core::resume::now_secs;
use tmux_harness_core::run::TmuxError;
use tmux_harness_core::window_move::MoveError;
use tmux_harness_core::{config, quick, tmux};
use tokio::sync::broadcast::error::RecvError;

use crate::hub::HubEvent;
use crate::order::{self, Target};
use crate::server::{self, AppState};

/// Until one that was in use when its time came is looked at again. Also the
/// longest sleep: the timer stands still while the machine is suspended.
const AGAIN: u64 = 3600;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/sessions/{id}/keep", post(keep))
}

/// Moves the window to where the other conversations are. One that is there
/// already stays.
async fn keep(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<(HeaderMap, Json<SessionInfo>), (StatusCode, String)> {
    let session = server::lookup_session(&state.hub, &id)
        .await
        .map_err(server::session_lookup_error)?;
    if !session.live.quick {
        return Ok((HeaderMap::new(), Json(session)));
    }
    let (from, window) = (session.tmux_session.clone(), session.window_id.clone());
    tokio::task::spawn_blocking(move || quick::settle(&from, &window))
        .await
        .map_err(|_| {
            let message = "worker join error; outcome unknown".to_string();
            (StatusCode::INTERNAL_SERVER_ERROR, message)
        })?
        .map_err(|e| match e {
            MoveError::NoTarget(message) => (StatusCode::NOT_FOUND, message),
            MoveError::Refused(message) => (StatusCode::CONFLICT, message),
            MoveError::Failed(message) => (StatusCode::BAD_GATEWAY, message),
        })?;
    let headers = server::rescan_headers(state.hub.rescan().await);
    let now = state.hub.find(&session.pane_id).unwrap_or(session);
    Ok((headers, Json(now)))
}

/// Those there are, by their panes.
#[derive(Default)]
struct Known {
    all: HashMap<String, SessionInfo>,
    /// The panes whose folder was trusted: once, whatever they ask after that.
    trusted: Vec<String>,
    not_before: HashMap<String, u64>,
}

impl Known {
    fn see(&mut self, session: SessionInfo) {
        if session.live.quick {
            self.all.insert(session.pane_id.clone(), session);
        } else {
            self.forget(&session.pane_id);
        }
    }

    fn forget(&mut self, pane: &str) {
        self.all.remove(pane);
        self.trusted.retain(|p| p != pane);
        self.not_before.remove(pane);
    }

    /// When the session is to be closed; `None` while it is not over.
    fn due(&self, session: &SessionInfo, after: u64) -> Option<u64> {
        let over = matches!(session.state.as_deref(), Some("done" | "idle"))
            && session.dialog.is_none()
            && !session.live.pinned
            && session.live.moving.is_none()
            && session.live.queue_size.unwrap_or(0) == 0
            && !(session.tasks.iter()).any(|t| t.status == TaskStatus::Running);
        if after == 0 || !over {
            return None;
        }
        let due = session.since?.saturating_add(after);
        Some(due.max(self.not_before.get(&session.pane_id).copied().unwrap_or(0)))
    }

    /// The one that is due first.
    fn next(&self, after: u64) -> Option<(u64, &SessionInfo)> {
        self.all
            .values()
            .filter_map(|s| Some((self.due(s, after)?, s)))
            .min_by_key(|(at, _)| *at)
    }

    /// Asks whether to trust the empty folder the daemon made for it.
    fn asks_for_its_folder(&self, session: &SessionInfo) -> bool {
        session
            .dialog
            .as_ref()
            .is_some_and(|d| d.trusting().is_some())
            && !self.trusted.contains(&session.pane_id)
            && quick::owns(Path::new(&session.cwd))
            && std::fs::read_dir(&session.cwd).is_ok_and(|mut dir| dir.next().is_none())
    }
}

/// Somebody looks at it, or has begun to write.
fn in_use(session: &SessionInfo, images: &crate::images::ImageStore) -> bool {
    let pane = &session.pane_id;
    let draft = || tmux::poll_pane_snapshot(pane, images, true).draft;
    tmux::pane_looked_at(pane) || draft().is_some_and(|d| !d.trim().is_empty())
}

async fn close(state: &AppState, session: SessionInfo) -> bool {
    let (images, shown) = (state.images.clone(), session.clone());
    let busy = tokio::task::spawn_blocking(move || in_use(&shown, &images)).await;
    // It may have gone on while the pane was read
    let now = state.hub.find(&session.pane_id);
    if busy.unwrap_or(true)
        || now.is_none_or(|n| n.state != session.state || n.since != session.since)
    {
        return false;
    }
    let (id, pane) = (session.id.clone(), session.pane_id.clone());
    let target = Target::named(session, &id);
    match server::close(state.clone(), order::queue(&pane), target).await {
        Ok(_) => tracing::info!(%id, "closed a quick chat that was finished for a while"),
        Err((_, error)) => {
            tracing::warn!(%id, %error, "cannot close a quick chat");
            return false;
        }
    }
    true
}

fn trust(session: &SessionInfo) {
    let Some(dialog) = &session.dialog else {
        return;
    };
    let Some(key) = dialog.trusting() else {
        return;
    };
    let (pane, action) = (session.pane_id.clone(), format!("option:{key}"));
    let (agent, id) = (session.agent, dialog.id.clone());
    tokio::task::spawn_blocking(move || {
        match tmux::send_response(&pane, agent, &action, None, id.as_deref()) {
            Ok(()) => tracing::info!(%pane, "trusted the scratch folder of a quick chat"),
            Err(error) => tracing::warn!(%pane, %error, "a scratch folder was not trusted"),
        }
    });
}

pub async fn watch(state: AppState) {
    let hub = state.hub.clone();
    let mut events = hub.subscribe();
    let _ = tokio::task::spawn_blocking(tidy).await;
    let mut known = Known::default();
    hub.sessions().into_iter().for_each(|s| known.see(s));
    loop {
        let asking = (known.all.values())
            .find(|s| known.asks_for_its_folder(s))
            .cloned();
        if let Some(session) = asking {
            known.trusted.push(session.pane_id.clone());
            trust(&session);
        }
        let after = config::current().quick().close_after;
        let now = now_secs();
        let next = known.next(after).map(|(at, s)| (at, s.clone()));
        let sleep = match next {
            Some((at, session)) if at <= now => {
                let pane = session.pane_id.clone();
                if close(&state, session).await {
                    known.forget(&pane);
                } else {
                    known.not_before.insert(pane, now + AGAIN);
                }
                continue;
            }
            Some((at, _)) => (at - now).min(AGAIN),
            None => u64::MAX,
        };
        tokio::select! {
            () = tokio::time::sleep(Duration::from_secs(sleep)), if sleep < u64::MAX => {}
            event = events.recv() => match event {
                Ok(HubEvent::SessionAdded { session } | HubEvent::SessionUpdated { session }) => {
                    known.see(session);
                }
                Ok(HubEvent::SessionRemoved { pane_id, .. }) => known.forget(&pane_id),
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => {
                    known.all.clear();
                    hub.sessions().into_iter().for_each(|s| known.see(s));
                }
                Err(RecvError::Closed) => return,
            },
        }
    }
}

/// The folders of quick chats that ended by themselves, when there is nothing in them.
fn tidy() {
    let used = match tmux::list_pane_rows(None) {
        Ok(rows) => rows.into_iter().map(|r| r.cwd.into()).collect(),
        Err(TmuxError::NoServer) => Vec::new(),
        // One of them may be in use
        Err(_) => return,
    };
    quick::tidy_all(&used);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmux_harness_core::model::AgentKind;

    fn chat(pane: &str, state: &str, since: u64) -> SessionInfo {
        let mut s = SessionInfo::bare(AgentKind::Claude, &format!("claude:{pane}"), pane);
        s.live.quick = true;
        (s.state, s.since) = (Some(state.into()), Some(since));
        s
    }

    #[test]
    fn the_one_that_is_over_the_longest_is_due_first() {
        let mut known = Known::default();
        for s in [
            chat("%1", "done", 500),
            chat("%2", "idle", 400),
            chat("%3", "working", 100),
            chat("%4", "waiting", 100),
            chat("%5", "error", 100),
        ] {
            known.see(s);
        }
        let next = |known: &Known, after| known.next(after).map(|(at, s)| (at, s.pane_id.clone()));
        assert_eq!(next(&known, 60), Some((460, "%2".into())));
        // Switched off
        assert_eq!(next(&known, 0), None);
        // Put off, then gone
        known.not_before.insert("%2".into(), 900);
        assert_eq!(next(&known, 60), Some((560, "%1".into())));
        known.forget("%1");
        assert_eq!(next(&known, 60), Some((900, "%2".into())));
        // Kept: a conversation like any other
        let mut kept = chat("%2", "idle", 400);
        kept.live.quick = false;
        known.see(kept);
        assert_eq!(next(&known, 60), None);
    }

    #[test]
    fn what_is_still_of_use_stays() {
        let known = Known::default();
        let over = chat("%1", "done", 100);
        assert_eq!(known.due(&over, 60), Some(160));
        let mut pinned = over.clone();
        pinned.live.pinned = true;
        let mut queued = over.clone();
        queued.live.queue_size = Some(1);
        let mut unknown = over.clone();
        unknown.since = None;
        for s in [pinned, queued, unknown] {
            assert_eq!(known.due(&s, 60), None);
        }
    }
}
