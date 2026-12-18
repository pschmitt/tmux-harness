//! Dialogs and hook output built from recorded `PermissionRequest` payloads.

use std::fs;

use serde_json::{Map, Value, json};
use tmux_harness_core::permission::{
    answered_input, hook_output, question_dialog, questions, request_dialog,
};

fn payload(name: &str) -> Value {
    let path = format!(
        "{}/tests/fixtures/hooks/claude/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn labels(d: &tmux_harness_core::model::Dialog) -> Vec<(&str, &str)> {
    d.options
        .iter()
        .map(|o| (o.key.as_str(), o.label.as_str()))
        .collect()
}

#[test]
fn bash_shows_the_command() {
    let d = request_dialog(&payload("permission_bash")).unwrap();
    assert_eq!(d.title.as_deref(), Some("Bash command"));
    assert_eq!(d.question, "Do you want to proceed?");
    assert_eq!(d.detail, ["ls"]);
    assert_eq!(labels(&d), [("1", "Allow"), ("2", "Deny")]);
    assert!(d.options[0].selected && !d.options[1].selected);
}

#[test]
fn webfetch_shows_the_url() {
    let d = request_dialog(&payload("permission_webfetch_subagent")).unwrap();
    assert_eq!(d.title.as_deref(), Some("Fetch"));
    assert_eq!(d.detail, ["https://example.com"]);
}

#[test]
fn edit_shows_file_and_summary() {
    let d = request_dialog(&payload("permission_edit")).unwrap();
    assert_eq!(d.title.as_deref(), Some("Edit file"));
    assert_eq!(d.detail, ["/home/user/project/src/main.rs", "-1 +3 lines"]);
}

#[test]
fn mcp_tool_names_the_server() {
    let d = request_dialog(&payload("permission_mcp")).unwrap();
    assert_eq!(d.title.as_deref(), Some("github: create_issue"));
    assert_eq!(d.detail.len(), 1);
    assert!(d.detail[0].contains("\"title\":\"Bug\""));
}

#[test]
fn question_options_are_the_answers() {
    let event = payload("permission_ask_user_question");
    let d = request_dialog(&event).unwrap();
    assert_eq!(d.title.as_deref(), Some("Color"));
    assert_eq!(d.question, "Which color do you prefer: red or blue?");
    assert_eq!(labels(&d), [("1", "Red"), ("2", "Blue")]);
    assert_eq!(d.detail, ["Red: Choose red", "Blue: Choose blue"]);
    let qs = questions(&event).unwrap();
    assert_eq!(question_dialog(&qs[0]), d);
}

#[test]
fn multiselect_is_left_to_the_tui() {
    assert!(request_dialog(&payload("permission_ask_multiselect")).is_none());
}

#[test]
fn hook_output_shapes() {
    assert_eq!(
        hook_output(true, None, None),
        json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest",
            "decision": {"behavior": "allow"}}})
    );
    assert_eq!(
        hook_output(false, Some("Denied from the phone."), None)["hookSpecificOutput"]["decision"],
        json!({"behavior": "deny", "message": "Denied from the phone."})
    );
    let event = payload("permission_ask_user_question");
    let mut answers = Map::new();
    answers.insert(
        "Which color do you prefer: red or blue?".into(),
        json!("Blue"),
    );
    let input = answered_input(&event["tool_input"], &answers);
    assert_eq!(
        input["answers"]["Which color do you prefer: red or blue?"],
        "Blue"
    );
    assert_eq!(input["questions"], event["tool_input"]["questions"]);
    let out = hook_output(true, None, Some(input));
    assert_eq!(
        out["hookSpecificOutput"]["decision"]["updatedInput"]["answers"]["Which color do you prefer: red or blue?"],
        "Blue"
    );
}
