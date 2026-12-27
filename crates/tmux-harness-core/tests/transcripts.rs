//! Golden tests for the transcript parsers.
//!
//! Every `tests/fixtures/transcripts/<agent>/<case>.jsonl` is parsed and compared with
//! `<case>.expected.json`. Regenerate the goldens with `UPDATE_GOLDEN=1 cargo test`.

mod common;

use std::fs;
use std::path::Path;

use serde_json::{Value, json};
use tmux_harness_core::images::ImageStore;
use tmux_harness_core::model::{AgentKind, ChatItem, SessionInfo};
use tmux_harness_core::transcript::{SummaryFold, TranscriptParser, apply_summary};

use common::{assert_no_failures, check_golden, fixture_files, fixtures_dir, golden_path};

fn store(name: &str) -> ImageStore {
    ImageStore::new(common::scratch_dir(name))
}

fn items_json(items: &[ChatItem]) -> Value {
    serde_json::to_value(items).unwrap()
}

/// End offset of every newline-terminated line in `data` (a partial last line has none).
fn line_ends(data: &[u8]) -> Vec<u64> {
    data.iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i as u64 + 1)
        .collect()
}

/// Items emitted per complete line, ingested one line at a time: the reference for replay.
fn per_line_emitted(kind: AgentKind, data: &[u8]) -> Vec<(u64, Vec<ChatItem>)> {
    let mut parser = TranscriptParser::new(kind, store("reference"));
    let mut out = Vec::new();
    let mut end = 0u64;
    for line in data.split_inclusive(|b| *b == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        end += line.len() as u64;
        let mut emitted = Vec::new();
        let text = String::from_utf8_lossy(line);
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && let Ok(value) = serde_json::from_str::<Value>(trimmed)
        {
            parser.ingest_value(&value, &mut emitted);
        }
        out.push((end, emitted));
    }
    out
}

fn session_for(kind: AgentKind, path: &Path, state: &str, prompt: Option<&str>) -> SessionInfo {
    SessionInfo {
        id: format!("{}:00000000-0000-4000-8000-000000000001", kind.as_str()),
        agent: kind,
        tmux_session: "main".into(),
        tmux_session_name: "main".into(),
        window_id: "@1".into(),
        window_index: 0,
        window_name: "agent".into(),
        pane_id: "%1".into(),
        cwd: "/home/user/project".into(),
        state: Some(state.into()),
        since: None,
        prompt: prompt.map(str::to_string),
        transcript_path: path.to_string_lossy().into_owned(),
        title: None,
        last_snippet: None,
        options: Vec::new(),
        dialog: None,
        model: None,
        tasks: Vec::new(),
        artifacts: Vec::new(),
        look: Default::default(),
        live: Default::default(),
        panels: Vec::new(),
        process: None,
    }
}

/// The title, snippet and options of a session from one full parse of its transcript (the daemon
/// keeps them current incrementally; the goldens pin the same fold and `apply_summary`).
fn summarize_session(session: &mut SessionInfo, images: &ImageStore) {
    let mut summary = None;
    if !session.transcript_path.is_empty() {
        let mut parser =
            TranscriptParser::new(session.agent, images.clone()).with_session_id(&session.id);
        if parser.read_new(Path::new(&session.transcript_path)).is_ok() {
            let mut fold = SummaryFold::default();
            fold.ingest(&parser.items);
            fold.set_activity(parser.activity.snapshot());
            summary = Some(fold.summary());
        }
    }
    apply_summary(session, summary.as_ref());
}

