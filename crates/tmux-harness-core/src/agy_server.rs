//! The server inside agy, which knows how every conversation stands. The connection is in the
//! daemon's `agy_server`.
//!
//! Every agy window runs one of its own and takes its token from the environment
//! ([`TOKEN_VAR`]): a wrapper that sets it lets the daemon in. Windows attached to the shared
//! server (`agy server`; `agy --server` or the setting "Shared Server") use that one, which
//! writes port and token to `~/.gemini/antigravity-cli/daemon/cli-server.json`.
//!
//! It speaks the Connect protocol in JSON on a loopback port. One stream,
//! `JetboxSubscribeToSummaries`, has everything the daemon needs of every conversation: whether
//! it runs, why its last turn ended, and the steps that wait for the user with the full request
//! (questions with their options, or what a permission is for).
//! `HandleCascadeUserInteraction` answers one step; a step that does not wait any more is
//! refused, so a late answer cannot hit another request.
//!
//! Prompts are not sent this way: one sent without the window's own per-turn settings runs
//! without them (agy 1.6.1 drops, for one, the rule to ask before it writes files).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::config::Probe;
use crate::model::{Dialog, DialogOption, DialogQuestion, QuestionAnswer, QuestionOption};
use crate::questions::{Picked, Rules, pick_all};

/// The path all methods share.
pub const SERVICE: &str = "/exa.language_server_pb.LanguageServerService";

/// The variable that sets the token of a window's own server.
pub const TOKEN_VAR: &str = "ANTIGRAVITY_SERVER_CSRF_TOKEN";

/// A running server; the shared one describes itself in this form.
#[derive(Clone, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    pub protocol_version: u32,
    pub pid: u32,
    pub port: u16,
    csrf_token: String,
}

// The token never shows up in logs.
impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("pid", &self.pid)
            .field("port", &self.port)
            .finish_non_exhaustive()
    }
}

impl Server {
    pub fn parse(text: &str) -> Option<Self> {
        let d: Self = serde_json::from_str(text).ok()?;
        (d.protocol_version == 1).then_some(d)
    }

    /// The running server of this user. Never starts one: a server resumes every old
    /// conversation that had a background task.
    pub fn discover() -> Option<Self> {
        let file = PathBuf::from(std::env::var_os("HOME")?)
            .join(".gemini/antigravity-cli/daemon/cli-server.json");
        Self::parse(&std::fs::read_to_string(file).ok()?).filter(Self::runs)
    }

    /// The own server of the window whose process is `pid`, listening on `port`, if it was
    /// started with a token.
    fn of_window(pid: u32, port: u16, probe: &Probe) -> Option<Self> {
        let token = probe.env.get(TOKEN_VAR)?;
        // It goes into a header line
        let sound = !token.is_empty() && token.bytes().all(|b| b.is_ascii_graphic());
        sound.then(|| Self {
            protocol_version: 1,
            pid,
            port,
            csrf_token: token.clone(),
        })
    }

    fn runs(&self) -> bool {
        Path::new(&format!("/proc/{}", self.pid)).exists()
    }

    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// The head of a `POST` of `length` bytes to `method`.
    pub fn request_head(&self, method: &str, content_type: &str, length: usize) -> String {
        format!(
            "POST {SERVICE}/{method} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\
             Connect-Protocol-Version: 1\r\nx-codeium-csrf-token: {}\r\n\
             Content-Type: {content_type}\r\nContent-Length: {length}\r\n\r\n",
            self.address(),
            self.csrf_token
        )
    }
}

/// The own servers of the windows, by the conversation each shows.
static OWN: LazyLock<Mutex<HashMap<String, Server>>> = LazyLock::new(Default::default);

fn own() -> std::sync::MutexGuard<'static, HashMap<String, Server>> {
    OWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// `conversation` is open in the window of process `pid`, whose own server listens on `port`
/// (None when unknown, or when the window has none).
pub fn note_window(conversation: &str, pid: u32, port: Option<u16>) {
    let known = own()
        .get(conversation)
        .is_some_and(|s| s.pid == pid && Some(s.port) == port);
    if known {
        return;
    }
    let server = port.and_then(|port| Server::of_window(pid, port, &Probe::from_proc(pid)));
    let mut own = own();
    own.retain(|_, s| s.runs());
    match server {
        Some(server) => own.insert(conversation.to_string(), server),
        None => own.remove(conversation),
    };
}

