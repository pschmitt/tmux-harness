//! What the source of a move knows of it: how far it is, for every client, and
//! that nobody writes into the conversation meanwhile. The gateway that moves
//! it says so again and again; when it falls silent the conversation is given
//! free. See "While it moves" in `docs/design.md`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tmux_harness_core::model::{MovePhase, Moving, SessionInfo};
use tmux_harness_core::move_banner;

use crate::hub::Hub;

/// Longer than a restart of the gateway takes, with its way to this host.
const LEASE: Duration = Duration::from_secs(180);
/// Each change of the line redraws the user's terminals.
const REDRAW: Duration = Duration::from_secs(5);
const TELL: Duration = Duration::from_secs(1);

struct Held {
    /// The conversation: another one in the same pane is not meant.
    session: String,
    window: String,
    /// Which move it is, by the name its gateway gave it. Unknown after a
    /// restart, and of an older gateway.
    by: Option<String>,
    moving: Moving,
    renewed: Instant,
    told: Instant,
    /// When the line last changed, and in which step.
    drawn: Option<(Instant, MovePhase)>,
}

impl Held {
    fn is_of_another(&self, by: Option<&str>) -> bool {
        let differ = matches!((&self.by, by), (Some(held), Some(by)) if held != by);
        differ && self.renewed.elapsed() < LEASE
    }
}

/// Another move of the conversation goes on.
#[derive(Debug)]
pub struct Taken;

/// By pane; one without a window by its id.
#[derive(Default)]
pub struct Moves(Mutex<HashMap<String, Held>>);

impl Moves {
    fn all(&self) -> MutexGuard<'_, HashMap<String, Held>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How far the session's move is, if it moves.
    pub fn of(&self, session: &SessionInfo) -> Option<Moving> {
        let all = self.all();
        let held = all.get(&session.pane_id)?;
        let unnamed = |id: &str| id.contains(":pane-");
        let same = held.session == session.id || unnamed(&held.session) || unnamed(&session.id);
        same.then(|| held.moving.clone())
    }

    /// How far the conversation without a window is.
    pub fn at(&self, id: &str) -> Option<Moving> {
        self.all().get(id).map(|held| held.moving.clone())
    }

    /// The panes whose move nobody has spoken of for too long.
    fn silent(&self) -> Vec<String> {
        let all = self.all();
        let old = all
            .iter()
            .filter(|(_, held)| held.renewed.elapsed() >= LEASE);
        old.map(|(pane, _)| pane.clone()).collect()
    }
}

/// The input is taken from the pane once it is copied: until then the user may
/// have to answer what the agent asks, also in the terminal.
fn locks(phase: MovePhase) -> bool {
    phase != MovePhase::Waiting
}

fn size(bytes: u64) -> String {
    let megabytes = bytes as f64 / f64::from(1 << 20);
    if megabytes < 10.0 {
        format!("{megabytes:.1} MB")
    } else if megabytes < 1000.0 {
        format!("{megabytes:.0} MB")
    } else {
        format!("{:.1} GB", megabytes / 1024.0)
    }
}

/// What the line above the pane says.
fn line(moving: &Moving) -> String {
    let to = &moving.to;
    match moving.phase {
        MovePhase::Waiting => format!("Moves to {to} once the agent is done"),
        MovePhase::Copying => {
            let mut line = format!("Moving to {to}, read-only here: ");
            match moving.total.filter(|t| *t > 0) {
                Some(total) => {
                    let done = (moving.bytes.min(total) * 20 / total) as usize;
                    line += &"█".repeat(done);
                    line += &"░".repeat(20 - done);
                    line += &format!(
                        " {}%  {} of {}",
                        moving.bytes.min(total) * 100 / total,
                        size(moving.bytes),
                        size(total)
                    );
                }
                None => line += "copying",
            }
            line
        }
        MovePhase::Cloning => format!("Moving to {to}, read-only here: cloning the project there"),
        MovePhase::Starting => format!("Moving to {to}, read-only here: starting there"),
        MovePhase::Asking => {
            format!("Moving to {to}, read-only here: a question waits for your answer there")
        }
        MovePhase::Closing => format!("Moved to {to}: closing here"),
    }
}