fn summaries_json(kind: AgentKind, path: &Path) -> Value {
    let images = store("summary");
    let variants: [(&str, &str, Option<&str>); 3] = [
        ("idle", "idle", None),
        ("working", "working", None),
        (
            "waiting_numbered",
            "waiting",
            Some("Which one?\n1. Keep it simple\n2. Do the full thing"),
        ),
    ];
    let mut out = serde_json::Map::new();
    for (name, state, prompt) in variants {
        let mut session = session_for(kind, path, state, prompt);
        summarize_session(&mut session, &images);
        out.insert(
            name.into(),
            json!({
                "title": session.title,
                "lastSnippet": session.last_snippet,
                "options": session.options,
            }),
        );
    }
    // Waiting without numbered options falls back to approve/deny.
    let mut session = session_for(kind, path, "waiting", Some("Allow this command?"));
    summarize_session(&mut session, &images);
    out.insert(
        "waiting_plain".into(),
        json!({
            "title": session.title,
            "lastSnippet": session.last_snippet,
            "options": session.options,
        }),
    );
    Value::Object(out)
}

/// Parse one JSONL fixture file the way the daemon does and describe the result.
fn describe_file_fixture(kind: AgentKind, path: &Path) -> Value {
    let data = fs::read(path).unwrap();
    let file_len = data.len() as u64;

    let mut parser = TranscriptParser::new(kind, store("golden"));
    let emitted = parser.read_new_after(path, 0).unwrap();

    let ends = line_ends(&data);
    let replay_after = ends.get(ends.len() / 2).copied().unwrap_or(0);
    let mut replay_parser = TranscriptParser::new(kind, store("golden-replay"));
    let replayed = replay_parser.read_new_after(path, replay_after).unwrap();

    json!({
        "fileLen": file_len,
        "byteOffset": parser.byte_offset,
        "items": items_json(&parser.items),
        "emitted": items_json(&emitted),
        "replay": {
            "afterOffset": replay_after,
            "emitted": items_json(&replayed),
            "byteOffset": replay_parser.byte_offset,
        },
        "summary": summaries_json(kind, path),
    })
}

/// OpenCode reads a SQLite database through `sqlite3`; its fixtures are the joined rows as
/// JSON lines, fed through `ingest_value` (the same entry point the database reader uses).
fn describe_opencode_fixture(path: &Path) -> Value {
    let mut parser = TranscriptParser::new(AgentKind::Opencode, store("golden-opencode"));
    let mut emitted = Vec::new();
    let rows: Vec<Value> = fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    parser.ingest_opencode_rows(&rows, &mut emitted);
    json!({
        "items": items_json(&parser.items),
        "emitted": items_json(&emitted),
    })
}

fn run_agent(agent: &str, kind: AgentKind, min_cases: usize) {
    let files = fixture_files(&fixtures_dir().join("transcripts").join(agent), "jsonl");
    assert!(
        files.len() >= min_cases,
        "expected at least {min_cases} {agent} transcript fixtures, found {}",
        files.len()
    );
    let mut failures = Vec::new();
    for path in files {
        let actual = if kind == AgentKind::Opencode {
            describe_opencode_fixture(&path)
        } else {
            describe_file_fixture(kind, &path)
        };
        if let Err(e) = check_golden(&golden_path(&path), &actual) {
            failures.push(e);
        }
    }
    assert_no_failures(failures);
}

#[test]
fn claude_transcripts_match_goldens() {
    run_agent("claude", AgentKind::Claude, 9);
}

#[test]
fn codex_transcripts_match_goldens() {
    run_agent("codex", AgentKind::Codex, 8);
}

#[test]
fn agy_transcripts_match_goldens() {
    run_agent("agy", AgentKind::Agy, 10);
}

#[test]
fn opencode_rows_match_goldens() {
    run_agent("opencode", AgentKind::Opencode, 3);
}

fn file_fixtures() -> Vec<(AgentKind, std::path::PathBuf)> {
    let mut all = Vec::new();
    for (agent, kind) in [
        ("claude", AgentKind::Claude),
        ("codex", AgentKind::Codex),
        ("agy", AgentKind::Agy),
    ] {
        for path in fixture_files(&fixtures_dir().join("transcripts").join(agent), "jsonl") {
            all.push((kind, path));
        }
    }
    all
}