/// The server that runs `conversation` for the window that shows it. Another server may list
/// the conversation too, but does not know how it stands.
pub fn server_of(conversation: &str) -> Option<Server> {
    let known = own().get(conversation).cloned();
    if known.is_some() {
        return known.filter(Server::runs);
    }
    crate::agy_log::is_client_conversation(conversation)
        .then(Server::discover)
        .flatten()
}

/// A message larger than this is a framing error.
const MAX_MESSAGE: usize = 256 * 1024 * 1024;

/// One message of a Connect stream: a flags byte, the length, the bytes.
pub fn envelope(body: &[u8]) -> Vec<u8> {
    let mut out = vec![0];
    out.extend((body.len() as u32).to_be_bytes());
    out.extend(body);
    out
}

/// Splits a Connect stream into its messages.
#[derive(Default)]
pub struct Envelopes {
    buf: Vec<u8>,
}

impl Envelopes {
    /// The messages that `bytes` complete. `Err` with the server's words when it ended the
    /// stream (flag 2) or the framing is broken.
    pub fn feed(&mut self, bytes: &[u8]) -> Result<Vec<Value>, String> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut at = 0;
        while let Some(head) = self.buf.get(at..at + 5) {
            let flags = head[0];
            let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            if len > MAX_MESSAGE || flags & 1 != 0 {
                return Err("unexpected framing".into());
            }
            let Some(body) = self.buf.get(at + 5..at + 5 + len) else {
                break;
            };
            if flags & 2 != 0 {
                return Err(format!("stream ended: {}", String::from_utf8_lossy(body)));
            }
            out.push(serde_json::from_slice(body).map_err(|e| e.to_string())?);
            at += 5 + len;
        }
        self.buf.drain(..at);
        Ok(out)
    }
}

/// What a waiting step asks.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Questions(Vec<Question>),
    Permission {
        action: String,
        target: String,
        /// Commands that start with this may be allowed for the conversation.
        pattern: Option<String>,
        reason: Option<String>,
        /// The scopes the server takes; empty for all.
        scopes: Vec<String>,
    },
    File {
        uri: String,
    },
    /// A request this daemon has no answer for: the terminal has.
    Other,
}

#[derive(Clone, Debug, PartialEq)]
struct Question {
    text: String,
    multi: bool,
    /// Id and label.
    options: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
struct Waiting {
    step: u64,
    ask: Ask,
}

/// How a conversation stands.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    trajectory: String,
    pub running: bool,
    /// The last turn ended with an error.
    pub failed: bool,
    waiting: Option<Waiting>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
}

fn list<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> {
    v.get(key).and_then(Value::as_array).into_iter().flatten()
}

fn parse_ask(request: &Value) -> Ask {
    if let Some(ask) = request.get("askQuestion") {
        let questions: Vec<Question> = list(ask, "questions")
            .map(|q| Question {
                text: text(q, "question").unwrap_or_default(),
                multi: q.get("isMultiSelect").and_then(Value::as_bool) == Some(true),
                options: list(q, "options")
                    .filter_map(|o| Some((text(o, "id")?, text(o, "text")?)))
                    .collect(),
            })
            .collect();
        if !questions.is_empty() {
            return Ask::Questions(questions);
        }
    }
    if let Some(p) = request.get("permission")
        && let Some(resource) = p.get("resource")
        && let Some(action) = text(resource, "action")
    {
        return Ask::Permission {
            action,
            target: text(resource, "target").unwrap_or_default(),
            pattern: text(p, "suggestedPersistPattern"),
            reason: text(p, "reason"),
            scopes: list(p, "approvalScopeFilter")
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        };
    }
    if let Some(uri) = request
        .get("filePermission")
        .and_then(|f| text(f, "absolutePathUri"))
    {
        return Ask::File { uri };
    }
    Ask::Other
}

const ONCE: &str = "PERMISSION_SCOPE_ONCE";
const CONVERSATION: &str = "PERMISSION_SCOPE_CONVERSATION";

