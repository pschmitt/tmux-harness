//! OSC 7501 status reports of agy: `ESC ] 7501 ; key=value[:key=value...] BEL` (or `ESC \`).
//!
//! The keys agy 1.6.1 sends (recorded in `tests/fixtures/agy/osc7501-1.6.1.txt`): `state`
//! (`idle`, `working`, `blocked`), `kind` of a block (`auth`, `permission`, `question`), `app`,
//! and in base64 `msg` (the question or command) and `title`. `ESC ] 7501 ; ?` is its query for
//! support; tmux does not answer it, so agy reports only with `AGY_CLI_OSC7501=on`.
//!
//! tmux does not pass the sequence on to the attached terminal, so the daemon taps the pane's
//! output with `pipe-pane -O` (`tmux-harness osc-tap`) and this parser reads the stream.

use base64::Engine;

use crate::state::State;

/// The longest payload kept; a longer sequence is dropped.
const MAX_PAYLOAD: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OscStatus {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
}

impl OscStatus {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "working" => Some(Self::Working),
            "blocked" | "waiting" => Some(Self::Blocked),
            "done" => Some(Self::Done),
            "error" | "failed" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Error => "error",
        }
    }

    /// The agent state it stands for: a blocked agent waits for the user.
    pub fn state(self) -> State {
        match self {
            Self::Idle => State::Idle,
            Self::Working => State::Working,
            Self::Blocked => State::Waiting,
            Self::Done => State::Done,
            Self::Error => State::Error,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OscReport {
    pub status: OscStatus,
    /// What blocks it: `auth`, `permission` or `question`.
    pub kind: Option<String>,
    /// The question or command it waits on.
    pub message: Option<String>,
    pub title: Option<String>,
}

/// Reads OSC 7501 sequences out of a byte stream that arrives in arbitrary chunks. Everything else
/// in the stream is skipped without being kept: the cost is one byte-wise state machine.
#[derive(Default)]
pub struct OscParser {
    mode: Mode,
    payload: Vec<u8>,
}

#[derive(Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Ground,
    /// After `ESC`.
    Escape,
    /// After `ESC ]`: the number is read into `payload` until `;`.
    Number,
    /// In the payload of an OSC 7501.
    Payload,
    /// In the payload, after an `ESC` (maybe the `\` of ST).
    PayloadEscape,
    /// In another OSC or a payload that is too long: skip to its end.
    Skip,
    SkipEscape,
}

impl OscParser {
    /// Feeds a chunk; the reports of the sequences that ended in it.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<OscReport> {
        let mut out = Vec::new();
        for &b in bytes {
            match self.mode {
                Mode::Ground => {
                    if b == 0x1b {
                        self.mode = Mode::Escape;
                    }
                }
                Mode::Escape => {
                    self.mode = match b {
                        b']' => {
                            self.payload.clear();
                            Mode::Number
                        }
                        0x1b => Mode::Escape,
                        _ => Mode::Ground,
                    }
                }
                Mode::Number => match b {
                    b';' if self.payload == b"7501" => {
                        self.payload.clear();
                        self.mode = Mode::Payload;
                    }
                    b'0'..=b'9' if self.payload.len() < 5 => self.payload.push(b),
                    0x07 => self.mode = Mode::Ground,
                    0x1b => self.mode = Mode::SkipEscape,
                    _ => self.mode = Mode::Skip,
                },
                Mode::Payload => match b {
                    0x07 => self.finish(&mut out),
                    0x1b => self.mode = Mode::PayloadEscape,
                    _ if self.payload.len() >= MAX_PAYLOAD => self.mode = Mode::Skip,
                    _ => self.payload.push(b),
                },
                Mode::PayloadEscape => {
                    if b == b'\\' {
                        self.finish(&mut out);
                    } else {
                        // Not a terminator: the sequence was cut off
                        self.mode = if b == 0x1b {
                            Mode::PayloadEscape
                        } else {
                            Mode::Ground
                        };
                    }
                }
                Mode::Skip => match b {
                    0x07 => self.mode = Mode::Ground,
                    0x1b => self.mode = Mode::SkipEscape,
                    _ => {}
                },
                Mode::SkipEscape => {
                    self.mode = if b == b'\\' { Mode::Ground } else { Mode::Skip };
                }
            }
        }
        out
    }

    fn finish(&mut self, out: &mut Vec<OscReport>) {
        self.mode = Mode::Ground;
        let text = String::from_utf8_lossy(&self.payload).into_owned();
        self.payload.clear();
        if let Some(report) = parse_payload(&text) {
            out.push(report);
        }
    }
}