impl Hub {
    /// Draws what is held of the pane, or takes it away. Runs tmux.
    fn draw_move(&self, pane: &str, window: &str) {
        if window.is_empty() {
            return;
        }
        // One at a time, each with what is true when its turn comes
        static DRAWING: Mutex<()> = Mutex::new(());
        let _one = DRAWING.lock().unwrap_or_else(|e| e.into_inner());
        let held = {
            let mut all = self.moves.all();
            all.get_mut(pane).map(|held| {
                held.drawn = Some((Instant::now(), held.moving.phase));
                (held.session.clone(), held.moving.clone())
            })
        };
        let Some((session, moving)) = held else {
            return move_banner::hide(pane, window);
        };
        let state = serde_json::json!({"session": session, "to": moving.to, "phase": moving.phase});
        let shown = move_banner::show(
            pane,
            &line(&moving),
            &state.to_string(),
            locks(moving.phase),
        );
        if let Err(error) = shown {
            tracing::warn!(%pane, ?error, "cannot show in tmux that a conversation moves");
        }
    }

    fn tell_move(&self, pane: &str) {
        self.redecorate(pane);
        self.tell_moving(pane);
    }

    /// The gateway says where the move is. Runs tmux, unless the conversation
    /// has no window; then its id stands for the pane. `by`: which move it is.
    /// Refused while another one goes on: two gateways can move at once.
    pub fn move_is(
        &self,
        session: &SessionInfo,
        to: &str,
        phase: MovePhase,
        arrived: Option<String>,
        by: Option<String>,
    ) -> Result<(), Taken> {
        let pane = &session.pane_id;
        let step = {
            let mut all = self.moves.all();
            let now = Instant::now();
            // Another conversation in the same pane is not meant
            let other = all.get(pane).is_some_and(|held| {
                held.is_of_another(by.as_deref()) && held.session == session.id
            });
            if other {
                return Err(Taken);
            }
            let held = all.entry(pane.clone()).or_insert_with(|| Held {
                session: session.id.clone(),
                window: session.window_id.clone(),
                by: by.clone(),
                moving: Moving::new(to, phase),
                renewed: now,
                told: now,
                drawn: None,
            });
            held.renewed = now;
            held.by = by.or(held.by.take());
            held.session.clone_from(&session.id);
            held.moving.arrived = arrived;
            if held.moving.phase != phase || held.moving.to != to {
                let copied = (held.moving.bytes, held.moving.total);
                held.moving = Moving {
                    arrived: held.moving.arrived.take(),
                    ..Moving::new(to, phase)
                };
                // It is copied by then: that stays to be seen
                if !matches!(phase, MovePhase::Waiting | MovePhase::Copying) {
                    (held.moving.bytes, held.moving.total) = copied;
                }
            }
            held.drawn.is_none_or(|(_, drawn)| drawn != phase)
        };
        if step {
            self.draw_move(pane, &session.window_id);
        }
        self.tell_move(pane);
        Ok(())
    }

    /// So much is packed up. Seldom told on, and seldom drawn.
    pub fn move_copied(&self, pane: &str, bytes: u64, total: u64) {
        let (draw, window) = {
            let mut all = self.moves.all();
            let Some(held) = all.get_mut(pane) else {
                return;
            };
            if held.moving.phase != MovePhase::Copying {
                return;
            }
            let since = held.told.elapsed();
            let first = held.moving.total.is_none();
            if since < TELL && !first && bytes < total {
                return;
            }
            if !first && since >= TELL {
                let fresh = (bytes - held.moving.bytes.min(bytes)) as f64 / since.as_secs_f64();
                let rate = held
                    .moving
                    .rate
                    .map_or(fresh, |old| old as f64 * 0.7 + fresh * 0.3);
                held.moving.rate = Some(rate as u64);
            }
            held.told = Instant::now();
            (held.moving.bytes, held.moving.total) = (bytes, Some(total));
            let draw = first || held.drawn.is_none_or(|(at, _)| at.elapsed() >= REDRAW);
            (draw, held.window.clone())
        };
        if draw {
            self.draw_move(pane, &window);
        }
        self.tell_move(pane);
    }

