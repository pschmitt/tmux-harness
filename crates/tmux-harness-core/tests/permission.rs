//! Dialogs and hook output built from recorded `PermissionRequest` payloads.

use std::fs;

use serde_json::{Map, Value, json};
use tmux_harness_core::model::{Dialog, QuestionAnswer};
use tmux_harness_core::permission::{
    answer_text, answered_input, hook_output, question_dialog, questions, request_dialog,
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
    assert_eq!(
        d.detail,
        ["ls", "Description: List files in current directory"]
    );
    assert_eq!(labels(&d), [("1", "Allow"), ("2", "Deny")]);
    assert!(d.options[0].selected && !d.options[1].selected);
}

#[test]
fn a_long_command_is_shown_whole() {
    let mut command: Vec<String> = (0..60).map(|i| format!("echo {i}")).collect();
    command.push(format!("echo {} && rm -rf build", "x".repeat(900)));
    let event = json!({"tool_name": "Bash", "agent_id": "a1", "agent_type": "fork",
        "tool_input": {"command": command.join("\n"), "description": "Commit and\npush"}});
    let d = request_dialog(&event).unwrap();
    assert_eq!(
        d.title.as_deref(),
        Some("Bash command · from the fork agent")
    );
    assert_eq!(d.detail[..61], command[..]);
    assert_eq!(d.detail[61..], ["Description: Commit and push"]);
}

#[test]
fn a_cut_command_says_so() {
    let command = format!("{}\nrm -rf build", "é".repeat(32_000));
    let event = json!({"tool_name": "Bash", "tool_input": {"command": command}});
    let d = request_dialog(&event).unwrap();
    assert_eq!(d.detail.len(), 2);
    assert_eq!(
        d.detail[1],
        "… 13 more characters are not shown here: read them in the terminal"
    );
}

#[test]
fn webfetch_shows_the_url() {
    let d = request_dialog(&payload("permission_webfetch_subagent")).unwrap();
    // A subagent asks: the title names it
    assert_eq!(d.title.as_deref(), Some("Fetch · from the web-fetch agent"));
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
    // The flat fields are the first question's; the structured list rides along
    assert_eq!(
        Dialog {
            questions: Vec::new(),
            ..d.clone()
        },
        question_dialog(&qs[0])
    );
    assert_eq!(d.questions.len(), 1);
    let q = &d.questions[0];
    assert_eq!(q.header.as_deref(), Some("Color"));
    assert!(!q.multi_select);
    assert_eq!(
        (q.options[1].key.as_str(), q.options[1].label.as_str()),
        ("2", "Blue")
    );
    assert_eq!(q.options[1].description, "Choose blue");
}

#[test]
fn multiselect_is_structured_too() {
    let event = payload("permission_ask_multiselect");
    let d = request_dialog(&event).unwrap();
    assert!(d.questions[0].multi_select);
    assert!(questions(&event).unwrap()[0].multi_select);
    let json = serde_json::to_value(&d).unwrap();
    assert_eq!(json["questions"][0]["multiSelect"], true);
    assert_eq!(json["questions"][0]["options"][0]["key"], "1");
    assert!(
        json["questions"][0]["options"][0]
            .get("recommended")
            .is_none()
    );
}

fn ask(questions: Value) -> Value {
    json!({"tool_name": "AskUserQuestion", "tool_input": {"questions": questions}})
}

#[test]
fn recommended_suffix_is_a_flag() {
    let event = ask(
        json!([{"question": "Q?", "header": "H", "multiSelect": false,
        "options": [
            {"label": "Apply (Recommended)", "description": "now"},
            {"label": "Wait", "description": ""},
            {"label": "(Recommended)", "description": ""}]}]),
    );
    let d = request_dialog(&event).unwrap();
    let o = &d.questions[0].options;
    assert_eq!((o[0].label.as_str(), o[0].recommended), ("Apply", true));
    assert_eq!((o[1].label.as_str(), o[1].recommended), ("Wait", false));
    // Nothing left of the label: not a suffix
    assert_eq!(
        (o[2].label.as_str(), o[2].recommended),
        ("(Recommended)", false)
    );
    // The answer names Claude's own label, suffix included
    let qs = questions(&event).unwrap();
    let a = QuestionAnswer {
        question: 0,
        options: vec!["1".into()],
        text: None,
    };
    assert_eq!(answer_text(&qs[0], &a).unwrap(), "Apply (Recommended)");
}

#[test]
fn answer_text_encodings() {
    let event = ask(json!([
        {"question": "One?", "multiSelect": false, "options": [{"label": "A"}, {"label": "B"}]},
        {"question": "Many?", "multiSelect": true,
         "options": [{"label": "X"}, {"label": "Y"}, {"label": "Z"}]}]));
    let qs = questions(&event).unwrap();
    let pick = |q: usize, keys: &[&str], text: Option<&str>| QuestionAnswer {
        question: q,
        options: keys.iter().map(|k| k.to_string()).collect(),
        text: text.map(str::to_string),
    };
    // A multi-select answer: the labels in option order, joined with ", "
    assert_eq!(
        answer_text(&qs[1], &pick(1, &["3", "1"], None)).unwrap(),
        "X, Z"
    );
    assert_eq!(answer_text(&qs[1], &pick(1, &["2"], None)).unwrap(), "Y");
    assert_eq!(
        answer_text(&qs[0], &pick(0, &[], Some(" /tmp/a.png why "))).unwrap(),
        "/tmp/a.png why"
    );
    for bad in [
        pick(0, &["1", "2"], None),
        pick(0, &["3"], None),
        pick(0, &["x"], None),
        pick(0, &[], None),
        pick(0, &[], Some("  ")),
        pick(0, &["1"], Some("both")),
    ] {
        assert!(answer_text(&qs[0], &bad).is_err(), "{bad:?}");
    }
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
