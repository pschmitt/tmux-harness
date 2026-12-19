//! Golden tests for the permission-mode marker and the working spinner:
//! every `tests/fixtures/screens/modes/<case>.txt` is a plain pane capture
//! and `<case>.expected.json` the mode and spinner it shows.
//! Regenerate with `UPDATE_GOLDEN=1 cargo test`.

mod common;

use std::fs;

use serde_json::json;
use tmux_harness_core::mode::{parse_permission_mode, screen_shows_working};

use common::{assert_no_failures, check_golden, fixture_files, fixtures_dir, golden_path};

#[test]
fn mode_screens_match_goldens() {
    let files = fixture_files(&fixtures_dir().join("screens/modes"), "txt");
    assert!(files.len() >= 8, "found {} mode fixtures", files.len());
    let mut failures = Vec::new();
    for path in files {
        let text = fs::read_to_string(&path).unwrap();
        let actual = json!({
            "mode": parse_permission_mode(&text),
            "working": screen_shows_working(&text),
        });
        if let Err(e) = check_golden(&golden_path(&path), &actual) {
            failures.push(e);
        }
    }
    assert_no_failures(failures);
}

/// What the goldens must say, whatever they were regenerated to: the marker
/// of each mode, nothing for a clipped footer or words in the conversation.
#[test]
fn the_fixtures_name_the_expected_modes() {
    let dir = fixtures_dir().join("screens/modes");
    let mode = |name: &str| {
        let text = fs::read_to_string(dir.join(name)).unwrap();
        parse_permission_mode(&text).map(|m| m.as_str())
    };
    assert_eq!(mode("default.txt"), Some("default"));
    assert_eq!(mode("accept_edits.txt"), Some("acceptEdits"));
    assert_eq!(mode("plan_mode.txt"), Some("plan"));
    assert_eq!(mode("auto_mode.txt"), Some("auto"));
    assert_eq!(mode("bypass_with_panels.txt"), Some("bypassPermissions"));
    assert_eq!(mode("working_accept_edits.txt"), Some("acceptEdits"));
    assert_eq!(mode("footer_clipped.txt"), None);
    assert_eq!(mode("words_in_the_conversation.txt"), None);
}