    /// The move has ended, one way or the other. `id`: the session or its
    /// pane. `by`: only that move, whoever else moves it. Runs tmux.
    pub fn move_over(&self, id: &str, by: Option<&str>) {
        let held = {
            let mut all = self.moves.all();
            let pane = all
                .iter()
                .find(|(pane, held)| *pane == id || held.session == id)
                .filter(|(_, held)| !held.is_of_another(by))
                .map(|(pane, _)| pane.clone());
            pane.and_then(|pane| all.remove(&pane).map(|held| (pane, held.window)))
        };
        if let Some((pane, window)) = held {
            self.draw_move(&pane, &window);
            self.tell_move(&pane);
        }
    }

    fn move_silent(&self) {
        for pane in self.moves.silent() {
            tracing::warn!(%pane, "nobody goes on with moving this conversation: it is free again");
            self.move_over(&pane, None);
        }
    }

    /// What a daemon before this one left in tmux.
    fn moves_left(&self) -> bool {
        let marks = move_banner::marks();
        let any = !marks.is_empty();
        for mark in marks {
            let state: serde_json::Value = serde_json::from_str(&mark.state).unwrap_or_default();
            let phase = serde_json::from_value(state["phase"].clone());
            let (Some(session), Some(to), Ok(phase)) =
                (state["session"].as_str(), state["to"].as_str(), phase)
            else {
                move_banner::hide(&mark.pane, &mark.window);
                continue;
            };
            self.moves.all().insert(
                mark.pane,
                Held {
                    session: session.into(),
                    window: mark.window,
                    by: None,
                    moving: Moving::new(to, phase),
                    renewed: Instant::now(),
                    told: Instant::now(),
                    drawn: Some((Instant::now(), phase)),
                },
            );
        }
        any
    }
}

/// Gives the pane free when the gateway is not heard of again.
pub fn expect_more(hub: &Arc<Hub>) {
    let hub = hub.clone();
    tokio::spawn(async move {
        tokio::time::sleep(LEASE + Duration::from_secs(1)).await;
        let _ = tokio::task::spawn_blocking(move || hub.move_silent()).await;
    });
}

/// Goes on with what was moving when the daemon ended.
pub async fn take_up(hub: &Arc<Hub>) {
    let own = hub.clone();
    let left = tokio::task::spawn_blocking(move || own.moves_left()).await;
    if left.unwrap_or(false) {
        expect_more(hub);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmux_harness_core::model::AgentKind;

    #[test]
    fn the_line_says_how_far_it_is() {
        let mut moving = Moving::new("build", MovePhase::Copying);
        assert!(line(&moving).ends_with("read-only here: copying"));
        (moving.bytes, moving.total) = (300 << 20, Some(1200 << 20));
        assert_eq!(
            line(&moving),
            "Moving to build, read-only here: █████░░░░░░░░░░░░░░░ 25%  300 MB of 1.2 GB"
        );
        let waiting = Moving::new("build", MovePhase::Waiting);
        assert_eq!(line(&waiting), "Moves to build once the agent is done");
        assert!(
            !locks(MovePhase::Waiting) && locks(MovePhase::Copying) && locks(MovePhase::Asking)
        );
    }

    #[test]
    fn it_belongs_to_the_conversation_not_to_the_pane() {
        let hub = Hub::new();
        let held = |session: &str| Held {
            session: session.into(),
            window: "@1".into(),
            by: None,
            moving: Moving::new("build", MovePhase::Waiting),
            renewed: Instant::now(),
            told: Instant::now(),
            drawn: None,
        };
        hub.moves.all().insert("%1".into(), held("claude:a"));
        let of = |id: &str, pane: &str| {
            hub.moves
                .of(&SessionInfo::bare(AgentKind::Claude, id, pane))
        };
        assert!(of("claude:a", "%1").is_some());
        // Not known yet, right after a start
        assert!(of("claude:pane-1", "%1").is_some());
        assert!(of("claude:b", "%1").is_none());
        assert!(of("claude:a", "%2").is_none());

        assert!(hub.moves.silent().is_empty());
        if let Some(long_ago) = Instant::now().checked_sub(LEASE) {
            hub.moves.all().get_mut("%1").unwrap().renewed = long_ago;
            assert_eq!(hub.moves.silent(), ["%1"]);
        }
    }
}
