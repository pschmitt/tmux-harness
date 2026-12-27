//! The model and the background tasks of a Claude Code transcript.
//!
//! `fixtures/activity/claude_tasks.jsonl` is synthetic: a model change, two
//! background commands (one completes, one fails), a monitor that a
//! `TaskStop` kills, a synchronous and an asynchronous subagent.

mod common;

use std::fs;

use serde_json::{Value, json};
use tmux_harness_core::activity::{TaskKind, TaskStatus};
use tmux_harness_core::model::AgentKind;
use tmux_harness_core::transcript::TranscriptParser;

fn parse(lines: &[&str]) -> TranscriptParser {
    let mut parser = TranscriptParser::new(
        AgentKind::Claude,
        tmux_harness_core::images::ImageStore::new(common::scratch_dir("activity")),
    );
    for line in lines {
        let value: Value = serde_json::from_str(line).unwrap();
        parser.ingest_value(&value, &mut Vec::new());
    }
    parser
}

fn fixture() -> String {
    fs::read_to_string(common::fixtures_dir().join("activity/claude_tasks.jsonl")).unwrap()
}

#[test]
fn the_fixture_gives_the_model_and_the_tasks() {
    let text = fixture();
    let lines: Vec<&str> = text.lines().collect();
    let parser = parse(&lines);
    let activity = parser.activity.snapshot();
    assert_eq!(activity.model.as_deref(), Some("model-two"));
    let by_id = |id: &str| activity.tasks.iter().find(|t| t.id == id).unwrap();

    let build = by_id("tu_build");
    assert_eq!(build.kind, TaskKind::Shell);
    assert_eq!(build.label, "Build everything");
    assert_eq!(build.status, TaskStatus::Completed);
    assert_eq!(build.ended_at.unwrap() - build.started_at, 59_000);

    assert_eq!(by_id("tu_test").label, "make test");
    assert_eq!(by_id("tu_test").status, TaskStatus::Failed);

    let watch = by_id("tu_watch");
    assert_eq!(watch.kind, TaskKind::Monitor);
    assert_eq!(watch.status, TaskStatus::Killed);

    let sync = by_id("tu_sync");
    assert_eq!(sync.status, TaskStatus::Completed);
    assert_eq!(sync.detail.as_deref(), Some("reviewer · small"));
    assert_eq!(sync.transcript.as_deref(), Some("agent_sync"));

    let launched = by_id("tu_async");
    assert_eq!(launched.status, TaskStatus::Running);
    assert_eq!(launched.detail.as_deref(), Some("explorer · model-two"));
    assert_eq!(launched.transcript.as_deref(), Some("agent_async"));
    assert_eq!(launched.ended_at, None);
}

#[test]
fn the_summary_puts_the_model_and_tasks_on_the_session() {
    use tmux_harness_core::model::SessionInfo;
    use tmux_harness_core::transcript::{SummaryFold, apply_summary};
    let text = fixture();
    let lines: Vec<&str> = text.lines().collect();
    let mut parser = parse(&[]);
    let mut fold = SummaryFold::default();
    for line in &lines {
        let value: Value = serde_json::from_str(line).unwrap();
        let mut items = Vec::new();
        parser.ingest_value(&value, &mut items);
        fold.ingest(&items);
        fold.set_activity(parser.activity.snapshot());
    }
    let mut session: SessionInfo = serde_json::from_value(json!({
        "id": "claude:s", "agent": "claude", "tmuxSession": "$1", "windowId": "@1",
        "windowIndex": 0, "windowName": "w", "paneId": "%1", "cwd": "/x",
        "transcriptPath": "",
    }))
    .unwrap();
    apply_summary(&mut session, Some(&fold.summary()));
    assert_eq!(session.model.as_deref(), Some("model-two"));
    assert_eq!(session.tasks.len(), 5);
    let wire = serde_json::to_value(&session).unwrap();
    assert_eq!(wire["model"], "model-two");
    assert_eq!(wire["tasks"].as_array().unwrap().len(), 5);
    // Without a transcript summary neither field is sent.
    apply_summary(&mut session, None);
    let wire = serde_json::to_value(&session).unwrap();
    assert!(wire.get("model").is_none() && wire.get("tasks").is_none());
}

