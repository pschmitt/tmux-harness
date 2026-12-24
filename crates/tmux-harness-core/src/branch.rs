//! Going on from an earlier prompt: a second conversation with everything
//! that came before the prompt. The original is never changed. See
//! "Branching at a prompt" in `docs/design.md`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::images::ImageStore;
use crate::model::{AgentKind, ChatItem};
use crate::transcript::TranscriptParser;

/// How long Codex may take to fork a conversation.
const CODEX_LIMIT: Duration = Duration::from_secs(20);

/// Where a conversation is cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Cut {
    /// Nothing was said before the prompt: a new conversation is the same.
    Start,
    /// Claude: the prompt is this line of the transcript (from 0).
    Line(usize),
    /// Codex: the last turn that stays.
    Turn(String),
}

#[derive(Debug, PartialEq, Eq)]
pub enum BranchError {
    /// The item is not (or no longer) a prompt of the conversation.
    UnknownPrompt,
    /// Codex cuts between turns, and this prompt was added to a running one.
    MidTurn,
    Failed(String),
}

impl From<io::Error> for BranchError {
    fn from(error: io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}

/// Finds the prompt `item` in a transcript. The ids of items count what the
/// parser made of the lines before, so the transcript is parsed as it is for
/// the chat, up to the prompt.
pub fn find_cut(
    kind: AgentKind,
    path: &Path,
    item: &str,
    images: ImageStore,
) -> Result<Cut, BranchError> {
    let mut parser = TranscriptParser::new(kind, images);
    let mut said = false;
    // Codex: the turn that runs, whether it had its prompt, the last one that ended
    let mut turn: Option<(String, bool)> = None;
    let mut ended: Option<String> = None;
    let mut changed = Vec::new();
    for (number, line) in BufReader::new(File::open(path)?).lines().enumerate() {
        let Ok(value) = serde_json::from_str::<Value>(&line?) else {
            continue;
        };
        if kind == AgentKind::Codex {
            let id = value.pointer("/payload/turn_id").and_then(Value::as_str);
            match value.pointer("/payload/type").and_then(Value::as_str) {
                Some("task_started" | "turn_started") => {
                    if let Some((id, true)) = turn.take() {
                        ended = Some(id);
                    }
                    turn = id.map(|id| (id.to_string(), false));
                }
                Some("task_complete" | "turn_complete" | "turn_aborted") => {
                    if let Some((id, true)) = turn.take() {
                        ended = Some(id);
                    }
                }
                _ => {}
            }
        }
        changed.clear();
        parser.ingest_value(&value, &mut changed);
        for new in &changed {
            let prompt = matches!(new, ChatItem::User { .. });
            if prompt && new.id() == item {
                if !said {
                    return Ok(Cut::Start);
                }
                return match kind {
                    AgentKind::Codex if turn.as_ref().is_some_and(|t| t.1) => {
                        Err(BranchError::MidTurn)
                    }
                    AgentKind::Codex => ended.map(Cut::Turn).ok_or(BranchError::MidTurn),
                    _ => Ok(Cut::Line(number)),
                };
            }
            said |= matches!(new, ChatItem::User { .. } | ChatItem::Assistant { .. });
            if prompt && let Some(turn) = &mut turn {
                turn.1 = true;
            }
        }
    }
    Err(BranchError::UnknownPrompt)
}

/// Writes the part of Claude's transcript `path` before line `cut` as
/// conversation `id`, next to it, for `claude --resume`.
///
/// Claude goes on from the last message of a file. The prompt's parent
/// (`parentUuid`) has to be that one, so what was recorded after the parent is
/// left out too: a direction the user had already gone back from. Of the
/// records without a place in the conversation only the title and the mode
/// stay; others name the process, account or remote session of the original.
pub fn copy_claude(path: &Path, cut: usize, id: &str) -> Result<PathBuf, BranchError> {
    let lines = || -> io::Result<_> { Ok(BufReader::new(File::open(path)?).lines()) };
    let text = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(String::from);
    let prompt = lines()?.nth(cut).ok_or(BranchError::UnknownPrompt)??;
    let prompt: Value = serde_json::from_str(&prompt).map_err(|_| BranchError::UnknownPrompt)?;
    let mut last = cut;
    if let Some(parent) = text(&prompt, "parentUuid") {
        for (number, line) in lines()?.take(cut).enumerate() {
            let line = line?;
            if line.contains(&parent)
                && serde_json::from_str::<Value>(&line)
                    .is_ok_and(|v| text(&v, "uuid").as_deref() == Some(&parent))
            {
                last = number;
                break;
            }
        }
    }
    let target = path.with_file_name(format!("{id}.jsonl"));
    let write = || -> io::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&target)?;
        let mut out = BufWriter::new(file);
        for (number, line) in lines()?.take(cut).enumerate() {
            let Ok(mut value) = serde_json::from_str::<Value>(&line?) else {
                continue;
            };
            let stays = if value.get("uuid").is_some() {
                number <= last
            } else {
                matches!(
                    value.get("type").and_then(Value::as_str),
                    Some("custom-title" | "ai-title" | "summary" | "mode" | "permission-mode")
                )
            };
            if !stays {
                continue;
            }
            for key in ["sessionId", "session_id"] {
                if let Some(session) = value.get_mut(key) {
                    *session = id.into();
                }
            }
            serde_json::to_writer(&mut out, &value)?;
            out.write_all(b"\n")?;
        }
        out.into_inner().map_err(|e| e.into_error())?.sync_all()
    };
    write().inspect_err(|error| {
        if error.kind() != io::ErrorKind::AlreadyExists {
            let _ = fs::remove_file(&target);
        }
    })?;
    Ok(target)
}

