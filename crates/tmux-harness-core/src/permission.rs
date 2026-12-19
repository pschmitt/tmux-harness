//! Claude Code's `PermissionRequest` hook payload as a structured [`Dialog`],
//! and the hook output that answers it.
//!
//! The payload names the tool and its input, so no screen is scraped: a Bash
//! request shows the command, a WebFetch request the URL, an edit the file
//! and a summary of the change. `AskUserQuestion` arrives the same way, with
//! `tool_input.questions`; it is answered with `updatedInput.answers`, a map
//! from the question's text to the chosen option's label.

use serde_json::{Map, Value, json};

use crate::model::{Dialog, DialogOption};

/// The question every tool permission dialog asks.
pub const PROCEED: &str = "Do you want to proceed?";

/// Longest detail line and most detail lines a dialog carries.
const MAX_LINE: usize = 400;
const MAX_LINES: usize = 40;

/// One question of an `AskUserQuestion` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub header: Option<String>,
    /// The options as `(label, description)`.
    pub options: Vec<(String, String)>,
}

/// The questions of an `AskUserQuestion` request. `None` for any other tool
/// and for questions that cannot be answered from here (multi-select, or no
/// options at all): those stay with the TUI dialog.
pub fn questions(event: &Value) -> Option<Vec<Question>> {
    if event.get("tool_name")?.as_str()? != "AskUserQuestion" {
        return None;
    }
    let list = event.get("tool_input")?.get("questions")?.as_array()?;
    let mut out = Vec::new();
    for q in list {
        if q.get("multiSelect").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let options: Vec<(String, String)> = q
            .get("options")?
            .as_array()?
            .iter()
            .filter_map(|o| {
                let label = o.get("label")?.as_str()?.to_string();
                let description = o
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                Some((label, description))
            })
            .collect();
        if options.is_empty() {
            return None;
        }
        out.push(Question {
            text: q.get("question")?.as_str()?.to_string(),
            header: q.get("header").and_then(Value::as_str).map(str::to_string),
            options,
        });
    }
    (!out.is_empty()).then_some(out)
}

/// The dialog of one question: its options are numbered from 1.
pub fn question_dialog(q: &Question) -> Dialog {
    Dialog {
        title: Some(q.header.clone().unwrap_or_else(|| "Question".into())),
        question: q.text.clone(),
        detail: q
            .options
            .iter()
            .filter(|(_, d)| !d.is_empty())
            .map(|(l, d)| clip(&format!("{l}: {d}")))
            .collect(),
        options: q
            .options
            .iter()
            .enumerate()
            .map(|(i, (label, _))| DialogOption {
                key: (i + 1).to_string(),
                label: label.clone(),
                selected: i == 0,
            })
            .collect(),
        ..Default::default()
    }
}

/// The dialog for a tool permission request: title from the tool, detail from
/// its input, options Allow and Deny.
pub fn tool_dialog(event: &Value) -> Dialog {
    let tool = event
        .get("tool_name")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let input = event.get("tool_input").unwrap_or(&Value::Null);
    let text = |k: &str| input.get(k).and_then(Value::as_str);
    let (title, detail): (String, Vec<String>) = match tool {
        "Bash" => (
            "Bash command".into(),
            lines(text("command").unwrap_or_default()),
        ),
        "WebFetch" => (
            "Fetch".into(),
            text("url").map(|u| vec![clip(u)]).unwrap_or_default(),
        ),
        "WebSearch" => (
            "Web search".into(),
            text("query").map(|q| vec![clip(q)]).unwrap_or_default(),
        ),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let path = text("file_path").or_else(|| text("notebook_path"));
            let mut detail: Vec<String> = path.map(|p| vec![clip(p)]).unwrap_or_default();
            detail.extend(change_summary(tool, input));
            let title = match tool {
                "Write" => "Write file",
                "NotebookEdit" => "Edit notebook",
                _ => "Edit file",
            };
            (title.into(), detail)
        }
        "Read" | "Glob" | "Grep" => (
            format!("{tool} request"),
            text("file_path")
                .or_else(|| text("pattern"))
                .map(|p| vec![clip(p)])
                .unwrap_or_default(),
        ),
        other => (mcp_title(other), generic_detail(input)),
    };
    Dialog {
        title: Some(title),
        question: PROCEED.into(),
        detail,
        options: vec![
            DialogOption {
                key: "1".into(),
                label: "Allow".into(),
                selected: true,
            },
            DialogOption {
                key: "2".into(),
                label: "Deny".into(),
                selected: false,
            },
        ],
        ..Default::default()
    }
}

/// The dialog of a request: the first question for `AskUserQuestion`, the tool
/// dialog otherwise. `None` when the request is a question the phone cannot
/// answer.
pub fn request_dialog(event: &Value) -> Option<Dialog> {
    if event.get("tool_name").and_then(Value::as_str) == Some("AskUserQuestion") {
        return questions(event).map(|qs| question_dialog(&qs[0]));
    }
    Some(tool_dialog(event))
}

/// `mcp__server__tool` as "server: tool"; anything else unchanged.
fn mcp_title(tool: &str) -> String {
    match tool
        .strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
    {
        Some((server, name)) => format!("{server}: {name}"),
        None => tool.to_string(),
    }
}

fn generic_detail(input: &Value) -> Vec<String> {
    match input {
        Value::Null => Vec::new(),
        Value::Object(map) if map.is_empty() => Vec::new(),
        other => vec![clip(&other.to_string())],
    }
}

/// What an edit does, as one line: how many lines go and come.
fn change_summary(tool: &str, input: &Value) -> Option<String> {
    let count = |v: Option<&Value>| v.and_then(Value::as_str).map_or(0, |s| s.lines().count());
    match tool {
        "Write" => Some(format!("{} lines", count(input.get("content")))),
        "Edit" => Some(format!(
            "-{} +{} lines",
            count(input.get("old_string")),
            count(input.get("new_string"))
        )),
        "MultiEdit" => {
            let edits = input.get("edits")?.as_array()?;
            let (mut old, mut new) = (0, 0);
            for e in edits {
                old += count(e.get("old_string"));
                new += count(e.get("new_string"));
            }
            Some(format!("{} edits, -{old} +{new} lines", edits.len()))
        }
        _ => None,
    }
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_LINE {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_LINE - 1).collect();
    out.push('…');
    out
}

fn lines(s: &str) -> Vec<String> {
    s.lines().take(MAX_LINES).map(clip).collect()
}

/// The hook output that decides the request. `updated_input` replaces the
/// tool's input (for an allow).
pub fn hook_output(allow: bool, message: Option<&str>, updated_input: Option<Value>) -> Value {
    let mut decision = Map::new();
    decision.insert(
        "behavior".into(),
        json!(if allow { "allow" } else { "deny" }),
    );
    if let Some(m) = message {
        decision.insert("message".into(), json!(m));
    }
    if let Some(i) = updated_input {
        decision.insert("updatedInput".into(), i);
    }
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// `tool_input` with the `answers` map added.
pub fn answered_input(tool_input: &Value, answers: &Map<String, Value>) -> Value {
    let mut input = tool_input.clone();
    if let Some(obj) = input.as_object_mut() {
        obj.insert("answers".into(), Value::Object(answers.clone()));
    }
    input
}