#[test]
fn tasks_have_the_wire_shape_clients_read() {
    let text = fixture();
    let lines: Vec<&str> = text.lines().collect();
    let tasks = parse(&lines).activity.snapshot().tasks;
    let json = serde_json::to_value(&tasks).unwrap();
    let running = json
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "tu_async")
        .unwrap();
    assert_eq!(
        running,
        &json!({
            "id": "tu_async",
            "kind": "agent",
            "label": "Survey the docs",
            "detail": "explorer · model-two",
            "status": "running",
            "startedAt": 1_772_359_201_000u64,
            "stream": true, "transcript": "agent_async",
        })
    );
}

fn agy(fixture: &str) -> TranscriptParser {
    let path = common::fixtures_dir().join("transcripts/agy").join(fixture);
    let mut parser = TranscriptParser::new(
        AgentKind::Agy,
        tmux_harness_core::images::ImageStore::new(common::scratch_dir("activity-agy")),
    );
    for line in fs::read_to_string(path).unwrap().lines() {
        parser.ingest_value(&serde_json::from_str(line).unwrap(), &mut Vec::new());
    }
    parser
}

#[test]
fn agy_tasks_start_and_end() {
    let tasks = agy("tasks.jsonl").activity.snapshot().tasks;
    let by_label = |label: &str| tasks.iter().find(|t| t.label == label).unwrap();
    let build = by_label("Build the project");
    assert_eq!(build.kind, TaskKind::Shell);
    assert_eq!(build.status, TaskStatus::Completed);
    assert!(build.stream && build.file.as_ref().unwrap().ends_with("tasks/task-2.log"));
    assert_eq!(by_label("make test").status, TaskStatus::Failed);
    assert_eq!(by_label("make serve").status, TaskStatus::Killed);
    let timer = by_label("Look at the parts again");
    assert_eq!(timer.kind, TaskKind::Monitor);
    assert_eq!(timer.status, TaskStatus::Completed);
    assert!(!timer.stream);
    let first = by_label("Parts Checker 1");
    assert_eq!(first.kind, TaskKind::Agent);
    assert_eq!(first.detail.as_deref(), Some("research"));
    assert_eq!(first.status, TaskStatus::Completed);
    assert_eq!(first.transcript.as_deref(), Some(first.id.as_str()));
    assert!(first.stream);
    assert_eq!(by_label("Parts Checker 2").status, TaskStatus::Running);
}

#[test]
fn agy_takes_no_other_file_for_a_task() {
    let mut parser = TranscriptParser::new(
        AgentKind::Agy,
        tmux_harness_core::images::ImageStore::new(common::scratch_dir("activity-agy")),
    );
    let conversation = "11111111-1111-4111-8111-111111111111";
    let elsewhere = [
        "file:///etc/passwd",
        "file:///home/user/.ssh/task-1.log",
        "file:///b/11111111-1111-4111-8111-111111111111/.system_generated/tasks/../../secret.log",
        "file:///b/other/.system_generated/tasks/task-1.log",
    ];
    for (step, uri) in elsewhere.iter().enumerate() {
        let record = json!({"type": "GENERIC", "status": "RUNNING", "step_index": step,
            "content": format!("Tool is running as a background task with task id: \
                {conversation}/task-{step}\nTask logs are available at: {uri}")});
        parser.ingest_value(&record, &mut Vec::new());
    }
    let tasks = parser.activity.snapshot().tasks;
    assert_eq!(tasks.len(), elsewhere.len());
    assert!(tasks.iter().all(|t| !t.stream && t.file.is_none()));
}

#[test]
fn agy_kills_what_an_earlier_process_left_running() {
    let mut tasks = agy("tasks.jsonl").activity.snapshot().tasks;
    tmux_harness_core::activity::end_before(&mut tasks, u64::MAX);
    assert!(tasks.iter().all(|t| t.status != TaskStatus::Running));
}