/// `read_new_after(path, k)` must return exactly the items of the lines that end after `k`,
/// for every line boundary of every fixture, including offsets in the middle of a line.
#[test]
fn offset_replay_matches_line_by_line_reference() {
    let mut failures = Vec::new();
    for (kind, path) in file_fixtures() {
        let data = fs::read(&path).unwrap();
        let reference = per_line_emitted(kind, &data);
        let mut offsets: Vec<u64> = vec![0, 1, data.len() as u64];
        offsets.extend(line_ends(&data));
        offsets.extend(line_ends(&data).iter().map(|o| o.saturating_sub(5)));
        offsets.sort_unstable();
        offsets.dedup();
        for k in offsets {
            let expected: Vec<ChatItem> = reference
                .iter()
                .filter(|(end, _)| *end > k)
                .flat_map(|(_, items)| items.clone())
                .collect();
            let mut parser = TranscriptParser::new(kind, store("replay"));
            let got = parser.read_new_after(&path, k).unwrap();
            if got != expected {
                failures.push(format!(
                    "{}: replay after offset {k}: expected {} items, got {}",
                    path.display(),
                    expected.len(),
                    got.len()
                ));
            }
        }
    }
    assert_no_failures(failures);
}

/// A transcript that grows while it is read (cut at any byte, even in the middle of a
/// line or of a multi-byte character) ends with the same items as one read of the whole file.
#[test]
fn growing_file_yields_same_items_as_one_read() {
    let dir = common::scratch_dir("growing");
    fs::create_dir_all(&dir).unwrap();
    let mut failures = Vec::new();
    for (kind, path) in file_fixtures() {
        let data = fs::read(&path).unwrap();
        let mut whole = TranscriptParser::new(kind, store("growing-whole"));
        whole.read_new(&path).unwrap();

        let live = dir.join("live.jsonl");
        for step in [13usize, 64, 1000] {
            let mut parser = TranscriptParser::new(kind, store("growing-live"));
            let mut cut = 0;
            while cut < data.len() {
                cut = (cut + step).min(data.len());
                fs::write(&live, &data[..cut]).unwrap();
                parser.read_new(&live).unwrap();
            }
            if parser.items != whole.items || parser.byte_offset != whole.byte_offset {
                failures.push(format!(
                    "{}: reading in {step}-byte growth steps gave {} items (offset {}), expected {} (offset {})",
                    path.display(),
                    parser.items.len(),
                    parser.byte_offset,
                    whole.items.len(),
                    whole.byte_offset
                ));
            }
        }
    }
    assert_no_failures(failures);
}

const ROTATE_LONG: &str = "{\"type\":\"user\",\"message\":{\"content\":\"first prompt in a long file\"}}\n\
                           {\"type\":\"user\",\"message\":{\"content\":\"second prompt\"}}\n";
const ROTATE_SHORT: &str = "{\"type\":\"user\",\"message\":{\"content\":\"new\"}}\n";

/// Read `ROTATE_LONG`, then replace the file by the shorter `ROTATE_SHORT` (rotation).
fn read_rotated_file(name: &str) -> (TranscriptParser, Vec<ChatItem>) {
    let dir = common::scratch_dir(name);
    fs::create_dir_all(&dir).unwrap();
    let live = dir.join("rotate.jsonl");
    fs::write(&live, ROTATE_LONG).unwrap();
    let mut parser = TranscriptParser::new(AgentKind::Claude, store(name));
    parser.read_new(&live).unwrap();
    assert_eq!(parser.items.len(), 2);
    fs::write(&live, ROTATE_SHORT).unwrap();
    let emitted = parser.read_new(&live).unwrap();
    (parser, emitted)
}

