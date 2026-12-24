//! Claude Code's `PermissionRequest` hook payload as a structured [`Dialog`],
//! and the hook output that answers it.
//!
//! The payload names the tool and its input, so no screen is scraped: a Bash
//! request shows the command, a WebFetch request the URL, an edit the file
//! and a summary of the change. `AskUserQuestion` arrives the same way, with
//! `tool_input.questions`; it is answered with `updatedInput.answers`, a map
//! from the question's text to the chosen option's label. A multi-select
//! question's answer is its chosen labels joined with ", " (how Claude Code
//! itself records one; an assumption, pinned by a test); free text is the
//! answer as typed.

use serde_json::{Map, Value, json};

use crate::model::{Dialog, DialogOption, DialogQuestion, QuestionAnswer, QuestionOption};

/// The question every tool permission dialog asks.
pub const PROCEED: &str = "Do you want to proceed?";

/// Longest summary line (an option's description, a subagent's name).
const MAX_LINE: usize = 400;
/// The most characters of a command a dialog carries. It travels with every
/// state of the session, so there is a limit, far above what people approve.
const MAX_DETAIL: usize = 32_000;

/// One question of an `AskUserQuestion` call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    pub header: Option<String>,
    pub multi_select: bool,
    /// The options as `(label, description)`.
    pub options: Vec<(String, String)>,
}

/// The questions of an `AskUserQuestion` request. `None` for any other tool
/// and for questions that cannot be answered from here (no options at all):
/// those stay with the TUI dialog.
pub fn questions(event: &Value) -> Option<Vec<Question>> {
    if event.get("tool_name")?.as_str()? != "AskUserQuestion" {
        return None;
    }
    let list = event.get("tool_input")?.get("questions")?.as_array()?;
    let mut out = Vec::new();
    for q in list {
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
            multi_select: q.get("multiSelect").and_then(Value::as_bool) == Some(true),
            options,
        });
    }
    (!out.is_empty()).then_some(out)
}

/// The label without Claude's "(Recommended)" suffix, and whether it had one.
pub fn split_recommended(label: &str) -> (String, bool) {
    let trimmed = label.trim_end();
    const TAG: &str = "(recommended)";
    if trimmed.len() >= TAG.len() && trimmed.is_char_boundary(trimmed.len() - TAG.len()) {
        let (head, tail) = trimmed.split_at(trimmed.len() - TAG.len());
        if tail.eq_ignore_ascii_case(TAG) && !head.trim().is_empty() {
            return (head.trim_end().to_string(), true);
        }
    }
    (label.to_string(), false)
}

/// The structured form of a question, for clients that show all at once.
pub fn dialog_question(q: &Question) -> DialogQuestion {
    DialogQuestion {
        header: q.header.clone(),
        question: q.text.clone(),
        multi_select: q.multi_select,
        options: q
            .options
            .iter()
            .enumerate()
            .map(|(i, (label, description))| {
                let (label, recommended) = split_recommended(label);
                QuestionOption {
                    key: (i + 1).to_string(),
                    label,
                    description: description.clone(),
                    recommended,
                }
            })
            .collect(),
    }
}

/// The dialog while question `at` is the current one: its flat fields
/// describe that question, `questions` carries all of them.
pub fn questions_dialog(list: &[Question], at: usize) -> Dialog {
    Dialog {
        questions: list.iter().map(dialog_question).collect(),
        ..question_dialog(&list[at])
    }
}

/// What the hook's `answers` map holds for one answer to `q`, or why it is not
/// one. Options are named by key; a multi-select answer joins the chosen
/// labels (in the options' order) with ", ". The labels are Claude's own,
/// "(Recommended)" included, so Claude recognizes them.
pub fn answer_text(q: &Question, a: &QuestionAnswer) -> Result<String, String> {
    let text = a.text.as_deref().map(str::trim).unwrap_or_default();
    if !a.options.is_empty() && !text.is_empty() {
        return Err(format!(
            "question {}: options or text, not both",
            a.question
        ));
    }
    if !text.is_empty() {
        return Ok(text.to_string());
    }
    if a.options.is_empty() {
        return Err(format!("question {} has no answer", a.question));
    }
    if !q.multi_select && a.options.len() > 1 {
        return Err(format!("question {} takes one option", a.question));
    }
    let mut picked = vec![false; q.options.len()];
    for key in &a.options {
        match key.parse::<usize>() {
            Ok(n) if (1..=q.options.len()).contains(&n) => picked[n - 1] = true,
            _ => return Err(format!("question {}: no option {key}", a.question)),
        }
    }
    let labels: Vec<&str> = q
        .options
        .iter()
        .zip(&picked)
        .filter(|(_, p)| **p)
        .map(|((l, _), _)| l.as_str())
        .collect();
    Ok(labels.join(", "))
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
    let (title, mut detail): (String, Vec<String>) = match tool {
        "Bash" => (
            "Bash command".into(),
            detail_lines(text("command").unwrap_or_default()),
        ),
        "WebFetch" => (
            "Fetch".into(),
            text("url").map(detail_lines).unwrap_or_default(),
        ),
        "WebSearch" => (
            "Web search".into(),
            text("query").map(detail_lines).unwrap_or_default(),
        ),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            let path = text("file_path").or_else(|| text("notebook_path"));
            let mut detail: Vec<String> = path.map(detail_lines).unwrap_or_default();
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
                .map(detail_lines)
                .unwrap_or_default(),
        ),
        other => (mcp_title(other), generic_detail(input)),
    };
    // The agent's own words, so after what it really asks for
    if tool == "Bash"
        && let Some(d) = text("description").map(str::trim).filter(|d| !d.is_empty())
    {
        detail.push(format!("Description: {}", clip(&d.replace('\n', " "))));
    }
    Dialog {
        title: Some(title + &from_agent(event)),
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
        return questions(event).map(|qs| questions_dialog(&qs, 0));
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
        other => detail_lines(&other.to_string()),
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

/// What is asked for, line by line and whole: nobody may approve a part they
/// were not shown. What exceeds [`MAX_DETAIL`] is cut, and the last line says so
/// (its `…` keeps clients from offering an answer without a look at it).
pub fn detail_lines(s: &str) -> Vec<String> {
    let Some((end, _)) = s.char_indices().nth(MAX_DETAIL) else {
        return s.lines().map(str::to_string).collect();
    };
    let (shown, rest) = s.split_at(end);
    let mut out: Vec<String> = shown.lines().map(str::to_string).collect();
    out.push(format!(
        "… {} more characters are not shown here: read them in the terminal",
        rest.chars().count()
    ));
    out
}

/// ` · from the NAME agent` for a request of a subagent, as the TUI heads it.
fn from_agent(event: &Value) -> String {
    let text = |k: &str| {
        event
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    match (text("agent_id"), text("agent_type")) {
        (None, _) => String::new(),
        (_, Some(name)) => format!(" · from the {} agent", clip(name)),
        _ => " · from a subagent".into(),
    }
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