impl Track {
    fn parse(summary: &Value) -> Self {
        let waiting = list(summary, "waitingSteps").find_map(|w| {
            Some(Waiting {
                // (A zero is left out, as proto3 JSON does)
                step: w.get("stepIndex").and_then(Value::as_u64).unwrap_or(0),
                ask: parse_ask(w.pointer("/step/requestedInteraction")?),
            })
        });
        let status = text(summary, "status").unwrap_or_default();
        Self {
            trajectory: text(summary, "trajectoryId").unwrap_or_default(),
            running: matches!(
                status.trim_start_matches("CASCADE_RUN_STATUS_"),
                "RUNNING" | "BUSY" | "CANCELING"
            ),
            failed: text(summary, "latestExecutorTerminationReason").as_deref()
                == Some("EXECUTOR_TERMINATION_REASON_ERROR"),
            waiting,
        }
    }

    /// Whether the daemon can show and answer all the conversation asks for. If not, the pane
    /// stays with the screen.
    pub fn supported(&self) -> bool {
        self.waiting.as_ref().is_none_or(|w| w.ask != Ask::Other)
    }

    pub fn asks_questions(&self) -> bool {
        matches!(&self.waiting, Some(w) if matches!(w.ask, Ask::Questions(_)))
    }

    /// The open request as a dialog. Its id names the step.
    pub fn dialog(&self) -> Option<Dialog> {
        let w = self.waiting.as_ref()?;
        let id = Some(format!("agy-{}-{}", self.trajectory, w.step));
        let options = |labels: Vec<String>| {
            labels
                .into_iter()
                .enumerate()
                .map(|(i, label)| DialogOption {
                    key: (i + 1).to_string(),
                    label,
                    selected: i == 0,
                })
                .collect::<Vec<_>>()
        };
        Some(match &w.ask {
            Ask::Questions(questions) => Dialog {
                id,
                title: Some("Question".into()),
                question: questions[0].text.clone(),
                options: options(questions[0].options.iter().map(|o| o.1.clone()).collect()),
                questions: questions
                    .iter()
                    .map(|q| DialogQuestion {
                        header: None,
                        question: q.text.clone(),
                        multi_select: q.multi,
                        options: q
                            .options
                            .iter()
                            .enumerate()
                            .map(|(i, (_, label))| QuestionOption {
                                key: (i + 1).to_string(),
                                label: label.clone(),
                                description: String::new(),
                                recommended: false,
                            })
                            .collect(),
                    })
                    .collect(),
                ..Default::default()
            },
            Ask::Permission {
                action,
                target,
                reason,
                ..
            } => {
                let (title, question) = match action.as_str() {
                    "command" => ("Command".to_string(), "Run this command?".to_string()),
                    "write_file" => ("Edit file".into(), "Edit this file?".into()),
                    "read_file" => ("Read file".into(), "Read this file?".into()),
                    other => (other.to_string(), format!("Allow {other}?")),
                };
                Dialog {
                    id,
                    title: Some(title),
                    question,
                    detail: target
                        .lines()
                        .map(String::from)
                        .chain(reason.clone())
                        .collect(),
                    options: options(self.choices().into_iter().map(|c| c.0).collect()),
                    ..Default::default()
                }
            }
            Ask::File { uri } => Dialog {
                id,
                title: Some("File access".into()),
                question: "Allow access to this file?".into(),
                detail: vec![uri.trim_start_matches("file://").to_string()],
                options: options(self.choices().into_iter().map(|c| c.0).collect()),
                ..Default::default()
            },
            Ask::Other => return None,
        })
    }