/// A truncated or rotated file resets the parser instead of mixing old and new items.
#[test]
fn shrinking_file_resets_the_parser() {
    let (parser, _) = read_rotated_file("shrinking");
    assert_eq!(parser.items.len(), 1);
    assert_eq!(parser.byte_offset, ROTATE_SHORT.len() as u64);
    match &parser.items[0] {
        ChatItem::User { id, text, .. } => {
            assert_eq!(id, "u-0");
            assert_eq!(text, "new");
        }
        other => panic!("expected a user item, got {other:?}"),
    }
}

/// After a rotation the new content must be reported to the caller as new items.
#[test]
fn rotated_file_emits_its_new_items() {
    let (_, emitted) = read_rotated_file("rotated-emit");
    assert_eq!(emitted.len(), 1);
}

/// Claude transcripts from older versions keep sub-agent (sidechain) records in the main
/// file; they are the sub-agent's own conversation and should not show up as chat items.
#[test]
fn claude_sidechain_records_are_not_chat_items() {
    let path = fixtures_dir().join("transcripts/regressions/claude_sidechain_records.jsonl");
    let mut parser = TranscriptParser::new(AgentKind::Claude, store("sidechain"));
    parser.read_new(&path).unwrap();
    let texts: Vec<String> = parser
        .items
        .iter()
        .filter_map(|item| match item {
            ChatItem::User { text, .. } => Some(text.clone()),
            ChatItem::Assistant { markdown, .. } => Some(markdown.clone()),
            _ => None,
        })
        .collect();
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Sub-agent internal chatter")),
        "sidechain assistant text leaked into the chat: {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "Do a thing"),
        "sidechain prompt leaked into the chat: {texts:?}"
    );
}

/// A planner step that ended in ERROR must not leave its tool calls shown as running forever.
#[test]
fn agy_errored_step_tool_calls_are_not_running() {
    let mut parser = TranscriptParser::new(AgentKind::Agy, store("agy-error-step"));
    let mut changed = Vec::new();
    parser.ingest_value(
        &json!({
            "type": "PLANNER_RESPONSE",
            "created_at": "2026-01-01T00:00:02Z",
            "status": "ERROR",
            "tool_calls": [{ "name": "run_command", "args": { "CommandLine": "./missing" } }]
        }),
        &mut changed,
    );
    match &parser.items[0] {
        ChatItem::ToolCall { status, .. } => {
            assert_ne!(*status, tmux_harness_core::model::ToolStatus::Running)
        }
        other => panic!("expected a tool call, got {other:?}"),
    }
}

/// A summary maintained from the batches a growing transcript emits (cut at arbitrary line
/// counts, items changing in place) equals the summary of one full parse, for every fixture.
#[test]
fn incremental_summary_matches_full_parse() {
    let dir = common::scratch_dir("summary-growing");
    fs::create_dir_all(&dir).unwrap();
    let mut failures = Vec::new();
    for (kind, path) in file_fixtures() {
        let data = fs::read(&path).unwrap();
        let mut whole = TranscriptParser::new(kind, store("summary-whole"));
        whole.read_new(&path).unwrap();
        let mut full = SummaryFold::default();
        full.ingest(&whole.items);

        for lines_per_batch in [1usize, 3, 7] {
            let grown = dir.join("t.jsonl");
            fs::write(&grown, b"").unwrap();
            let mut parser = TranscriptParser::new(kind, store("summary-live"));
            let mut fold = SummaryFold::default();
            let mut written = Vec::new();
            for batch in data
                .split_inclusive(|b| *b == b'\n')
                .collect::<Vec<_>>()
                .chunks(lines_per_batch)
            {
                for line in batch {
                    written.extend_from_slice(line);
                }
                fs::write(&grown, &written).unwrap();
                fold.ingest(&parser.read_new(&grown).unwrap());
            }
            if fold.summary() != full.summary() {
                failures.push(format!(
                    "{}: incremental summary ({lines_per_batch} lines per batch) differs: {:?} vs {:?}",
                    path.display(),
                    fold.summary(),
                    full.summary()
                ));
            }
        }
    }
    assert_no_failures(failures);
}
