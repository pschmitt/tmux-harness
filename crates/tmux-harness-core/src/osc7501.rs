//! OSC 7501 status reports of agy: `ESC ] 7501 ; <status> [; <title>] BEL` (or ending in `ESC \`),
//! with `status` one of `idle`, `working`, `blocked`, `done`, `error`.
//!
//! tmux does not pass the sequence on to the attached terminal, so the daemon taps the pane's
//! output with `pipe-pane -O` (`tmux-harness osc-tap`) and this parser reads the stream.
//!
//! ASSUMED, not verified against a running agy: the payload layout above (from the strings of
//! agy's binary and from other tools that read the same sequence). A payload of the form
//! `status=<status>;title=<title>` is accepted as well. See "OSC 7501" in `docs/design.md`.

use crate::state::State;

/// The longest payload kept; a longer sequence is dropped.
const MAX_PAYLOAD: usize = 512;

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
            "blocked" => Some(Self::Blocked),
            "done" => Some(Self::Done),
            "error" => Some(Self::Error),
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
    let mut parts = text.splitn(2, ';');
    let first = parts.next()?;
    let status = OscStatus::parse(first.strip_prefix("status=").unwrap_or(first))?;
    let title = parts
        .next()
        .map(|t| t.strip_prefix("title=").unwrap_or(t))
        .map(|t| t.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|t| !t.is_empty());
    Some(OscReport { status, title })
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
            title: title.map(str::to_string),
        }
    }

    #[test]
    fn reads_bel_and_st_terminated_reports_among_other_output() {
        let stream = b"hello \x1b[31mred\x1b[0m\x1b]7501;working;Fix the bug\x07 more\
            \x1b]0;window title\x07\x1b]7501;blocked\x1b\\tail";
        assert_eq!(
            feed_all(&[stream]),
            [
                report(OscStatus::Working, Some("Fix the bug")),
                report(OscStatus::Blocked, None)
            ]
        );
    }

    #[test]
    fn a_sequence_split_over_chunks_is_read_once() {
        let chunks: [&[u8]; 4] = [b"x\x1b", b"]75", b"01;done;T", b"itle\x1b"];
        let mut p = OscParser::default();
        let got: Vec<_> = chunks.iter().flat_map(|c| p.feed(c)).collect();
        assert!(got.is_empty(), "not ended yet");
        assert_eq!(p.feed(b"\\"), [report(OscStatus::Done, Some("Title"))]);
    }

    #[test]
    fn other_numbers_unknown_statuses_and_long_payloads_are_skipped() {
        let mut long = b"\x1b]7501;working;".to_vec();
        long.extend(std::iter::repeat_n(b'a', 2000));
        long.push(0x07);
        long.extend_from_slice(b"\x1b]7500;idle\x07\x1b]75011;idle\x07\x1b]7501;sleeping\x07");
        long.extend_from_slice(b"\x1b]7501;status=error;title=Boom\x07");
        assert_eq!(feed_all(&[&long]), [report(OscStatus::Error, Some("Boom"))]);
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
