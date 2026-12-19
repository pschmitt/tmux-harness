//! Activity gating: whether a pane needs a screen capture at all.
//!
//! One cheap `list-panes -a` per tick tells, for every pane, a [`PaneStamp`]:
//! what changes whenever something is written to the pane or the cursor moves.
//! A [`CaptureGate`] remembers the stamp of each pane's last capture and says a
//! capture is [`due`](CaptureGate::due) only when the stamp changed, when the
//! last output may have landed in the same second as the previous capture
//! (tmux's activity time has a resolution of one second), or when the safety
//! refresh interval passed. A pane that stays idle costs no capture at all.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// What `list-panes` says about a pane that changes when its screen does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PaneStamp {
    /// `#{window_activity}`: unix seconds of the last output in the pane's
    /// window (tmux updates it on any output, whatever `monitor-activity` says).
    pub activity: u64,
    /// `#{history_size}`: lines in the scrollback.
    pub history: u32,
    pub cursor_x: u32,
    pub cursor_y: u32,
}

impl PaneStamp {
    /// Parses the four tab-separated format fields, in the order of
    /// `window_activity`, `history_size`, `cursor_x`, `cursor_y`. Missing or garbled numbers count as 0, so a
    /// tmux that lacks a variable only loses the gating of that part.
    pub fn parse(fields: &[&str]) -> Self {
        let num = |i: usize| fields.get(i).and_then(|f| f.trim().parse().ok());
        Self {
            activity: num(0).unwrap_or(0),
            history: num(1).unwrap_or(0) as u32,
            cursor_x: num(2).unwrap_or(0) as u32,
            cursor_y: num(3).unwrap_or(0) as u32,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Taken {
    stamp: PaneStamp,
    /// Unix second of the capture.
    unix: u64,
    at: Instant,
}

/// Remembers when each pane was last captured, and with which stamp.
#[derive(Debug)]
pub struct CaptureGate {
    taken: HashMap<String, Taken>,
    safety: Duration,
    min_gap: Duration,
}

impl Default for CaptureGate {
    /// A safety refresh every 30 s, no minimum gap.
    fn default() -> Self {
        Self::new(Duration::from_secs(30))
    }
}

impl CaptureGate {
    /// `safety`: a pane is captured again after this long even if nothing
    /// seems to have changed.
    pub fn new(safety: Duration) -> Self {
        Self {
            taken: HashMap::new(),
            safety,
            min_gap: Duration::ZERO,
        }
    }

    /// Never captures a pane again sooner than `gap` after its last capture,
    /// busy or not: the cap on a pane that scrolls all the time.
    pub fn with_min_gap(mut self, gap: Duration) -> Self {
        self.min_gap = gap;
        self
    }

    /// Whether `pane` needs a capture now. A pane never captured, or without
    /// a stamp (tmux did not list it), is always due.
    pub fn due(&self, pane: &str, stamp: Option<&PaneStamp>, now: Instant) -> bool {
        let (Some(taken), Some(stamp)) = (self.taken.get(pane), stamp) else {
            return true;
        };
        let since = now.saturating_duration_since(taken.at);
        if since < self.min_gap {
            return false;
        }
        // Output in the second of the capture or later may have come after it.
        taken.stamp != *stamp || stamp.activity >= taken.unix || since >= self.safety
    }

    /// Notes that `pane` was captured now while it showed `stamp`.
    pub fn captured(&mut self, pane: &str, stamp: Option<&PaneStamp>, unix: u64, now: Instant) {
        self.taken.insert(
            pane.to_string(),
            Taken {
                stamp: stamp.copied().unwrap_or_default(),
                unix,
                at: now,
            },
        );
    }

    /// Forgets the panes `keep` says no to.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.taken.retain(|pane, _| keep(pane));
    }

    /// Makes `pane` due on the next check.
    pub fn forget(&mut self, pane: &str) {
        self.taken.remove(pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(activity: u64) -> PaneStamp {
        PaneStamp {
            activity,
            history: 10,
            cursor_x: 2,
            cursor_y: 5,
        }
    }

    #[test]
    fn unchanged_stamp_needs_no_capture() {
        let t0 = Instant::now();
        let mut gate = CaptureGate::new(Duration::from_secs(30));
        let s = stamp(100);
        assert!(gate.due("%1", Some(&s), t0), "never captured");
        gate.captured("%1", Some(&s), 200, t0);
        for secs in [1, 2, 10, 29] {
            assert!(!gate.due("%1", Some(&s), t0 + Duration::from_secs(secs)));
        }
    }

    #[test]
    fn any_changed_part_of_the_stamp_is_due() {
        let t0 = Instant::now();
        let mut gate = CaptureGate::new(Duration::from_secs(30));
        let s = stamp(100);
        gate.captured("%1", Some(&s), 200, t0);
        let now = t0 + Duration::from_secs(2);
        for changed in [
            PaneStamp { activity: 150, ..s },
            PaneStamp { history: 11, ..s },
            PaneStamp { cursor_x: 3, ..s },
            PaneStamp { cursor_y: 6, ..s },
        ] {
            assert!(gate.due("%1", Some(&changed), now), "{changed:?}");
        }
    }

    #[test]
    fn output_in_the_second_of_the_capture_is_looked_at_again() {
        let t0 = Instant::now();
        let mut gate = CaptureGate::new(Duration::from_secs(30));
        // Captured in second 200, which is also the last second of output:
        // more output may have followed the capture within that second.
        let s = stamp(200);
        gate.captured("%1", Some(&s), 200, t0);
        assert!(gate.due("%1", Some(&s), t0 + Duration::from_secs(2)));
        // The second look finds the pane quiet and settles it.
        gate.captured("%1", Some(&s), 202, t0 + Duration::from_secs(2));
        assert!(!gate.due("%1", Some(&s), t0 + Duration::from_secs(4)));
    }

    #[test]
    fn the_safety_refresh_comes_even_when_nothing_changed() {
        let t0 = Instant::now();
        let mut gate = CaptureGate::new(Duration::from_secs(30));
        let s = stamp(100);
        gate.captured("%1", Some(&s), 200, t0);
        assert!(!gate.due("%1", Some(&s), t0 + Duration::from_secs(29)));
        assert!(gate.due("%1", Some(&s), t0 + Duration::from_secs(30)));
    }

    #[test]
    fn a_pane_without_a_stamp_is_always_due_and_forgetting_makes_due() {
        let t0 = Instant::now();
        let mut gate = CaptureGate::new(Duration::from_secs(30));
        gate.captured("%1", None, 200, t0);
        assert!(gate.due("%1", None, t0));
        let s = stamp(100);
        gate.captured("%2", Some(&s), 200, t0);
        assert!(!gate.due("%2", Some(&s), t0));
        gate.forget("%2");
        assert!(gate.due("%2", Some(&s), t0));
        gate.captured("%3", Some(&s), 200, t0);
        gate.retain(|p| p != "%3");
        assert!(gate.due("%3", Some(&s), t0));
    }

    #[test]
    fn the_minimum_gap_caps_a_busy_pane() {
        let t0 = Instant::now();
        let mut gate =
            CaptureGate::new(Duration::from_secs(30)).with_min_gap(Duration::from_secs(2));
        gate.captured("%1", Some(&stamp(200)), 200, t0);
        let busy = stamp(201);
        assert!(!gate.due("%1", Some(&busy), t0 + Duration::from_secs(1)));
        assert!(gate.due("%1", Some(&busy), t0 + Duration::from_secs(2)));
    }

    #[test]
    fn parses_the_format_fields() {
        let s = PaneStamp::parse(&["1766063000", "42", "7", "3"]);
        assert_eq!(
            s,
            PaneStamp {
                activity: 1766063000,
                history: 42,
                cursor_x: 7,
                cursor_y: 3
            }
        );
        assert_eq!(PaneStamp::parse(&["x"]), PaneStamp::default());
    }
}
