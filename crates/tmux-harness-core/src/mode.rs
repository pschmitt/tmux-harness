//! Claude Code's permission mode, read from the marker in its status line,
//! and the Shift-Tab cycle that switches it.
//!
//! The marker is the first segment of the footer under the composer:
//! `⏵⏵ accept edits on (shift+tab to cycle)`, `⏸ plan mode on (shift+tab to
//! cycle)`, `⏵⏵ bypass permissions on · 5 background tasks`; the default mode
//! shows `? for shortcuts` instead. Everything here is a pure function over
//! plain capture text (or a [`ModePort`]), tested without a tmux server.

use serde::{Deserialize, Serialize};

/// How many non-empty lines at the bottom of a capture are looked at.
const FOOTER_LINES: usize = 16;

/// The most Shift-Tab presses one switch may use. The cycle has three or four
/// stops, so this is never reached by an honest cycle.
pub const MAX_PRESSES: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionMode {
    /// Asks for everything that is not allowed.
    Default,
    /// `⏵⏵ accept edits on`
    AcceptEdits,
    /// `⏸ plan mode on`
    Plan,
    /// `⏵⏵ bypass permissions on`
    BypassPermissions,
    /// `⏵⏵ auto mode on`
    Auto,
}

impl PermissionMode {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "default" => Some(Self::Default),
            "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            "bypassPermissions" => Some(Self::BypassPermissions),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
            Self::BypassPermissions => "bypassPermissions",
            Self::Auto => "auto",
        }
    }

    /// The words of the status line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "accept edits",
            Self::Plan => "plan mode",
            Self::BypassPermissions => "bypass permissions",
            Self::Auto => "auto mode",
        }
    }
}

// Screen fallback: the hooks' `permission_mode` and the transcript's `permission-mode` records are
// the sources (`claude_facts`); the footer is read only while neither has told, and to start a
// Shift-Tab cycle. A custom status line hides the `? for shortcuts` marker of the default mode.
/// The mode the status line of a plain pane capture shows; `None` when the
/// footer is not visible (a short pane clips it, or a dialog covers it).
/// Only the segments of the last footer lines count, and a segment must
/// begin with the mode glyph, so the words in the conversation above never
/// match.
pub fn parse_permission_mode(text: &str) -> Option<PermissionMode> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(FOOTER_LINES);
    lines[start..]
        .iter()
        .rev()
        .find_map(|line| line.split('·').find_map(segment_mode))
}

fn segment_mode(segment: &str) -> Option<PermissionMode> {
    let segment = segment.trim();
    if segment.starts_with("? for shortcuts") {
        return Some(PermissionMode::Default);
    }
    let rest = segment.trim_start_matches(['⏵', '⏸', '▶']);
    if rest.len() == segment.len() {
        return None;
    }
    let rest = rest.trim_start().to_lowercase();
    let is = |prefix: &str| rest.starts_with(prefix);
    if is("accept edits on") {
        Some(PermissionMode::AcceptEdits)
    } else if is("plan mode on") {
        Some(PermissionMode::Plan)
    } else if is("bypass permissions on") {
        Some(PermissionMode::BypassPermissions)
    } else if is("auto mode on") || is("auto on") {
        Some(PermissionMode::Auto)
    } else if is("manual") || is("default mode") {
        Some(PermissionMode::Default)
    } else {
        None
    }
}

// Screen fallback: hooks and the transcript give the state; this is read for a session whose
// hooks are missing (the canary) and to refuse a mode switch while a turn runs.
/// Whether the screen shows a turn in progress: Claude's spinner line ends in
/// `esc to interrupt`. Only the bottom of the capture counts, and not the
/// composer line, so a draft that quotes the words does not match.
pub fn screen_shows_working(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let start = lines.len().saturating_sub(12);
    lines[start..].iter().any(|l| {
        !l.starts_with(['>', '❯', '›', '│']) && l.to_lowercase().contains("esc to interrupt")
    })
}

// ---------------------------------------------------------------------------
// The cycle

