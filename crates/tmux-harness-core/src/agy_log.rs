//! agy's own log (`~/.gemini/antigravity-cli/log/cli-<start>.log`, glog format): the one
//! place agy records a usage limit in a structured way. A turn that hits one logs
//!
//! ```text
//! E1220 17:58:19.030181   17382 errorreport.go:271] generating and executing: transport error
//! (ResourceExhausted, HTTP 429): 5-hour third-party usage limit reached. Switch to Gemini
//! models or wait for your limit to reset. Resets in 4h45m9s.: RESOURCE_EXHAUSTED ...
//! ```
//!
//! (one line), so the limit's start and its reset time come from the log, not from the
//! screen, which may be too short to show agy's warning.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

/// A usage limit read from one log line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLimit {
    /// Unix seconds of the log line.
    pub since: u64,
    /// agy's words, e.g. "5-hour third-party usage limit reached. Switch to Gemini models or
    /// wait for your limit to reset."
    pub detail: String,
    /// Unix seconds the limit resets.
    pub resets_at: u64,
}

/// The year of a log file from its name (`cli-20261220_174213.log`).
pub fn year_of(file_name: &str) -> Option<(i32, u32)> {
    let digits = file_name.strip_prefix("cli-")?.get(..8)?;
    let year = digits.get(..4)?.parse().ok()?;
    let month = digits.get(4..6)?.parse().ok()?;
    Some((year, month))
}

/// The usage limit a log line reports, if it is one. `file` is the year and month of the
/// log file (glog lines carry only month and day).
pub fn limit_from_line(line: &str, file: (i32, u32)) -> Option<LogLimit> {
    if !(line.contains("errorreport.go")
        && line.contains("ResourceExhausted")
        && line.contains("Resets in "))
    {
        return None;
    }
    let since = glog_time(line, file)?;
    let after = line.split("Resets in ").nth(1)?;
    let resets_at = since + parse_duration(after)?;
    let detail = line
        .split("HTTP 429): ")
        .nth(1)
        .and_then(|rest| rest.split(" Resets in ").next())
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .unwrap_or("Usage limit reached")
        .to_string();
    Some(LogLimit {
        since,
        detail,
        resets_at,
    })
}

/// "4h45m9s." or "45m9.5s" at the start of `s`, in seconds.
fn parse_duration(s: &str) -> Option<u64> {
    let mut total = 0f64;
    let mut number = String::new();
    let mut any = false;
    for c in s.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'h' | 'm' | 's' if !number.is_empty() => {
                let n: f64 = number.trim_end_matches('.').parse().ok()?;
                total += n * match c {
                    'h' => 3600.0,
                    'm' => 60.0,
                    _ => 1.0,
                };
                number.clear();
                any = true;
            }
            _ => break,
        }
    }
    // Whole seconds; a fraction never moves a reset shown to the minute
    any.then_some(total as u64)
}

/// The local time of a glog line ("E1220 17:58:19.030181 ...") as Unix seconds.
fn glog_time(line: &str, (year, file_month): (i32, u32)) -> Option<u64> {
    let head = line.get(1..)?;
    let month: u32 = head.get(..2)?.parse().ok()?;
    let day: u32 = head.get(2..4)?.parse().ok()?;
    let clock = head.get(5..13)?;
    let mut parts = clock.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let s: u32 = parts.next()?.parse().ok()?;
    // A log started in December still writes on in January
    let year = if month < file_month { year + 1 } else { year };
    local_to_unix(year, month, day, h, m, s)
}

fn local_to_unix(year: i32, month: u32, day: u32, h: u32, m: u32, s: u32) -> Option<u64> {
    // SAFETY: `tm` is plain data; mktime reads and normalises it.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = i32::try_from(month).ok()? - 1;
        tm.tm_mday = i32::try_from(day).ok()?;
        tm.tm_hour = i32::try_from(h).ok()?;
        tm.tm_min = i32::try_from(m).ok()?;
        tm.tm_sec = i32::try_from(s).ok()?;
        tm.tm_isdst = -1;
        u64::try_from(libc::mktime(&mut tm)).ok()
    }
}

// ---------------------------------------------------------------------------
// The conversation a window shows, for a window attached to the shared server

/// The conversation whose updates a window starts to stream, from a line of its log: at the
/// start, after `/clear` and when the user switches.
pub fn shown_conversation(line: &str) -> Option<&str> {
    let id = line
        .split_once("] Starting conversation update stream for ")?
        .1
        .trim();
    (id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')).then_some(id)
}

fn attaches(line: &str) -> bool {
    line.contains(" shared_server.go:")
        && line.contains("] Attaching CLI conversation backend to shared server")
}

fn started_pid(line: &str) -> Option<u32> {
    line.split_once("] Starting language server process with pid ")?
        .1
        .trim()
        .parse()
        .ok()
}

/// The port of the window's own server.
fn listening_port(line: &str) -> Option<u16> {
    line.split_once("] Language server listening on random port at ")?
        .1
        .strip_suffix(" for HTTP")?
        .parse()
        .ok()
}

/// What the log of one window said so far.
#[derive(Default)]
struct Window {
    offset: u64,
    /// The processes that write it: agy names its log by the second, so two that start
    /// together share one, and nothing tells their lines apart.
    pids: Vec<u32>,
    port: Option<u16>,
    attached: bool,
    conversation: Option<String>,
}

impl Window {
    fn read(&mut self, text: &str) {
        for line in text.lines() {
            self.pids.extend(started_pid(line));
            self.attached |= attaches(line);
            self.port = listening_port(line).or(self.port);
            if let Some(id) = shown_conversation(line) {
                self.conversation = Some(id.to_string());
            }
        }
    }
}

static WINDOWS: LazyLock<Mutex<HashMap<PathBuf, Window>>> = LazyLock::new(Default::default);

fn windows() -> std::sync::MutexGuard<'static, HashMap<PathBuf, Window>> {
    WINDOWS.lock().unwrap_or_else(|e| e.into_inner())
}

