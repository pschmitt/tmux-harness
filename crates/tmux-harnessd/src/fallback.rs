//! The state of a session that no hook reports: `working` while its
//! transcript keeps growing, `idle` once it has been quiet for a while.
//!
//! Hooks and backends always win: the registry asks this module only for
//! sessions with no state (never saw a hook event since the daemon started
//! following them) and for sessions whose state it set itself earlier.

use std::path::Path;
use std::time::{Duration, SystemTime};

use tmux_harness_core::state::State;

/// A transcript modified this recently means the agent is working.
pub const WORKING_WITHIN: Duration = Duration::from_secs(4);

/// A session the fallback marked `working` goes back to `idle` once its
/// transcript has been quiet this long. Longer than [`WORKING_WITHIN`], so a
/// model pause between two writes does not flicker the state.
pub const QUIET_FOR: Duration = Duration::from_secs(8);

pub fn modified(path: &str) -> Option<SystemTime> {
    Path::new(path).metadata().ok()?.modified().ok()
}

/// How long ago the transcript was modified; `None` when there is no file.
pub fn transcript_age(path: &str, now: SystemTime) -> Option<Duration> {
    let modified = modified(path)?;
    // A modification time in the future (clock skew) counts as just now
    Some(now.duration_since(modified).unwrap_or_default())
}

/// The state the transcript's age implies. `was_working`: the fallback set
/// `working` before. `None` means no opinion: the transcript is quiet and the
/// session was not working, so it keeps whatever state it has.
pub fn state_for(age: Duration, was_working: bool) -> Option<State> {
    if age <= WORKING_WITHIN || (was_working && age < QUIET_FOR) {
        Some(State::Working)
    } else if was_working {
        Some(State::Idle)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn secs(n: u64) -> Duration {
        Duration::from_secs(n)
    }

    #[test]
    fn growth_means_working_then_idle_after_quiet() {
        assert_eq!(state_for(secs(0), false), Some(State::Working));
        assert_eq!(state_for(WORKING_WITHIN, false), Some(State::Working));
        // Quiet and never working: no opinion
        assert_eq!(state_for(secs(5), false), None);
        assert_eq!(state_for(secs(3600), false), None);
        // Working with a short pause stays working, then goes idle
        assert_eq!(state_for(secs(5), true), Some(State::Working));
        assert_eq!(state_for(QUIET_FOR, true), Some(State::Idle));
    }

    #[test]
    fn age_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        assert_eq!(
            transcript_age(path.to_str().unwrap(), SystemTime::now()),
            None
        );
        std::fs::write(&path, "x").unwrap();
        let age = transcript_age(path.to_str().unwrap(), SystemTime::now()).unwrap();
        assert!(age < secs(5));
        let later = SystemTime::now() + secs(60);
        assert!(transcript_age(path.to_str().unwrap(), later).unwrap() >= secs(59));
    }
}