/// What [`cycle_to`] needs from the pane.
pub trait ModePort {
    /// A plain capture of the pane.
    fn capture(&mut self) -> Result<String, String>;
    /// One Shift-Tab.
    fn press(&mut self) -> Result<(), String>;
    /// Waits `ms` milliseconds between two captures after a press.
    fn wait(&mut self, ms: u64);
    /// Whether the port has a structured source for the mode (the transcript's
    /// `permission-mode` records): then a footer that is not visible is not an error.
    fn structured(&self) -> bool {
        false
    }
    /// The mode the structured source knows now (before any press).
    fn known_mode(&mut self) -> Option<PermissionMode> {
        None
    }
    /// The mode of a record that appeared since the last press, if one did.
    fn recorded_mode(&mut self) -> Option<PermissionMode> {
        None
    }
}

/// Why a switch stopped, with the last mode the status line showed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CycleError {
    pub reached: Option<PermissionMode>,
    pub reason: String,
}

fn fail(reached: Option<PermissionMode>, reason: impl Into<String>) -> CycleError {
    CycleError {
        reached,
        reason: reason.into(),
    }
}

/// How long to wait for the status line to redraw after a press, in steps: 3 s, as a busy machine
/// takes its time. Only a press that changes nothing waits it out.
const REDRAW_STEPS: u32 = 60;
const REDRAW_STEP_MS: u64 = 50;

