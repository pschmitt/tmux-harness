//! Closes the panels nobody needs any more (`docs/design.md`, "Lifecycle"):
//! agents open panels and forget them, so the daemon ends them.
//!
//! It works from the listing the registry polls anyway. Only whether a running
//! panel still prints needs a look at its screen: the activity stamp is the
//! whole window's and the history size stops at its limit. That look is one
//! `tmux` process a minute for all of them, and none while their windows are
//! quiet.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use tmux_harness_core::config::PanelsConfig;
use tmux_harness_core::model::{Panel, PanelKind};
use tmux_harness_core::run::failed;
use tmux_harness_core::tmux::{self, PaneRow};

/// Seconds between two looks at a running panel, and before a panel that was
/// in use when its time came is considered again.
const LOOK_EVERY: u64 = 60;
/// How long an agent must be gone before its finished panels close: a restart
/// or a missed inspection is no reason.
const ORPHAN_FINISHED: u64 = 60;
/// The same for a panel that still runs, without output: it may be the work.
const ORPHAN_QUIET: u64 = 300;

/// What is remembered of a panel's pane.
#[derive(Debug, Default)]
struct Track {
    /// A new pid is a new command in the same pane (`respawn-pane`).
    pid: u32,
    opened: u64,
    ended: Option<u64>,
    /// When its owner was first missing.
    orphaned: Option<u64>,
    /// When its screen last changed, as far as the looks tell.
    changed: u64,
    screen: Option<u64>,
    looked: u64,
    /// The window's activity as of the last look.
    activity: u64,
    not_before: u64,
}

#[derive(Default)]
pub struct Reaper {
    tracks: HashMap<String, Track>,
}

/// When a finished panel ended, and whether it ended well.
fn finish(panel: &Panel, track: &Track) -> Option<(u64, bool)> {
    if let Some(p) = &panel.progress
        && p.current.is_none()
    {
        let ended = p.steps.iter().filter_map(|s| s.ended_at).max();
        return ended.map(|at| (at, true));
    }
    track.ended.map(|at| (at, panel.exit_status == Some(0)))
}

/// Whether `limit` seconds passed since `since`; a limit of 0 never passes.
fn passed(since: u64, limit: u64, now: u64) -> bool {
    limit > 0 && now.saturating_sub(since) >= limit
}

impl Reaper {
    /// Closes what is due. `owners` are the panes of the known agents.
    pub fn run(&mut self, rows: &[PaneRow], owners: &HashSet<String>, watched: bool, now: u64) {
        self.observe(rows, owners, now);
        let looks = self.looks(rows, now);
        if !looks.is_empty() {
            let wants: Vec<(String, u32)> = looks.iter().map(|p| (p.clone(), 0)).collect();
            let screens = tmux::capture_plain_many(&wants);
            self.looked(rows, &looks, &screens, now);
        }
        // Somebody reads a panel on the phone: not now
        if watched {
            return;
        }
        for (pane, why) in self.due(rows, tmux_harness_core::config::current().panels(), now) {
            let pid = self.tracks[&pane].pid;
            if tmux::panel_in_use(&pane, pid) {
                self.postpone(&pane, now);
                continue;
            }
            match tmux::kill_pane(&pane) {
                Ok(()) => tracing::info!("closed panel {pane}: {why}"),
                Err(e) => {
                    tracing::warn!("panel {pane}: {}", failed("kill-pane", &e));
                    self.postpone(&pane, now);
                }
            }
        }
    }

    fn postpone(&mut self, pane: &str, now: u64) {
        if let Some(t) = self.tracks.get_mut(pane) {
            t.not_before = now + LOOK_EVERY;
        }
    }

    fn observe(&mut self, rows: &[PaneRow], owners: &HashSet<String>, now: u64) {
        let panels: Vec<(&PaneRow, &str)> = rows
            .iter()
            .filter_map(|r| Some((r, r.follow_owner.as_deref()?)))
            .collect();
        self.tracks
            .retain(|pane, _| panels.iter().any(|(r, _)| &r.pane_id == pane));
        for (row, owner) in panels {
            let track = self.tracks.entry(row.pane_id.clone()).or_default();
            // (The pid of an ended command may read 0: that is no new one.)
            if track.opened == 0 || (!row.dead && track.pid != row.pane_pid) {
                *track = Track {
                    pid: row.pane_pid,
                    opened: now,
                    changed: now,
                    looked: now,
                    ..Track::default()
                };
            }
            track.ended = row.dead.then(|| track.ended.unwrap_or(now));
            track.orphaned = (!owners.contains(owner)).then(|| track.orphaned.unwrap_or(now));
        }
    }