/// What a window attached to the shared server shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Client {
    /// None before the first prompt of a new window.
    pub conversation: Option<String>,
}

/// The window of process `pid`, which writes `log`, if it is attached to the shared server.
/// Reads only what the log gained since the last call.
pub fn client(log: &Path, pid: u32) -> Option<Client> {
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    let mut windows = windows();
    windows.retain(|path, _| path == log || path.exists());
    let window = windows.entry(log.to_path_buf()).or_default();
    if window.offset > len {
        *window = Window::default();
    }
    if window.offset < len {
        file.seek(SeekFrom::Start(window.offset)).ok()?;
        let mut buf = Vec::new();
        file.take(len - window.offset).read_to_end(&mut buf).ok()?;
        // Only complete lines
        if let Some(end) = buf.iter().rposition(|&b| b == b'\n') {
            window.offset += end as u64 + 1;
            window.read(&String::from_utf8_lossy(&buf[..end]));
        }
    }
    (window.attached && window.pids == [pid]).then(|| Client {
        conversation: window.conversation.clone(),
    })
}

/// The port of the own server of process `pid`, as far as [`client`] has read its log.
pub fn own_port(log: &Path, pid: u32) -> Option<u16> {
    let windows = windows();
    let window = windows.get(log)?;
    window.port.filter(|_| window.pids == [pid])
}

/// Whether a window attached to the shared server shows `conversation`: only then does the
/// server know how it stands. It also lists those of windows with a server of their own.
pub fn is_client_conversation(conversation: &str) -> bool {
    windows()
        .values()
        .any(|w| w.attached && w.conversation.as_deref() == Some(conversation))
}

/// `conversation` is open in a window with its own server now.
pub fn not_a_client(conversation: &str) {
    for w in windows().values_mut() {
        if w.conversation.as_deref() == Some(conversation) {
            w.conversation = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "E1220 17:58:19.030181   17382 errorreport.go:271] generating and executing: transport error (ResourceExhausted, HTTP 429): 5-hour third-party usage limit reached. Switch to Gemini models or wait for your limit to reset. Resets in 4h45m9s.: RESOURCE_EXHAUSTED";

    #[test]
    fn a_usage_limit_line_gives_its_start_reset_and_words() {
        let file = year_of("cli-20261220_174213.log").unwrap();
        assert_eq!(file, (2026, 12));
        let limit = limit_from_line(LINE, file).unwrap();
        assert_eq!(limit.resets_at - limit.since, 4 * 3600 + 45 * 60 + 9);
        assert_eq!(
            limit.detail,
            "5-hour third-party usage limit reached. Switch to Gemini models or wait for your limit to reset."
        );
        assert_eq!(Some(limit.since), local_to_unix(2026, 12, 20, 17, 58, 19));
    }

    #[test]
    fn other_lines_are_not_limits() {
        let file = (2026, 12);
        assert!(limit_from_line("I1220 18:48:58.714574 333 quota_manager.go:74] doRefreshQuota: starting reload (force=true)", file).is_none());
        assert!(
            limit_from_line(
                "E1220 17:42:17.379887 3429 skills.go:304] Failed to parse skill file",
                file
            )
            .is_none()
        );
        assert_eq!(parse_duration("45m9.5s"), Some(45 * 60 + 9));
        assert_eq!(parse_duration("soon"), None);
    }

    #[test]
    fn a_client_window_names_its_conversation() {
        const PID: u32 = 1583901;
        let log = std::env::temp_dir().join(format!("agy-client-{}.log", std::process::id()));
        let recorded = include_str!("../tests/fixtures/agy/client-log-1.6.1.txt");
        let (first, second) = (
            "5c1e147f-ba35-4628-b0f7-f26d14c57213",
            "02611c6c-ef16-40fa-89a3-0e853cbf1619",
        );
        let shows = |id: Option<&str>| {
            Some(Client {
                conversation: id.map(String::from),
            })
        };
        // A new window has no conversation; the line it is in the middle of is not read yet
        let cut = recorded.find("Starting conversation").unwrap();
        std::fs::write(&log, &recorded[..cut]).unwrap();
        assert_eq!(client(&log, PID), shows(None));
        std::fs::write(&log, &recorded[..recorded.find("Stopping").unwrap()]).unwrap();
        assert_eq!(client(&log, PID), shows(Some(first)));
        assert!(is_client_conversation(first) && !is_client_conversation(second));
        std::fs::write(&log, recorded).unwrap();
        assert_eq!(client(&log, PID), shows(Some(second)));
        assert!(!is_client_conversation(first) && is_client_conversation(second));
        not_a_client(second);
        assert!(!is_client_conversation(second));

        // A window with its own server logs the stream too, but never attaches
        let own: Vec<&str> = recorded.lines().filter(|l| !attaches(l)).collect();
        let other = log.with_extension("own");
        std::fs::write(&other, own.join("\n") + "\n").unwrap();
        assert_eq!(client(&other, PID), None);
        assert_eq!(own_port(&other, PID), Some(37043));
        assert_eq!(own_port(&other, 77), None);
        // Two windows that started in the same second share a log
        let shared = log.with_extension("shared");
        std::fs::write(&shared, recorded.replace("1583901", "77") + recorded).unwrap();
        assert_eq!(client(&shared, PID), None);
        assert_eq!(own_port(&shared, PID), None);
        for f in [log, other, shared] {
            std::fs::remove_file(f).unwrap();
        }
    }
}