fn parse_payload(text: &str) -> Option<OscReport> {
    let field = |key: &str| {
        text.split(':')
            .filter_map(|p| p.split_once('='))
            .find_map(|(k, v)| (k == key).then_some(v))
    };
    // Only the padding of base64 holds a `=`, never a `:`
    let decoded = |key: &str| {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(field(key)?)
            .ok()?;
        let text: String = String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        Some(text.trim().to_string()).filter(|t| !t.is_empty())
    };
    Some(OscReport {
        status: OscStatus::parse(field("state")?)?,
        kind: field("kind").filter(|k| !k.is_empty()).map(str::to_string),
        message: decoded("msg"),
        title: decoded("title"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(chunks: &[&[u8]]) -> Vec<OscReport> {
        let mut p = OscParser::default();
        chunks.iter().flat_map(|c| p.feed(c)).collect()
    }

    fn report(status: OscStatus, title: Option<&str>) -> OscReport {
        OscReport {
            status,
            kind: None,
            message: None,
            title: title.map(str::to_string),
        }
    }

    #[test]
    fn reads_what_agy_1_6_1_sends() {
        let text = include_str!("../tests/fixtures/agy/osc7501-1.6.1.txt");
        let got = feed_all(&[text
            .replace("\\e", "\x1b")
            .replace("\\a", "\x07")
            .as_bytes()]);
        let blocked = |kind: &str, message: &str, title: Option<&str>| OscReport {
            kind: Some(kind.into()),
            message: Some(message.into()),
            ..report(OscStatus::Blocked, title)
        };
        let title = Some("Color Preference Question Setup");
        assert_eq!(
            got,
            [
                blocked("auth", "Sign in required", None),
                blocked("permission", "Trust this folder?", None),
                report(OscStatus::Idle, None),
                report(OscStatus::Working, None),
                report(OscStatus::Working, title),
                blocked("question", "Which colour?", title),
                report(OscStatus::Working, title),
            ]
        );
    }

    #[test]
    fn a_sequence_split_over_chunks_is_read_once() {
        let chunks: [&[u8]; 4] = [b"x\x1b", b"]75", b"01;state=done:title=VGl0", b"bGU=\x1b"];
        let mut p = OscParser::default();
        let got: Vec<_> = chunks.iter().flat_map(|c| p.feed(c)).collect();
        assert!(got.is_empty(), "not ended yet");
        assert_eq!(p.feed(b"\\"), [report(OscStatus::Done, Some("Title"))]);
    }

    #[test]
    fn other_numbers_unknown_states_and_long_payloads_are_skipped() {
        let mut long = b"\x1b]7501;state=working:title=".to_vec();
        long.extend(std::iter::repeat_n(b'a', MAX_PAYLOAD));
        long.push(0x07);
        long.extend_from_slice(b"\x1b]7500;state=idle\x07\x1b]75011;state=idle\x07\x1b]7501;?\x07");
        long.extend_from_slice(b"\x1b]7501;state=sleeping\x07\x1b]7501;state=failed:msg=%%\x07");
        assert_eq!(feed_all(&[&long]), [report(OscStatus::Error, None)]);
    }

    #[test]
    fn statuses_map_to_agent_states() {
        assert_eq!(OscStatus::Blocked.state(), State::Waiting);
        for s in ["idle", "working", "blocked", "done", "error"] {
            assert_eq!(OscStatus::parse(s).unwrap().as_str(), s);
        }
        assert_eq!(OscStatus::parse("IDLE"), Some(OscStatus::Idle));
    }
}
