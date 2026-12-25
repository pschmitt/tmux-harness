//! Golden tests for the pane-capture parsers.
//!
//! Every `tests/fixtures/screens/<agent>/<case>.txt` is analysed like a live `capture-pane -e`
//! and compared with `<case>.expected.json`. In the fixtures the two characters `\e` stand for
//! the ESC byte, so colour codes can be written in a readable way.
//! Regenerate the goldens with `UPDATE_GOLDEN=1 cargo test`.

mod common;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use tmux_harness_core::images::ImageStore;
use tmux_harness_core::tmux::{
    PaneCursor, detect_open_modal_from_capture, read_composer, snapshot_from_capture,
    snapshot_from_capture_at,
};
use tmux_harness_core::transcript::detect_quick_options;

use common::{assert_no_failures, check_golden, fixture_files, fixtures_dir, golden_path};

fn store() -> ImageStore {
    ImageStore::new(common::scratch_dir("screens"))
}

fn load_capture(path: &Path) -> String {
    fs::read_to_string(path).unwrap().replace("\\e", "\x1b")
}

fn describe_screen(path: &Path) -> Value {
    let raw = load_capture(path);
    let images = store();
    let snap = snapshot_from_capture(&raw, (None, None), true, &images);

    // Without the draft request nothing about the composer may be reported.
    let no_draft = snapshot_from_capture(&raw, (None, None), false, &images);
    assert!(no_draft.draft.is_none() && no_draft.attachments.is_empty());
    assert_eq!(no_draft.modal, snap.modal);
    assert_eq!(no_draft.pane_error, snap.pane_error);

    let mut out = json!({
        "modal": snap.modal,
        "paneError": snap.pane_error,
        "draft": snap.draft,
        "attachments": snap.attachments,
    });
    // Only captures that show a dialog carry the key.
    if let Some(dialog) = snap.dialog {
        out["dialog"] = serde_json::to_value(dialog).unwrap();
    }
    out
}

fn run_agent(agent: &str, min_cases: usize) {
    let files = fixture_files(&fixtures_dir().join("screens").join(agent), "txt");
    assert!(
        files.len() >= min_cases,
        "expected at least {min_cases} {agent} screen fixtures, found {}",
        files.len()
    );
    let mut failures = Vec::new();
    for path in files {
        if let Err(e) = check_golden(&golden_path(&path), &describe_screen(&path)) {
            failures.push(e);
        }
    }
    assert_no_failures(failures);
}

#[test]
fn claude_screens_match_goldens() {
    run_agent("claude", 8);
}

#[test]
fn codex_screens_match_goldens() {
    run_agent("codex", 5);
}

#[test]
fn agy_screens_match_goldens() {
    run_agent("agy", 4);
}

#[test]
fn opencode_screens_match_goldens() {
    run_agent("opencode", 2);
}

/// The composer of a capture as the send path reads it: dim text (a placeholder, a suggestion)
/// is never typed text, a collapsed paste stays a marker, bash mode has its own prefix, and the
/// queued banner is reported. `draft` is what the app is told.
#[test]
fn composer_screens_match_goldens() {
    let files = fixture_files(&fixtures_dir().join("screens").join("composer"), "txt");
    assert!(files.len() >= 9, "composer fixtures are missing");
    let mut failures = Vec::new();
    for path in files {
        let raw = load_capture(&path);
        let c = read_composer(&raw, None, 40).expect("a composer");
        let snap = snapshot_from_capture(&raw, (None, None), true, &store());
        let actual = json!({
            "prefix": c.prefix.to_string(),
            "text": c.text,
            "placeholder": c.placeholder,
            "typed": c.typed(),
            "draft": snap.draft,
            "queued": snap.queued,
        });
        if let Err(e) = check_golden(&golden_path(&path), &actual) {
            failures.push(e);
        }
    }
    assert_no_failures(failures);
}

/// The question whether to trust the folder has a `›` of its own: a first message must not be
/// taken for something that can be typed there.
#[test]
fn a_question_at_the_start_is_no_composer() {
    let path = fixtures_dir().join("screens/codex/dialog_trust_folder_0_180.txt");
    assert!(read_composer(&load_capture(&path), None, 40).is_none());
}