    /// The answers to a permission request: label, and the interaction that gives it. agy's own
    /// "always" is left to the terminal: its window writes that rule, the server does not.
    fn choices(&self) -> Vec<(String, Value)> {
        let Some(w) = &self.waiting else {
            return Vec::new();
        };
        match &w.ask {
            Ask::Permission {
                action,
                pattern,
                scopes,
                ..
            } => {
                let takes = |s: &str| scopes.is_empty() || scopes.iter().any(|x| x == s);
                let mut out = vec![(
                    "Yes".to_string(),
                    json!({"permission": {"allow": true, "scope": ONCE}}),
                )];
                if takes(CONVERSATION) {
                    let mut p = json!({"allow": true, "scope": CONVERSATION});
                    let label = match pattern {
                        Some(pattern) => {
                            p["persistGrants"] = json!({"allow": [format!("{action}({pattern})")]});
                            format!("Yes, and always allow '{pattern}' in this conversation")
                        }
                        None => "Yes, and always allow in this conversation".to_string(),
                    };
                    out.push((label, json!({"permission": p})));
                }
                out.push(("No".to_string(), json!({"permission": {"allow": false}})));
                out
            }
            Ask::File { uri } => {
                let file = |allow: bool, scope: &str| {
                    json!({"filePermission":
                        {"allow": allow, "scope": scope, "absolutePathUri": uri}})
                };
                vec![
                    ("Yes".to_string(), file(true, ONCE)),
                    (
                        "Yes, for this conversation".to_string(),
                        file(true, CONVERSATION),
                    ),
                    ("No".to_string(), file(false, ONCE)),
                ]
            }
            _ => Vec::new(),
        }
    }

    fn interaction(&self, answer: Value) -> Option<Value> {
        let mut out = answer;
        out["trajectoryId"] = json!(self.trajectory);
        out["stepIndex"] = json!(self.waiting.as_ref()?.step);
        Some(out)
    }

    /// `approve`, `deny` or `option:N` of a permission request.
    pub fn decide(&self, action: &str) -> Result<Value, String> {
        let choices = self.choices();
        let chosen = match action {
            "approve" => choices.first(),
            "deny" => choices.last(),
            other => other
                .strip_prefix("option:")
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|n| choices.get(n.checked_sub(1)?)),
        };
        chosen
            .and_then(|(_, answer)| self.interaction(answer.clone()))
            .ok_or_else(|| format!("invalid answer: {action}"))
    }

    fn questions(&self) -> &[Question] {
        match &self.waiting {
            Some(Waiting {
                ask: Ask::Questions(q),
                ..
            }) => q,
            _ => &[],
        }
    }

    /// The answers to all questions.
    pub fn answers(&self, given: &[QuestionAnswer]) -> Result<Value, String> {
        let questions = self.questions();
        let asked = self
            .dialog()
            .filter(|_| !questions.is_empty())
            .ok_or("no question is open")?
            .questions;
        let rules = vec![
            Rules {
                other: true,
                optional: false,
            };
            asked.len()
        ];
        let picked = pick_all(&asked, given, &rules)?;
        let responses: Vec<Value> = questions
            .iter()
            .zip(picked)
            .map(|(q, p)| {
                let mut r = json!({"question": q.text, "isMultiSelect": q.multi});
                match p {
                    Some(Picked::Options(chosen)) => {
                        r["selectedOptionIds"] =
                            chosen.iter().map(|i| json!(q.options[*i].0)).collect();
                    }
                    Some(Picked::Text(t)) => r["writeInResponse"] = json!(t),
                    None => r["skipped"] = json!(true),
                }
                r
            })
            .collect();
        self.interaction(json!({"askQuestion": {"responses": responses}}))
            .ok_or_else(|| "no question is open".into())
    }

    /// Skips all questions, as Escape does in the terminal.
    pub fn skip(&self) -> Option<Value> {
        let responses: Vec<Value> = self
            .questions()
            .iter()
            .map(|q| json!({"question": q.text, "skipped": true}))
            .collect();
        (!responses.is_empty())
            .then(|| self.interaction(json!({"askQuestion": {"responses": responses}})))?
    }

    /// The request was answered: it is over before the stream says so.
    pub fn answered(&mut self) {
        self.waiting = None;
    }
}

/// The conversations of the server.
#[derive(Default)]
pub struct Tracker {
    tracks: HashMap<String, Track>,
}