/// A new random conversation id, as Claude makes them.
pub fn new_uuid() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    io::Read::read_exact(&mut File::open("/dev/urandom")?, &mut bytes)?;
    bytes[6] = bytes[6] & 0x0f | 0x40;
    bytes[8] = bytes[8] & 0x3f | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// The `CODEX_HOME` a rollout is in (`HOME/sessions/YYYY/MM/DD/rollout-….jsonl`).
pub fn codex_home(rollout: &Path) -> Option<&Path> {
    rollout
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "sessions"))?
        .parent()
}

/// Has Codex fork `thread` after `turn` (`thread/fork` of a `codex app-server`
/// of our own, which ends with the request). The id of the new thread.
pub fn fork_codex(
    program: &str,
    home: &Path,
    thread: &str,
    turn: &str,
) -> Result<String, BranchError> {
    let mut child = Command::new(program)
        .arg("app-server")
        .env("CODEX_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| BranchError::Failed(format!("{program} could not be started: {e}")))?;
    let mut input = child.stdin.take().expect("piped");
    let output = child.stdout.take().expect("piped");
    let (answers, answer) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if value.get("id").and_then(Value::as_u64) == Some(2) {
                let _ = answers.send(value);
                return;
            }
        }
    });
    let requests = [
        json!({"id": 1, "method": "initialize", "params": {"clientInfo":
            {"name": "tmux-harness", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"method": "initialized"}),
        json!({"id": 2, "method": "thread/fork", "params":
            {"threadId": thread, "lastTurnId": turn, "excludeTurns": true}}),
    ];
    let sent = requests
        .iter()
        .try_for_each(|request| writeln!(input, "{request}"))
        .and_then(|()| input.flush());
    let answer = match sent {
        Ok(()) => answer.recv_timeout(CODEX_LIMIT).ok(),
        Err(_) => None,
    };
    // The end of its input ends the server, with the new thread on disk
    drop(input);
    let until = Instant::now() + Duration::from_secs(3);
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = reader.join();
    let answer = answer.ok_or_else(|| BranchError::Failed("Codex did not answer".into()))?;
    if let Some(id) = answer.pointer("/result/thread/id").and_then(Value::as_str) {
        return Ok(id.to_string());
    }
    let message = answer.pointer("/error/message").and_then(Value::as_str);
    Err(BranchError::Failed(format!(
        "Codex: {}",
        message.unwrap_or("the conversation could not be forked")
    )))
}

/// The message an OpenCode item belongs to: the id of a part is
/// `<message>:<ordinal>`, a prompt without parts has the message's.
pub fn opencode_message(item: &str) -> Option<&str> {
    let message = item.split_once(':').map_or(item, |(message, _)| message);
    (message.starts_with("msg") && crate::resume::is_plain_id(message)).then_some(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(dir: &Path) -> ImageStore {
        ImageStore::new(dir.join("images"))
    }

    fn write(path: &Path, records: &[Value]) {
        let text: String = records.iter().map(|r| format!("{r}\n")).collect();
        fs::write(path, text).unwrap();
    }

    fn message(kind: &str, uuid: &str, parent: Option<&str>, text: &str) -> Value {
        let content = if kind == "user" {
            json!(text)
        } else {
            json!([{"type": "text", "text": text}])
        };
        json!({"type": kind, "uuid": uuid, "parentUuid": parent, "sessionId": "old",
            "session_id": "old", "message": {"role": kind, "content": content}})
    }

    #[test]
    fn a_claude_branch_has_what_led_to_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.jsonl");
        write(
            &path,
            &[
                json!({"type": "custom-title", "customTitle": "T", "sessionId": "old"}),
                json!({"type": "bridge-session", "bridgeSessionId": "x", "sessionId": "old"}),
                message("user", "u1", None, "First"),
                message("assistant", "a1", Some("u1"), "One"),
                // The user went back from this one
                message("user", "u2", Some("a1"), "Wrong way"),
                message("assistant", "a2", Some("u2"), "Two"),
                json!({"type": "last-prompt", "leafUuid": "a2", "sessionId": "old"}),
                message("user", "u3", Some("a1"), "Second"),
                message("assistant", "a3", Some("u3"), "Three"),
            ],
        );
        let before = fs::read(&path).unwrap();
        let cut = |item: &str| find_cut(AgentKind::Claude, &path, item, store(dir.path()));
        let mut parser = TranscriptParser::new(AgentKind::Claude, store(dir.path()));
        let items = parser.read_new(&path).unwrap();
        let id = |text: &str| {
            items
                .iter()
                .find(|i| matches!(i, ChatItem::User { text: t, .. } if t == text))
                .unwrap()
                .id()
                .to_string()
        };
        assert_eq!(cut(&id("First")), Ok(Cut::Start));
        assert_eq!(cut("nothing"), Err(BranchError::UnknownPrompt));
        let line = cut(&id("Second")).unwrap();
        assert_eq!(line, Cut::Line(7));

        let new = copy_claude(&path, 7, "new").unwrap();
        let kept: Vec<Value> = fs::read_to_string(&new)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let uuids: Vec<_> = kept.iter().filter_map(|v| v["uuid"].as_str()).collect();
        assert_eq!(uuids, ["u1", "a1"]);
        assert_eq!(kept[0]["customTitle"], "T");
        assert_eq!(kept.len(), 3);
        assert!(kept.iter().all(|v| v["sessionId"] == "new"));
        assert_eq!(kept[1]["session_id"], "new");
        assert_eq!(fs::read(&path).unwrap(), before, "the original stays");
        // An existing conversation is never written over
        assert!(copy_claude(&path, 7, "old").is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_codex_branch_ends_with_the_turn_before() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        let event = |kind: &str, turn: &str| json!({"type": "event_msg", "payload": {"type": kind, "turn_id": turn}});
        let said = |role: &str, text: &str| {
            json!({"type": "response_item", "payload": {"type": "message", "role": role,
                "content": [{"type": "input_text", "text": text}]}})
        };
        write(
            &path,
            &[
                event("task_started", "t1"),
                said("user", "First"),
                said("assistant", "One"),
                event("task_complete", "t1"),
                event("task_started", "t2"),
                said("user", "Second"),
                said("user", "And this"),
                event("turn_aborted", "t2"),
                event("task_started", "t3"),
                said("user", "Third"),
            ],
        );
        let mut parser = TranscriptParser::new(AgentKind::Codex, store(dir.path()));
        let prompts: Vec<String> = parser
            .read_new(&path)
            .unwrap()
            .iter()
            .filter(|i| matches!(i, ChatItem::User { .. }))
            .map(|i| i.id().to_string())
            .collect();
        let cut = |n: usize| find_cut(AgentKind::Codex, &path, &prompts[n], store(dir.path()));
        assert_eq!(cut(0), Ok(Cut::Start));
        assert_eq!(cut(1), Ok(Cut::Turn("t1".into())));
        assert_eq!(cut(2), Err(BranchError::MidTurn));
        assert_eq!(cut(3), Ok(Cut::Turn("t2".into())));
    }

    #[test]
    fn codex_forks_through_its_app_server() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("codex");
        fs::write(
            &program,
            "#!/bin/sh\ncat > \"$CODEX_HOME/asked\" &\nexec <&-\n\
             echo '{\"id\":1,\"result\":{}}'\necho '{\"method\":\"x\"}'\n\
             echo '{\"id\":2,\"result\":{\"thread\":{\"id\":\"new\"}}}'\nwait\n",
        )
        .unwrap();
        let mut mode = fs::metadata(&program).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        fs::set_permissions(&program, mode).unwrap();
        let program = program.to_str().unwrap();
        assert_eq!(
            fork_codex(program, dir.path(), "old", "t1"),
            Ok("new".into())
        );
        assert!(matches!(
            fork_codex("/nonexistent/codex", dir.path(), "old", "t1"),
            Err(BranchError::Failed(_))
        ));
        let rollout = Path::new("/h/.codex/sessions/2026/01/02/rollout-x.jsonl");
        assert_eq!(codex_home(rollout), Some(Path::new("/h/.codex")));
    }

    #[test]
    fn ids() {
        assert_eq!(opencode_message("msg_1:0"), Some("msg_1"));
        assert_eq!(opencode_message("msg_1"), Some("msg_1"));
        assert_eq!(opencode_message("oc-u-1"), None);
        let id = new_uuid().unwrap();
        assert!(crate::resume::is_plain_id(&id) && id.len() == 36);
        assert_ne!(id, new_uuid().unwrap());
    }
}