/// Cases for `detect_quick_options`: the numbered, yes/no and approve/deny fallbacks.
#[test]
fn quick_options_match_goldens() {
    let dir = fixtures_dir().join("quick_options");
    let cases_path = dir.join("cases.json");
    let cases: Value = serde_json::from_str(&fs::read_to_string(&cases_path).unwrap()).unwrap();
    let mut out = serde_json::Map::new();
    for case in cases.as_array().unwrap() {
        let field = |k: &str| case.get(k).and_then(Value::as_str);
        let options = detect_quick_options(field("state"), field("prompt"), field("lastAssistant"));
        out.insert(
            field("name").unwrap().to_string(),
            serde_json::to_value(options).unwrap(),
        );
    }
    check_golden(&dir.join("cases.expected.json"), &Value::Object(out))
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Claude's pickers mark the selected row with `❯`; that must not count as the composer.
#[test]
fn claude_picker_with_selection_cursor_is_a_modal() {
    let path = fixtures_dir().join("screens/regressions/claude_model_picker_cursor.txt");
    assert_eq!(
        detect_open_modal_from_capture(&load_capture(&path)).as_deref(),
        Some("Select model")
    );
}

/// Approval dialogs are found at the bottom of the pane, and only there.
#[test]
fn dialogs_are_detected_only_when_they_are_open() {
    let dir = fixtures_dir().join("screens");
    let dialog = |path: &str| {
        let raw = load_capture(&dir.join(path));
        let snap = snapshot_from_capture(&raw, (None, None), true, &store());
        snap.dialog
    };
    for open in [
        "claude/dialog_bash_2_1_346.txt",
        "claude/dialog_edit_2_1_346.txt",
        "claude/dialog_bash_dont_ask_2_1_346.txt",
        "claude/dialog_bash_cursor_on_2_2_1_346.txt",
        "claude/permission_bash.txt",
        "claude/dialog_bash_subagent_named_session_2_1_354.txt",
        "codex/approval_prompt.txt",
    ] {
        assert!(dialog(open).is_some(), "{open}: no dialog found");
    }
    for closed in [
        "claude/plain_numbered_list.txt",
        "claude/plain_output.txt",
        "claude/idle_draft.txt",
        "claude/ask_user_question.txt",
        "codex/model_picker.txt",
        "codex/resume_picker.txt",
        "regressions/claude_model_picker_cursor.txt",
    ] {
        assert!(dialog(closed).is_none(), "{closed}: dialog found");
    }
}

/// Claude's hint while prompts are queued is no draft: the pane reports the
/// queue instead.
#[test]
fn queued_messages_hint_is_not_a_draft() {
    let rule = "─".repeat(40);
    let raw = format!(
        "● Working on it\n\n{rule}\n❯ Press up to edit queued messages\n{rule}\n  ⏵⏵ accept edits on\n"
    );
    let snap = snapshot_from_capture(&raw, (None, None), true, &store());
    assert!(snap.draft.is_none(), "draft: {:?}", snap.draft);
    assert!(snap.queued);

    let idle = format!("● Done\n\n{rule}\n❯ fix the bug\n{rule}\n");
    let snap = snapshot_from_capture(&idle, (None, None), true, &store());
    assert_eq!(snap.draft.as_deref(), Some("fix the bug"));
    assert!(!snap.queued);
}

/// `capture-pane` strips the spaces a line ends with; the draft gets them back from the cursor,
/// which stands behind the last typed character.
#[test]
fn draft_keeps_its_trailing_spaces() {
    let rule = "─".repeat(40);
    let screen = format!("● Done\n\n{rule}\n❯ fix the\n{rule}\n  ? for shortcuts\n");
    let draft = |cursor: Option<PaneCursor>| {
        snapshot_from_capture_at(&screen, cursor, (None, None), true, &store()).draft
    };
    let at = |x, y, pane_height| Some(PaneCursor { x, y, pane_height });

    assert_eq!(draft(None).as_deref(), Some("fix the"));
    assert_eq!(draft(at(9, 3, 6)).as_deref(), Some("fix the"));
    assert_eq!(draft(at(10, 3, 6)).as_deref(), Some("fix the "));
    assert_eq!(draft(at(12, 3, 6)).as_deref(), Some("fix the   "));
    // The capture reaches back into the scrollback: the row counts from the pane's top.
    let with_history = format!("old 1\nold 2\n{screen}");
    let snap = snapshot_from_capture_at(&with_history, at(10, 3, 6), (None, None), true, &store());
    assert_eq!(snap.draft.as_deref(), Some("fix the "));
    // The cursor in the middle of the text, on another row, or off the pane adds nothing.
    assert_eq!(draft(at(5, 3, 6)).as_deref(), Some("fix the"));
    assert_eq!(draft(at(10, 5, 6)).as_deref(), Some("fix the"));
    assert_eq!(draft(at(10, 9, 6)).as_deref(), Some("fix the"));
    assert_eq!(draft(at(10, 3, 99)).as_deref(), Some("fix the"));
}

#[test]
fn multiline_draft_keeps_the_trailing_spaces_of_its_last_line() {
    let rule = "─".repeat(40);
    let screen = format!("{rule}\n❯ first line\n  second\n{rule}\n");
    let cursor = Some(PaneCursor {
        x: 10,
        y: 2,
        pane_height: 4,
    });
    let snap = snapshot_from_capture_at(&screen, cursor, (None, None), true, &store());
    assert_eq!(snap.draft.as_deref(), Some("first line\nsecond  "));
}

/// An empty input line stays empty however far the cursor stands from its prompt.
#[test]
fn empty_input_line_is_no_draft_at_any_cursor() {
    let rule = "─".repeat(40);
    let screen = format!("{rule}\n❯ \n{rule}\n");
    let cursor = Some(PaneCursor {
        x: 4,
        y: 1,
        pane_height: 3,
    });
    let snap = snapshot_from_capture_at(&screen, cursor, (None, None), true, &store());
    assert!(snap.draft.is_none());
}

/// Claude's "run in background" hint marks a foreground command, in any case, with or without
/// parentheses, inside tmux ("twice"), after the first press ("again") and wrapped over lines;
/// idle screens and a stale hint high up in the scrollback do not count.
#[test]
fn background_hint_is_detected_on_the_screen() {
    let rule = "─".repeat(40);
    let can = |body: &str| {
        let raw = format!("{body}\n\n{rule}\n❯ \n{rule}\n  ⏵⏵ accept edits on\n");
        snapshot_from_capture(&raw, (None, None), true, &store()).can_background
    };
    for shown in [
        "● Bash(sleep 600)\n  ⎿  Running… (12s · ctrl+b to run in background)",
        "● Bash(sleep 600)\n  ⎿  Running… (ctrl+b to run in background)",
        "● Bash(make)\n  ⎿  Running… ctrl+b to run in background",
        "● Bash(make)\n  ⎿  Running… (CTRL+B TO RUN IN BACKGROUND)",
        "● Bash(make)\n  ⎿  Running… (3s · ctrl+b ctrl+b (twice) to run in background)",
        "● Bash(make)\n  ⎿  Running… Press Ctrl-B again to run in background",
        // wrapped on a narrow pane
        "● Bash(make)\n  ⎿  Running… (3s · ctrl+b to run\n     in background)",
        "● Bash(make)\n  ⎿  Running… (3s · ctrl+b to run in\n     background)",
        "● Bash(make)\n  ⎿  Running… (3s · ctrl+b\n     to run in background)",
        // agy's hint (from its binary, not a captured screen)
        "● run_command(make)\n  Press ctrl+b to send a long task to the background.",
        // with colour codes
        "● Bash(make)\n  ⎿  \x1b[2mRunning… (3s · ctrl+b to run in background)\x1b[0m",
    ] {
        assert!(can(shown), "no hint found in:\n{shown}");
    }
    for hidden in [
        "● Done\n  ⎿  Finished in 3s",
        "● Bash(make)\n  ⎿  Running in the background (bash_1)",
        "● Use run in background for slow commands",
        "● Run it in the background with the tool option",
    ] {
        assert!(!can(hidden), "hint found in:\n{hidden}");
    }
    // Far above the last screen rows the hint is stale
    let stale = format!(
        "● Bash(make)\n  ⎿  Running… (ctrl+b to run in background)\n{}",
        "x\n".repeat(30)
    );
    assert!(!can(&stale), "stale hint found");
}

/// Claude's "Compacting conversation…" status line, behind any spinner glyph and with or without
/// the timer; prose that mentions compaction, the finished notice and a stale line do not count.
#[test]
fn compaction_is_detected_on_the_screen() {
    let rule = "─".repeat(40);
    let compacting = |body: &str| {
        let raw = format!("{body}\n\n{rule}\n❯ \n{rule}\n  ⏵⏵ accept edits on\n");
        snapshot_from_capture(&raw, (None, None), true, &store()).compacting
    };
    for shown in [
        "✶ Compacting conversation… (6m 20s · ↓ 5.2k tokens)\n  ⎿  Tip: esc twice to rewind",
        "✢ Compacting conversation… (12s · ↓ 300 tokens)",
        "· Compacting conversation…",
        "✻ Compacting conversation...",
        "✽ Compacting conversation",
        "* Compacting conversation… (3s)",
        "● Done\n\n\x1b[38;5;174m✳\x1b[39m Compacting conversation… (1s)",
    ] {
        assert!(compacting(shown), "not detected in:\n{shown}");
    }
    for hidden in [
        "● Working\n  ⎿  Tip: esc twice to rewind",
        "● Compacting conversation… is what the status line says",
        "● The status line reads Compacting conversation… while it runs",
        "  Compacting conversation… (a continuation line of prose)",
        "- Compacting conversation… (a list item)",
        "> Compacting conversation…",
        "✻ Conversation compacted (ctrl+o for history)",
        "✶ Compacting context for the build",
    ] {
        assert!(!compacting(hidden), "detected in:\n{hidden}");
    }
    let stale = format!("✶ Compacting conversation… (6s)\n{}", "x\n".repeat(30));
    assert!(!compacting(&stale), "stale line found");
}

/// While agy's question form stands in the place of the composer, a message in the chat above it
/// (between agy's short rule and the form's) is not a draft.
#[test]
fn a_message_above_a_question_form_is_no_draft() {
    let (short, rule) = ("─".repeat(60), "─".repeat(134));
    let chat = format!(
        "{short}\n> Watch the inbox, and carry on\n  with the request.\n\n? Which colour?\n"
    );
    let draft = |raw: &str| snapshot_from_capture(raw, (None, None), true, &store()).draft;
    let form = format!(
        "{chat}Question\n{rule}\nQuestion 1/2: Which colour?\n> 1. Red\n  2. Blue\n  ↑/↓ Navigate · enter Select · esc Skip\nesc to cancel\n"
    );
    assert_eq!(draft(&form), None);
    let typed = format!("{chat}\n{rule}\n> my words\n{rule}\n? for shortcuts\n");
    assert_eq!(draft(&typed).as_deref(), Some("my words"));
}