/// Presses Shift-Tab until the status line shows `target`. The marker is
/// read again after every press; the presses are never counted blindly. It
/// stops at the target, when a mode comes round that this run saw before (the
/// target is not in the cycle: bypass is only offered when Claude was started
/// for it), when a press changes nothing, when the footer disappears, or
/// after [`MAX_PRESSES`] presses. The caller checked that the pane is idle
/// and shows no dialog.
pub fn cycle_to(
    port: &mut impl ModePort,
    target: PermissionMode,
) -> Result<PermissionMode, CycleError> {
    let first = port.capture().map_err(|e| fail(None, e))?;
    // The starting point is what the footer shows now (a switch the user made at the keyboard
    // may not be recorded anywhere yet); a hidden footer leaves the structured mode
    let mut current = parse_permission_mode(&first)
        .or_else(|| port.known_mode())
        .ok_or_else(|| {
            fail(
                None,
                "the permission mode is not visible in the status line",
            )
        })?;
    if current == target {
        return Ok(current);
    }
    let mut seen = vec![current];
    for presses in 1..=MAX_PRESSES {
        port.press().map_err(|e| fail(Some(current), e))?;
        // The redraw is not instant: wait for the marker to change
        let mut next = None;
        for _ in 0..REDRAW_STEPS {
            port.wait(REDRAW_STEP_MS);
            // The transcript records a switch within moments (when it does; see
            // `docs/design.md`): the record is read before the screen
            if let Some(mode) = port.recorded_mode()
                && mode != current
            {
                next = Some(mode);
                break;
            }
            let text = port.capture().map_err(|e| fail(Some(current), e))?;
            match parse_permission_mode(&text) {
                Some(mode) if mode != current => {
                    next = Some(mode);
                    break;
                }
                Some(_) => {}
                None if port.structured() => {}
                None => {
                    return Err(fail(
                        Some(current),
                        "the status line disappeared after Shift-Tab",
                    ));
                }
            }
        }
        let Some(mode) = next else {
            return Err(fail(Some(current), "Shift-Tab did not change the mode"));
        };
        current = mode;
        if current == target {
            return Ok(current);
        }
        if seen.contains(&current) {
            return Err(fail(
                Some(current),
                format!(
                    "{} is not in this session's Shift-Tab cycle",
                    target.label()
                ),
            ));
        }
        seen.push(current);
        if presses == MAX_PRESSES {
            break;
        }
    }
    Err(fail(
        Some(current),
        format!("{} not reached after {MAX_PRESSES} presses", target.label()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionMode::*;

    const DEFAULT: &str = "╭─────╮\n│ >   │\n╰─────╯\n  ? for shortcuts";
    const ACCEPT: &str = "╭─────╮\n│ >   │\n╰─────╯\n  ⏵⏵ accept edits on (shift+tab to cycle)";
    const PLAN: &str = "╭─────╮\n│ >   │\n╰─────╯\n  ⏸ plan mode on (shift+tab to cycle)";
    const BYPASS: &str = "────\n❯ \n────\n  ⏵⏵ bypass permissions on · 5 background tasks · ← 3 agents · ↓ to manage";
    const AUTO: &str = "────\n❯ \n────\n  ⏵⏵ auto mode on (shift+tab to cycle)";
    const CROPPED: &str = "────\n❯ \n────\n  Opus 5.5";

    #[test]
    fn the_marker_of_every_mode() {
        assert_eq!(parse_permission_mode(DEFAULT), Some(Default));
        assert_eq!(parse_permission_mode(ACCEPT), Some(AcceptEdits));
        assert_eq!(parse_permission_mode(PLAN), Some(Plan));
        assert_eq!(parse_permission_mode(BYPASS), Some(BypassPermissions));
        assert_eq!(parse_permission_mode(AUTO), Some(Auto));
        assert_eq!(parse_permission_mode(CROPPED), None);
        assert_eq!(parse_permission_mode(""), None);
    }

    #[test]
    fn the_marker_sits_among_other_footer_lines() {
        // A custom status line above, task panels below (Claude Code 2.1)
        let text = "────\n❯ \n────\n   WRK  Opus 5.5  proj  76% ctx\n  ⏵⏵ bypass permissions on · 5 background tasks\n\n  ◯ main\n  ◯ general-purpose  waiting on 1 shell";
        assert_eq!(parse_permission_mode(text), Some(BypassPermissions));
        // The mode is one of several segments
        let text = "────\n❯ \n────\n  ctrl+t to hide tasks · ⏸ plan mode on";
        assert_eq!(parse_permission_mode(text), Some(Plan));
    }

    #[test]
    fn words_in_the_conversation_are_not_the_marker() {
        let text = "⏺ Switch with accept edits on or plan mode on to review.\n  - bypass permissions on is risky\n────\n❯ \n────\n  Opus 5.5";
        assert_eq!(parse_permission_mode(text), None);
        // A marker scrolled far above the footer does not count
        let mut far = String::from("  ⏸ plan mode on\n");
        for i in 0..30 {
            far.push_str(&format!("line {i}\n"));
        }
        assert_eq!(parse_permission_mode(&far), None);
    }

    #[test]
    fn working_screen_is_the_spinner_line() {
        assert!(screen_shows_working(
            "● working\n✶ Forging… (10s · esc to interrupt)\n────\n❯ \n────\n  ⏵⏵ accept edits on"
        ));
        assert!(!screen_shows_working(DEFAULT));
        assert!(!screen_shows_working(
            "────\n❯ explain esc to interrupt\n────\n  ? for shortcuts"
        ));
    }

    #[test]
    fn mode_names_round_trip() {
        for m in [Default, AcceptEdits, Plan, BypassPermissions, Auto] {
            assert_eq!(PermissionMode::parse(m.as_str()), Some(m));
            assert_eq!(
                serde_json::to_value(m).unwrap(),
                serde_json::json!(m.as_str())
            );
        }
        assert_eq!(PermissionMode::parse("dontAsk"), None);
    }

    /// A pane whose footer follows a script: the capture after press N shows
    /// `screens[N]` (the last one repeats).
    struct Scripted {
        screens: Vec<&'static str>,
        presses: usize,
        waits: usize,
        /// Presses that the pane ignores (the footer redraws late or never).
        stuck: bool,
    }

    impl Scripted {
        fn new(screens: Vec<&'static str>) -> Self {
            Self {
                screens,
                presses: 0,
                waits: 0,
                stuck: false,
            }
        }
    }

    impl ModePort for Scripted {
        fn capture(&mut self) -> Result<String, String> {
            let i = if self.stuck { 0 } else { self.presses };
            Ok(self.screens[i.min(self.screens.len() - 1)].to_string())
        }
        fn press(&mut self) -> Result<(), String> {
            self.presses += 1;
            Ok(())
        }
        fn wait(&mut self, _ms: u64) {
            self.waits += 1;
        }
    }

    /// A pane whose footer never shows the mode (a custom status line hides it) but whose
    /// transcript records every switch.
    struct Recorded {
        modes: Vec<PermissionMode>,
        presses: usize,
    }

    impl ModePort for Recorded {
        fn capture(&mut self) -> Result<String, String> {
            Ok("────\n❯ \n────".into())
        }
        fn press(&mut self) -> Result<(), String> {
            self.presses += 1;
            Ok(())
        }
        fn wait(&mut self, _ms: u64) {}
        fn structured(&self) -> bool {
            true
        }
        fn known_mode(&mut self) -> Option<PermissionMode> {
            Some(self.modes[self.presses.min(self.modes.len() - 1)])
        }
        fn recorded_mode(&mut self) -> Option<PermissionMode> {
            (self.presses > 0).then(|| self.modes[self.presses.min(self.modes.len() - 1)])
        }
    }

    #[test]
    fn the_transcript_record_is_read_before_the_screen() {
        let mut port = Recorded {
            modes: vec![Default, AcceptEdits, Plan],
            presses: 0,
        };
        assert_eq!(cycle_to(&mut port, Plan), Ok(Plan));
        assert_eq!(port.presses, 2);
    }

    #[test]
    fn cycles_until_the_target_and_reads_after_every_press() {
        let mut port = Scripted::new(vec![DEFAULT, ACCEPT, PLAN]);
        assert_eq!(cycle_to(&mut port, Plan), Ok(Plan));
        assert_eq!(port.presses, 2);
    }

    #[test]
    fn no_press_when_already_there() {
        let mut port = Scripted::new(vec![PLAN]);
        assert_eq!(cycle_to(&mut port, Plan), Ok(Plan));
        assert_eq!(port.presses, 0);
    }

    #[test]
    fn a_target_outside_the_cycle_stops_on_the_repeat() {
        let mut port = Scripted::new(vec![DEFAULT, ACCEPT, PLAN, DEFAULT, ACCEPT]);
        let err = cycle_to(&mut port, BypassPermissions).unwrap_err();
        assert_eq!(err.reached, Some(Default));
        assert!(err.reason.contains("not in this session's"), "{err:?}");
        // Back at the start after three presses: not a fourth
        assert_eq!(port.presses, 3);
    }

    #[test]
    fn a_press_that_changes_nothing_is_an_error_not_a_loop() {
        let mut port = Scripted::new(vec![DEFAULT]);
        port.stuck = true;
        let err = cycle_to(&mut port, Plan).unwrap_err();
        assert_eq!(err.reached, Some(Default));
        assert!(err.reason.contains("did not change"), "{err:?}");
        assert_eq!(port.presses, 1);
        assert_eq!(port.waits, REDRAW_STEPS as usize);
    }

    #[test]
    fn a_vanishing_footer_stops_the_cycle() {
        let mut port = Scripted::new(vec![DEFAULT, CROPPED]);
        let err = cycle_to(&mut port, Plan).unwrap_err();
        assert_eq!(err.reached, Some(Default));
        assert!(err.reason.contains("disappeared"), "{err:?}");
        assert_eq!(port.presses, 1);

        // And a footer that was never visible costs no key at all
        let mut port = Scripted::new(vec![CROPPED, ACCEPT]);
        let err = cycle_to(&mut port, Plan).unwrap_err();
        assert_eq!(err.reached, None);
        assert_eq!(port.presses, 0);
    }

    #[test]
    fn a_four_stop_cycle_reaches_bypass() {
        let mut port = Scripted::new(vec![DEFAULT, ACCEPT, PLAN, AUTO, BYPASS]);
        assert_eq!(
            cycle_to(&mut port, BypassPermissions),
            Ok(BypassPermissions)
        );
        assert_eq!(port.presses, 4);
    }
}