    /// The running panels whose screen has to be compared now.
    fn looks(&self, rows: &[PaneRow], now: u64) -> Vec<String> {
        rows.iter()
            .filter(|r| {
                self.tracks.get(&r.pane_id).is_some_and(|t| {
                    !r.dead
                        && passed(t.looked, LOOK_EVERY, now)
                        && (t.screen.is_none() || t.activity != r.stamp.activity)
                })
            })
            .map(|r| r.pane_id.clone())
            .collect()
    }

    fn looked(
        &mut self,
        rows: &[PaneRow],
        looks: &[String],
        screens: &HashMap<String, String>,
        now: u64,
    ) {
        for row in rows.iter().filter(|r| looks.contains(&r.pane_id)) {
            let Some(track) = self.tracks.get_mut(&row.pane_id) else {
                continue;
            };
            track.looked = now;
            // Not captured: nothing is known, so it does not count as quiet
            let screen = screens.get(&row.pane_id).map(|text| {
                let mut hasher = DefaultHasher::new();
                (text, row.stamp.history).hash(&mut hasher);
                hasher.finish()
            });
            if screen.is_none() || screen != track.screen {
                track.changed = now;
            }
            track.screen = screen;
            track.activity = row.stamp.activity;
        }
    }

    /// The panes to close, with the reason.
    fn due(&self, rows: &[PaneRow], limits: PanelsConfig, now: u64) -> Vec<(String, &'static str)> {
        let panels: Vec<(&str, Panel, &Track)> = rows
            .iter()
            .filter_map(tmux::panel_of)
            .filter_map(|(owner, p)| {
                let track = self.tracks.get(&p.pane_id)?;
                Some((owner, p, track))
            })
            .collect();
        // Owners whose steps are all done, and since when
        let done: HashMap<&str, u64> = panels
            .iter()
            .filter(|(_, p, _)| p.kind == PanelKind::Progress)
            .filter_map(|(owner, p, t)| Some((*owner, finish(p, t).filter(|f| f.1)?.0)))
            .collect();
        panels
            .iter()
            .filter(|(_, _, t)| now >= t.not_before)
            .filter_map(|(owner, p, t)| {
                let why = match finish(p, t) {
                    Some((at, _))
                        if t.orphaned
                            .is_some_and(|o| passed(o.max(at), ORPHAN_FINISHED, now)) =>
                    {
                        "finished, its agent is gone"
                    }
                    Some((at, true)) if passed(at, limits.close_finished_after, now) => "finished",
                    Some((at, false)) if passed(at, limits.close_failed_after, now) => "failed",
                    Some(_) => return None,
                    None if t
                        .orphaned
                        .is_some_and(|o| passed(o.max(t.changed), ORPHAN_QUIET, now)) =>
                    {
                        "quiet, its agent is gone"
                    }
                    // The log of work whose steps are all done
                    None if p.kind == PanelKind::Log
                        && done.get(owner).is_some_and(|&at| {
                            t.opened <= at && passed(at, limits.close_finished_after, now)
                        }) =>
                    {
                        "its work is done"
                    }
                    // (A progress panel is quiet by nature: a step may take hours.)
                    None if p.kind != PanelKind::Progress
                        && passed(t.changed, limits.close_quiet_after, now) =>
                    {
                        "quiet"
                    }
                    None => return None,
                };
                Some((p.pane_id.clone(), why))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tmux_harness_core::gate::PaneStamp;

    const T: u64 = 1_000_000;

    fn log(pane: &str) -> PaneRow {
        PaneRow {
            follow_owner: Some("%1".into()),
            stamp: PaneStamp {
                activity: T,
                ..PaneStamp::default()
            },
            ..crate::registry::tests::row(pane, 50, "tail")
        }
    }

    fn ended(pane: &str, status: i32) -> PaneRow {
        PaneRow {
            dead: true,
            dead_status: Some(status),
            pane_pid: 0,
            ..log(pane)
        }
    }

    fn progress(pane: &str, done: Option<u64>) -> PaneRow {
        let state = match done {
            Some(at) => format!(
                r#"{{"steps":[{{"label":"a","startedAt":{T},"endedAt":{at}}}],"current":null}}"#
            ),
            None => format!(r#"{{"steps":[{{"label":"a","startedAt":{T}}}],"current":0}}"#),
        };
        PaneRow {
            panel_kind: Some("progress".into()),
            panel_progress: Some(state),
            hooks_seen: None,
            ..log(pane)
        }
    }

    struct Case {
        reaper: Reaper,
        owners: HashSet<String>,
    }

    impl Case {
        fn new() -> Self {
            Self {
                reaper: Reaper::default(),
                owners: HashSet::from(["%1".to_string()]),
            }
        }

        /// One pass in which every looked at screen shows `screen`.
        fn at(&mut self, now: u64, rows: &[PaneRow], screen: &str) -> Vec<String> {
            self.reaper.observe(rows, &self.owners, now);
            let looks = self.reaper.looks(rows, now);
            let screens = looks.iter().map(|p| (p.clone(), screen.into())).collect();
            self.reaper.looked(rows, &looks, &screens, now);
            let due = self.reaper.due(rows, PanelsConfig::default(), now);
            due.into_iter().map(|(pane, _)| pane).collect()
        }
    }

    #[test]
    fn a_finished_panel_closes_soon_and_a_failed_one_later() {
        let mut c = Case::new();
        c.at(T, &[log("%2"), log("%3")], "");
        let rows = [ended("%2", 0), ended("%3", 1)];
        assert!(c.at(T + 10, &rows, "").is_empty());
        assert!(c.at(T + 309, &rows, "").is_empty());
        assert_eq!(c.at(T + 310, &rows, ""), ["%2"]);
        assert_eq!(c.at(T + 3610, &rows[1..], ""), ["%3"]);
    }

    #[test]
    fn done_steps_close_with_the_log_that_was_open_then() {
        let mut c = Case::new();
        assert!(c.at(T, &[progress("%2", None), log("%3")], "a").is_empty());
        let rows = [progress("%2", Some(T + 100)), log("%3"), log("%4")];
        // %4 was opened afterwards: other work
        assert!(c.at(T + 200, &rows, "b").is_empty());
        assert_eq!(c.at(T + 400, &rows, "c"), ["%2", "%3"]);
    }

    #[test]
    fn a_step_that_takes_hours_keeps_its_panel() {
        let mut c = Case::new();
        let rows = [progress("%2", None)];
        for hour in 0..5 {
            assert!(c.at(T + hour * 3600, &rows, "same").is_empty());
        }
    }

    #[test]
    fn a_running_log_closes_only_after_an_hour_without_output() {
        let mut c = Case::new();
        let mut row = log("%2");
        c.at(T, &[row.clone()], "");
        // Something printed in the window, not in this pane
        for minute in 1..=30 {
            row.stamp.activity = T + minute * 60;
            assert!(c.at(T + minute * 60, &[row.clone()], "a").is_empty());
        }
        row.stamp.activity += 60;
        assert!(c.at(T + 31 * 60, &[row.clone()], "b").is_empty());
        assert!(c.at(T + 90 * 60, &[row.clone()], "b").is_empty());
        assert_eq!(c.at(T + 91 * 60, &[row], "b"), ["%2"]);
    }

    #[test]
    fn a_quiet_window_is_not_looked_at_again() {
        let mut c = Case::new();
        let rows = [log("%2")];
        c.at(T, &rows, "a");
        assert!(c.reaper.looks(&rows, T + 59).is_empty());
        assert_eq!(c.reaper.looks(&rows, T + 60), ["%2"]);
        c.at(T + 60, &rows, "a");
        assert!(c.reaper.looks(&rows, T + 600).is_empty());
    }

    #[test]
    fn a_new_command_in_the_pane_starts_over() {
        let mut c = Case::new();
        c.at(T, &[log("%2")], "a");
        c.at(T + 10, &[ended("%2", 0)], "a");
        let again = PaneRow {
            pane_pid: 51,
            ..log("%2")
        };
        assert!(c.at(T + 400, &[again], "a").is_empty());
        assert!(c.at(T + 500, &[ended("%2", 0)], "a").is_empty());
        assert_eq!(c.at(T + 800, &[ended("%2", 0)], "a"), ["%2"]);
    }

    #[test]
    fn the_panels_of_a_gone_agent_close() {
        let mut c = Case::new();
        let rows = [ended("%2", 1), log("%3")];
        c.at(T, &rows, "a");
        c.owners.clear();
        assert!(c.at(T + 60, &rows, "a").is_empty());
        assert_eq!(c.at(T + 120, &rows, "a"), ["%2"]);
        assert_eq!(c.at(T + 360, &rows[1..], "a"), ["%3"]);
        // It came back in time
        let mut c = Case::new();
        c.at(T, &rows, "a");
        let owners = std::mem::take(&mut c.owners);
        c.at(T + 60, &rows, "a");
        c.owners = owners;
        assert!(c.at(T + 400, &rows, "a").is_empty());
    }

    #[test]
    fn a_limit_of_zero_keeps_panels_and_a_used_one_waits() {
        let mut c = Case::new();
        let rows = [ended("%2", 0)];
        c.at(T, &rows, "");
        let never = PanelsConfig {
            close_finished_after: 0,
            ..PanelsConfig::default()
        };
        assert!(c.reaper.due(&rows, never, T + 99_999).is_empty());
        c.reaper.postpone("%2", T + 300);
        assert!(c.at(T + 301, &rows, "").is_empty());
        assert_eq!(c.at(T + 360, &rows, ""), ["%2"]);
    }
}