impl Tracker {
    /// Folds a message of the stream: each entry is a conversation's whole summary. Returns
    /// whether anything changed that the daemon shows.
    pub fn apply(&mut self, message: &Value) -> bool {
        let mut changed = false;
        for (id, summary) in message
            .get("updates")
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            let track = Track::parse(summary);
            changed |= self.tracks.get(id) != Some(&track);
            self.tracks.insert(id.clone(), track);
        }
        for id in list(message, "deletes").filter_map(Value::as_str) {
            changed |= self.tracks.remove(id).is_some();
        }
        changed
    }

    pub fn get(&self, conversation: &str) -> Option<&Track> {
        self.tracks.get(conversation)
    }

    pub fn get_mut(&mut self, conversation: &str) -> Option<&mut Track> {
        self.tracks.get_mut(conversation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: &str = "5c1e147f-ba35-4628-b0f7-f26d14c57213";
    const ASKING: &str = "5a629d28-f346-47e3-ae22-4b0f391398c0";

    /// Recorded from `JetboxSubscribeToSummaries` of agy 1.6.1.
    fn messages() -> Vec<Value> {
        include_str!("../tests/fixtures/agy/server-summaries-1.6.1.jsonl")
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn track_where(pred: impl Fn(&Track) -> bool) -> Track {
        messages()
            .iter()
            .flat_map(|m| m["updates"].as_object().unwrap().values())
            .map(Track::parse)
            .find(|t| pred(t))
            .unwrap()
    }

    fn given(question: usize, keys: &[&str], text: Option<&str>) -> QuestionAnswer {
        QuestionAnswer {
            question,
            options: keys.iter().map(|k| k.to_string()).collect(),
            text: text.map(String::from),
        }
    }

    #[test]
    fn the_stream_tells_runs_and_ends() {
        let mut t = Tracker::default();
        let mut seen = Vec::new();
        for m in messages() {
            assert!(t.apply(&m));
            assert!(!t.apply(&m), "the same summary again is no change");
            if let Some(x) = t.get(MAIN) {
                seen.push((x.running, x.dialog().is_some(), x.failed));
            }
        }
        assert!(seen.contains(&(false, false, false)));
        assert!(seen.contains(&(true, false, false)));
        assert!(seen.contains(&(true, true, false)));
        assert!(t.apply(&json!({"deletes": [MAIN]})));
        assert!(t.get(MAIN).is_none() && t.get(ASKING).is_some());
        let error = json!({"status": "CASCADE_RUN_STATUS_IDLE",
            "latestExecutorTerminationReason": "EXECUTOR_TERMINATION_REASON_ERROR"});
        assert!(Track::parse(&error).failed);
    }

    #[test]
    fn questions_are_answered_by_option_id_and_step() {
        let t = track_where(Track::asks_questions);
        let d = t.dialog().unwrap();
        assert_eq!(
            d.id.as_deref(),
            Some("agy-78b107ad-7166-4052-8012-5dae3c4d074e-5")
        );
        assert_eq!(d.questions.len(), 2);
        assert_eq!(d.questions[1].options[2].label, "L");
        assert!(d.questions[1].multi_select && !d.questions[0].multi_select);
        let a = t
            .answers(&[given(0, &["2"], None), given(1, &["1", "3"], None)])
            .unwrap();
        assert_eq!(a["stepIndex"], 5);
        let r = &a["askQuestion"]["responses"];
        assert_eq!(r[0]["selectedOptionIds"], json!(["2"]));
        assert_eq!(r[1]["selectedOptionIds"], json!(["1", "3"]));
        let a = t
            .answers(&[given(0, &[], Some("Green")), given(1, &["2"], None)])
            .unwrap();
        assert_eq!(a["askQuestion"]["responses"][0]["writeInResponse"], "Green");
        assert!(t.answers(&[given(0, &["1"], None)]).is_err());
        assert!(
            t.answers(&[given(0, &["9"], None), given(1, &["1"], None)])
                .is_err()
        );
        assert_eq!(
            t.skip().unwrap()["askQuestion"]["responses"][1]["skipped"],
            true
        );
        assert!(t.decide("approve").is_err());
    }

    #[test]
    fn permissions_are_answered_once_for_the_conversation_or_not() {
        let t = track_where(|t| t.dialog().is_some() && !t.asks_questions());
        let d = t.dialog().unwrap();
        assert_eq!(d.title.as_deref(), Some("Command"));
        assert_eq!(d.detail, ["touch six.txt"]);
        let labels: Vec<_> = d.options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Yes",
                "Yes, and always allow 'touch' in this conversation",
                "No"
            ]
        );
        let yes = t.decide("approve").unwrap();
        assert_eq!(yes, t.decide("option:1").unwrap());
        assert_eq!(yes["permission"], json!({"allow": true, "scope": ONCE}));
        assert_eq!(yes["stepIndex"], 47);
        let always = t.decide("option:2").unwrap();
        assert_eq!(always["permission"]["scope"], CONVERSATION);
        assert_eq!(
            always["permission"]["persistGrants"]["allow"][0],
            "command(touch)"
        );
        assert_eq!(
            t.decide("deny").unwrap()["permission"],
            json!({"allow": false})
        );
        for bad in ["option:0", "option:4", "option:x", "keys"] {
            assert!(t.decide(bad).is_err(), "{bad}");
        }
        assert!(t.skip().is_none() && t.answers(&[]).is_err());
    }

    #[test]
    fn a_scope_the_server_does_not_take_is_not_offered() {
        let t = Track::parse(&json!({"trajectoryId": "t", "waitingSteps": [{"step":
            {"requestedInteraction": {"permission": {"resource": {"action": "mcp", "target": "x"},
                "approvalScopeFilter": [ONCE]}}}}]}));
        let d = t.dialog().unwrap();
        assert_eq!((d.id.as_deref(), d.options.len()), (Some("agy-t-0"), 2));
        assert_eq!(t.decide("option:2").unwrap()["permission"]["allow"], false);
    }

    #[test]
    fn an_unknown_request_is_left_to_the_terminal() {
        let t = Track::parse(&json!({"trajectoryId": "t", "waitingSteps": [
            {"stepIndex": 3, "step": {"requestedInteraction": {"deploy": {}}}}]}));
        assert!(!t.supported() && t.dialog().is_none());
        assert!(t.decide("approve").is_err());
    }

    #[test]
    fn messages_are_cut_out_of_the_stream() {
        let mut wire = envelope(b"{\"a\":1}");
        wire.extend(envelope(b"{}"));
        let mut e = Envelopes::default();
        let (head, tail) = wire.split_at(7);
        assert!(e.feed(head).unwrap().is_empty());
        assert_eq!(e.feed(tail).unwrap(), [json!({"a": 1}), json!({})]);
        let mut end = envelope(b"{\"error\":{\"code\":\"canceled\"}}");
        end[0] = 2;
        assert!(e.feed(&end).unwrap_err().contains("canceled"));
        assert!(Envelopes::default().feed(&[0, 255, 255, 255, 255]).is_err());
    }

    #[test]
    fn a_server_hides_its_token() {
        let d = Server::parse(
            r#"{"schemaVersion":1,"protocolVersion":1,"pid":7,"port":4,"csrfToken":"made-up"}"#,
        )
        .unwrap();
        assert!(!format!("{d:?}").contains("made-up"));
        assert!(
            d.request_head("X", "application/json", 2)
                .contains("made-up")
        );
        assert!(
            Server::parse(r#"{"protocolVersion":2,"pid":7,"port":4,"csrfToken":"x"}"#).is_none()
        );
    }

    #[test]
    fn a_window_brings_its_token() {
        let probe = |token: Option<&str>| Probe {
            env: token
                .map(|t| (TOKEN_VAR.to_string(), t.to_string()))
                .into_iter()
                .collect(),
            ..Default::default()
        };
        let server = Server::of_window(7, 4, &probe(Some("made-up"))).unwrap();
        assert_eq!((server.pid, server.port), (7, 4));
        assert_eq!(server.csrf_token, "made-up");
        for bad in [None, Some(""), Some("a\r\nHost: b")] {
            assert!(Server::of_window(7, 4, &probe(bad)).is_none());
        }
    }

    #[test]
    fn a_conversation_belongs_to_the_server_of_its_window() {
        let server = |pid| Server {
            protocol_version: 1,
            pid,
            port: 4,
            csrf_token: "x".into(),
        };
        let me = std::process::id();
        own().insert("test-own".into(), server(me));
        note_window("test-own", me, Some(4));
        assert_eq!(server_of("test-own"), Some(server(me)));
        note_window("test-own", me, None);
        assert_eq!(server_of("test-own"), None);
        // A window that is gone
        own().insert("test-gone".into(), server(u32::MAX));
        assert_eq!(server_of("test-gone"), None);
    }
}
