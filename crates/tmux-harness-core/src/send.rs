//! Typing a prompt into an agent's composer, verified: see "Sending a prompt" in
//! `docs/design.md`.
//!
//! The text goes in through a private paste buffer (bracketed, so the agent takes it as one
//! paste), the pane is captured to see that the composer holds exactly what was pasted, and
//! only then Enter is sent. Afterwards the capture has to show the prompt leaving the
//! composer. Every failure says how far the send got ([`Phase`]) and whether a retry could
//! deliver the prompt twice (`duplicate_risk`).
//!
//! A draft someone else typed is never destroyed: the daemon keeps a log of the text it
//! pasted itself per pane, and only that text counts as its own leftover that `clear_first`
//! may clear.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::dialog::detect_dialog;
use crate::images::ImageStore;
use crate::model::{AgentKind, ImageChip, ImageRef};
use crate::replies;
use crate::run::{Tmux, TmuxError, failed};
use crate::tmux::{
    Composer, capture_with_cursor_rows, detect_open_modal_from_capture, detect_queued,
    read_composer, split_cursor, strip_ansi,
};

/// How far a send got when it failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Nothing was written to the pane.
    BeforeWrite,
    /// The paste was in progress: some of the text may be in the composer.
    DuringWrite,
    /// The text is in the composer (or was meant to be), Enter was not sent.
    AfterWriteBeforeEnter,
    /// Enter was sent; whether the agent took the prompt is not known.
    AfterEnterUnknown,
}

/// A failed send, as clients get it: `{"code","message","phase","duplicateRisk","erased"}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendError {
    pub code: String,
    pub message: String,
    pub phase: Phase,
    /// Whether sending the same prompt again could deliver it twice.
    pub duplicate_risk: bool,
    /// See [`SendReport::erased`]: it is gone although the send failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erased: Option<String>,
}

impl SendError {
    pub fn new(code: &str, phase: Phase, duplicate_risk: bool, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            phase,
            duplicate_risk,
            erased: None,
        }
    }

    /// An error before anything was written: a retry cannot duplicate.
    pub fn before_write(code: &str, message: impl Into<String>) -> Self {
        Self::new(code, Phase::BeforeWrite, false, message)
    }

    /// An error after Enter, or of a channel that gives no answer on whether it took
    /// the prompt: a retry may duplicate.
    pub fn after_enter(code: &str, message: impl Into<String>) -> Self {
        Self::new(code, Phase::AfterEnterUnknown, true, message)
    }

    /// The HTTP status the daemon answers with.
    pub fn http_status(&self) -> u16 {
        match self.code.as_str() {
            "invalid_prompt" | "empty_message" | "invalid_operation" => 400,
            "session_not_found" => 404,
            "modal_open" | "foreign_draft" | "clear_failed" | "session_busy"
            | "session_changed" | "moving" | "not_ready" | "nothing_queued" | "unsupported"
            | "resets_changed" | "reset_refused" | "subagent_view" => 409,
            "registry_unavailable" => 503,
            "delivery_unconfirmed" | "submit_unconfirmed" | "outcome_unknown" => 502,
            _ => 500,
        }
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({:?}): {}", self.code, self.phase, self.message)
    }
}

impl std::error::Error for SendError {}

/// What a send did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendReport {
    /// The capture showed the composer holding the prompt before Enter, and, after it,
    /// the prompt gone. False when the composer could not be found on the screen.
    pub verified: bool,
    /// The agent shows the prompt as queued (Claude's "Press up to edit queued messages").
    pub queued: bool,
    /// The agent was generating when the prompt went in.
    pub steered: bool,
    /// Somebody's draft that `force` took out of the composer, as the screen showed it.
    pub erased: Option<String>,
}

/// Timing of the send; the defaults suit real agents, tests shorten them.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// Between the paste and the Enter.
    pub settle: Duration,
    /// How long the paste may take to show in the composer.
    pub paste_timeout: Duration,
    /// How long the prompt may take to leave the composer after Enter.
    pub submit_timeout: Duration,
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            settle: Duration::from_millis(50),
            paste_timeout: Duration::from_millis(2500),
            submit_timeout: Duration::from_millis(3000),
            poll: Duration::from_millis(70),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SendOptions {
    pub agent: AgentKind,
    /// Press Enter after the paste (a prompt) or leave the text as a draft.
    pub submit: bool,
    /// Clear the daemon's own leftover in the composer first (never a draft someone else typed).
    pub clear_first: bool,
    /// The draft the client showed the user and is replacing (it was edited there). When
    /// the composer shows exactly that, it may be cleared although the daemon did not type
    /// all of it (part was typed in the terminal): the user saw it and chose to replace it.
    pub replaces: Option<String>,
    /// Erase whatever draft is in the composer: the user was told of it and wants that.
    pub force: bool,
    /// Fail with `not_ready` instead of typing blindly while the agent still starts.
    pub when_ready: bool,
    /// What submits the prompt: Enter, or the agent's key to send it right away (see
    /// [`crate::send_now`]).
    pub submit_keys: Vec<String>,
    pub timing: Timing,
}

impl SendOptions {
    pub fn new(agent: AgentKind, submit: bool, clear_first: bool) -> Self {
        Self {
            agent,
            submit,
            clear_first,
            replaces: None,
            force: false,
            when_ready: false,
            submit_keys: vec!["Enter".into()],
            timing: Timing::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Prompt text

/// The text `text` as it is pasted: CRLF becomes LF.
pub fn normalize_prompt(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Rejects a prompt with control bytes: below 0x20 except tab and LF, DEL, and the C1 range.
/// They would reach the TUI as keystrokes (Escape sequences, Ctrl-C) or let a paste end early.
pub fn validate_prompt(text: &str) -> Result<(), SendError> {
    for (i, c) in text.char_indices() {
        let bad = (c < ' ' && c != '\t' && c != '\n')
            || c == '\x7f'
            || ('\u{80}'..='\u{9f}').contains(&c);
        if bad {
            return Err(SendError::before_write(
                "invalid_prompt",
                format!(
                    "the prompt holds a control character (U+{:04X} at byte {i}); only tab and newline are allowed",
                    c as u32
                ),
            ));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Own-draft log

// The log survives a restart of the daemon (a deploy): a draft it pasted before is still
// its own afterwards. It lives in `own-drafts.json` in the state directory and is written
// when it changes (on a paste or when a composer is emptied), never on a timer.

type OwnLog = HashMap<String, Vec<String>>;

static OWN: LazyLock<Mutex<OwnLog>> = LazyLock::new(|| Mutex::new(own_load(&own_path())));

#[cfg(not(test))]
fn own_path() -> std::path::PathBuf {
    crate::resume::state_dir().join("own-drafts.json")
}

/// Unit tests keep the log out of the user's state directory.
#[cfg(test)]
fn own_path() -> std::path::PathBuf {
    std::env::temp_dir()
        .join(format!("th-own-test-{}", std::process::id()))
        .join("own-drafts.json")
}

fn own_load(path: &std::path::Path) -> OwnLog {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn own_save(path: &std::path::Path, log: &OwnLog) {
    let Ok(bytes) = serde_json::to_vec(log) else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written beside it and renamed, so a crash leaves the old or the new file.
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn own_lock() -> std::sync::MutexGuard<'static, OwnLog> {
    OWN.lock().unwrap_or_else(|e| e.into_inner())
}

/// The text the daemon pasted into `pane` and that may still be in its composer.
pub fn own_draft_log(pane: &str) -> Vec<String> {
    own_lock().get(pane).cloned().unwrap_or_default()
}

fn own_push(pane: &str, text: &str) {
    let mut map = own_lock();
    let entries = map.entry(pane.to_string()).or_default();
    entries.push(text.to_string());
    if entries.len() > 16 {
        entries.remove(0);
    }
    own_save(&own_path(), &map);
}

fn own_forget(pane: &str) {
    let mut map = own_lock();
    if map.remove(pane).is_some() {
        own_save(&own_path(), &map);
    }
}

// ---------------------------------------------------------------------------
// Matching the composer against text

/// How tall a composer may be: agy grows it over most of the pane.
const COMPOSER_ROWS: usize = 100;

const MARKER_OPEN: &str = "[Pasted text";
/// Claude shows a pasted image path as `[Image #N]`.
const IMAGE_MARKER_OPEN: &str = "[Image #";
const MARKER_SENTINEL: char = '\u{1}';

/// The next marker in `text`: its start, the length of its opening and whether it is an
/// image marker.
fn next_marker(text: &str) -> Option<(usize, usize, bool)> {
    let paste = text
        .find(MARKER_OPEN)
        .map(|i| (i, MARKER_OPEN.len(), false));
    let image = text
        .find(IMAGE_MARKER_OPEN)
        .map(|i| (i, IMAGE_MARKER_OPEN.len(), true));
    match (paste, image) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (a, b) => a.or(b),
    }
}

/// `text` with the collapsed-paste markers (`[Pasted text #1 +25 lines]`) and image
/// markers (`[Image #2]`) replaced by a sentinel and all whitespace removed (the composer
/// wraps lines anywhere).
fn squash_with_markers(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((start, open_len, image)) = next_marker(rest) {
        let after = &rest[start + open_len..];
        let Some(end) = after.find(']') else { break };
        let inner = &after[..end];
        // `[Pasted text #1 +25 lines]`; the number and the count may be missing.
        // `[Image #2]`: a number only.
        let looks_right = if image {
            !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit())
        } else {
            inner.chars().all(|c| {
                c.is_ascii_digit()
                    || c.is_whitespace()
                    || matches!(c, '+' | '#' | ',' | '.' | '_' | 'l' | 'i' | 'n' | 'e' | 's')
            })
        };
        out.extend(rest[..start].chars().filter(|c| !c.is_whitespace()));
        if looks_right {
            out.push(MARKER_SENTINEL);
        } else {
            out.extend(
                rest[start..start + open_len + end + 1]
                    .chars()
                    .filter(|c| !c.is_whitespace()),
            );
        }
        rest = &after[end + 1..];
    }
    out.extend(rest.chars().filter(|c| !c.is_whitespace()));
    out
}

fn squash(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Whether the composer text `shown` is `expected`, allowing for Claude's collapsed
/// `[Pasted text #N +M lines]` marker standing for a part of it.
fn consistent(shown: &str, expected: &str) -> bool {
    let c = squash_with_markers(shown);
    let e = squash(expected);
    if !c.contains(MARKER_SENTINEL) {
        return c == e;
    }
    let first_anchored = !c.starts_with(MARKER_SENTINEL);
    let last_anchored = !c.ends_with(MARKER_SENTINEL);
    let pieces: Vec<&str> = c.split(MARKER_SENTINEL).filter(|p| !p.is_empty()).collect();
    let mut pos = 0;
    for (i, piece) in pieces.iter().enumerate() {
        if i == 0 && first_anchored {
            if !e.starts_with(piece) {
                return false;
            }
            pos = piece.len();
        } else if let Some(at) = e[pos..].find(piece) {
            pos += at + piece.len();
        } else {
            return false;
        }
        if i + 1 == pieces.len() && last_anchored && !e.ends_with(piece) {
            return false;
        }
    }
    // The marker stands for something.
    e.len() > pieces.iter().map(|p| p.len()).sum::<usize>()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The composer shows exactly the expected text.
    Exact,
    /// The composer shows no text, or none can be found on the screen.
    Missing,
    /// The composer shows text that is not the expected one.
    Foreign,
    /// The composer shows the start of the expected text: the paste is still being drawn.
    Arriving,
}

/// Whether `composer` holds `expected`. In Claude's bash mode the `!` is the prefix of the
/// composer, not part of its text.
pub fn judge(composer: Option<&Composer>, expected: &str) -> Verdict {
    let Some(c) = composer else {
        return Verdict::Missing;
    };
    if !c.has_text() || c.placeholder {
        return Verdict::Missing;
    }
    let expected = if c.prefix == '!' {
        expected.strip_prefix('!').unwrap_or(expected)
    } else {
        expected
    };
    if consistent(&c.text, expected) {
        Verdict::Exact
    } else if arriving(&c.text, expected) {
        Verdict::Arriving
    } else {
        Verdict::Foreign
    }
}

/// Whether `shown` is a proper beginning of `expected`: a paste the agent has only partly
/// redrawn (on a busy machine the composer can lag the paste by a few hundred ms).
fn arriving(shown: &str, expected: &str) -> bool {
    let c = squash(shown);
    let e = squash(expected);
    !c.is_empty() && c.len() < e.len() && e.starts_with(&c)
}

/// Who typed the text in the composer.
#[derive(Debug, PartialEq, Eq)]
enum Draft {
    Empty,
    /// What the daemon pasted itself.
    Own(String),
    /// Late answers of a terminal (see [`replies`]), alone or around what the daemon pasted
    /// (`own`): nobody's draft.
    Replies {
        shown: String,
        own: String,
    },
    Foreign,
}

fn classify(pane: &str, composer: Option<&Composer>) -> Draft {
    let Some(c) = composer else {
        return Draft::Empty;
    };
    if !c.has_text() || c.placeholder {
        return Draft::Empty;
    }
    let log = own_draft_log(pane);
    // The last text pasted, or all of it (appended drafts).
    let all = log.concat();
    let ours = [log.last().cloned().unwrap_or_default(), all];
    for candidate in &ours {
        if !candidate.is_empty() && judge(Some(c), candidate) == Verdict::Exact {
            return Draft::Own(candidate.clone());
        }
    }
    let own = match replies::without(&c.text) {
        Some("") => Some(String::new()),
        Some(_) => ours
            .into_iter()
            .find(|own| !own.is_empty() && soiled(Some(c), own)),
        None => None,
    };
    match own {
        Some(own) => Draft::Replies {
            shown: c.text.clone(),
            own,
        },
        None => Draft::Foreign,
    }
}

/// Whether the composer holds `expected` with late answers of a terminal around it.
fn soiled(composer: Option<&Composer>, expected: &str) -> bool {
    composer
        .filter(|c| c.has_text() && !c.placeholder)
        .is_some_and(|c| {
            replies::without(&c.text).is_some_and(|rest| {
                let clean = Composer {
                    text: rest.to_string(),
                    ..c.clone()
                };
                judge(Some(&clean), expected) == Verdict::Exact
            })
        })
}

// ---------------------------------------------------------------------------
// The pane

/// What the pane shows, from one capture.
struct Screen {
    composer: Option<Composer>,
    modal: Option<String>,
    queued: bool,
    working: bool,
    plain: String,
}

fn look(pane: &str) -> Option<Screen> {
    let output = capture_with_cursor_rows(pane, 80)?;
    let (raw, cursor) = split_cursor(&output);
    let plain: String = raw.lines().map(strip_ansi).collect::<Vec<_>>().join("\n");
    let tail: Vec<&str> = plain.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = &tail[tail.len().saturating_sub(15)..];
    Some(Screen {
        composer: read_composer(raw, cursor, COMPOSER_ROWS),
        modal: detect_open_modal_from_capture(&plain)
            .or_else(|| detect_dialog(&plain).map(|_| "Approval dialog".to_string())),
        queued: detect_queued(&plain),
        working: tail.iter().any(|l| l.contains("esc to interrupt")),
        plain,
    })
}

fn tmux_ok(args: &[&str]) -> bool {
    Tmux::write(args.iter().copied()).run().is_ok()
}

fn send_keys(pane: &str, keys: &[&str]) -> bool {
    // Checked for every key: the user may scroll up between the paste and the Enter
    if crate::tmux::leave_copy_mode(pane).is_err() {
        return false;
    }
    let mut args = vec!["send-keys", "-t", pane];
    args.extend_from_slice(keys);
    tmux_ok(&args)
}

static BUFFER_SEQ: AtomicU64 = AtomicU64::new(0);

/// A paste buffer name no other send uses.
fn buffer_name() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        "th-send-{}-{}-{nanos}",
        std::process::id(),
        BUFFER_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

/// Pastes `text` into the pane without Enter, for a form that is not the composer.
pub fn paste_text(pane: &str, text: &str) -> Result<(), SendError> {
    paste(pane, text)
}

/// Pastes `text` into the pane as one bracketed paste, through a buffer of its own.
fn paste(pane: &str, text: &str) -> Result<(), SendError> {
    let name = buffer_name();
    // The buffer is ours alone: whatever became of it, nothing reached the pane
    Tmux::write(["load-buffer", "-b", &name, "-"])
        .stdin(text)
        .run()
        .map_err(|e| SendError::before_write("write_failed", failed("load-buffer", &e)))?;
    // -p: bracketed paste, -r: keep the newlines as they are, -d: drop the buffer.
    let pasted = Tmux::write(["paste-buffer", "-p", "-r", "-d", "-b", &name, "-t", pane]).run();
    if let Err(error) = pasted {
        if error == TmuxError::TimedOut {
            // It may be in the composer: then the next send knows the text as ours
            own_push(pane, text);
        } else {
            let _ = tmux_ok(&["delete-buffer", "-b", &name]);
        }
        return Err(SendError::new(
            "write_failed",
            Phase::DuringWrite,
            false,
            failed("paste-buffer", &error),
        ));
    }
    Ok(())
}

/// Empties the composer of the text the daemon put there itself, with the line editing keys and a
/// look at the screen. Never Escape: it would interrupt a running turn, and with text in its
/// composer Claude does not show that one runs. Nor Ctrl E for the end of the line, which some
/// have bound to their editor.
fn clear_own(pane: &str, own: &str, timing: &Timing) -> Result<(), SendError> {
    // End of the text, then each line: delete to its start, join with the one before. The last
    // one also leaves Claude's bash mode.
    let mut keys = vec!["End", "C-u"];
    for _ in 0..own.matches('\n').count() + 1 {
        keys.extend(["BSpace", "C-u"]);
    }
    wipe(pane, &keys, timing)
}

/// Empties the composer of a draft somebody typed, with the cursor anywhere in it: first what
/// follows the cursor, then what is before it. All four agents know these keys, and in an empty
/// composer they do nothing.
fn clear_any(pane: &str, shown: &str, timing: &Timing) -> Result<(), SendError> {
    // An agent may show only a part of a long draft
    let lines = shown.lines().count().max(12);
    let mut keys = vec!["C-k"];
    keys.extend(["DC", "C-k"].repeat(lines));
    keys.push("C-u");
    keys.extend(["BSpace", "C-u"].repeat(lines));
    wipe(pane, &keys, timing)
}

/// Sends `keys` until the composer is empty, a few times at most.
fn wipe(pane: &str, keys: &[&str], timing: &Timing) -> Result<(), SendError> {
    // A line that wraps may take several
    const ROUNDS: u32 = 4;
    // A screen that is just being drawn can look empty, or have no composer. What is typed then
    // would stand among the rest of the draft, so one look is not enough
    const EMPTY: u32 = 2;
    let (mut empty, mut missing) = (0, 0);
    for round in 1..=ROUNDS {
        // tmux takes a limited number of arguments
        if !keys.chunks(400).all(|part| send_keys(pane, part)) {
            return Err(SendError::before_write(
                "write_failed",
                "tmux send-keys failed while clearing the composer",
            ));
        }
        // The last time a slow agent may need longer for all these keys
        let patience = if round == ROUNDS {
            timing.paste_timeout
        } else {
            timing.poll * 6
        };
        let deadline = Instant::now() + patience;
        loop {
            std::thread::sleep(timing.poll);
            let Some(screen) = look(pane) else { break };
            match &screen.composer {
                None => (empty, missing) = (0, missing + 1),
                Some(_) if typed(&screen).is_none() => (empty, missing) = (empty + 1, 0),
                Some(_) => (empty, missing) = (0, 0),
            }
            if empty >= EMPTY || missing >= MISSING_LOOKS {
                own_forget(pane);
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
        }
    }
    Err(SendError::before_write(
        "clear_failed",
        "the composer still holds text after clearing it",
    ))
}

/// The text in the composer, which is more than a placeholder.
fn typed(screen: &Screen) -> Option<String> {
    let c = screen.composer.as_ref()?;
    (c.has_text() && !c.placeholder).then(|| c.typed())
}

/// Empties the composer of the daemon's own leftover. A draft someone else typed is left
/// alone and the call fails with `foreign_draft`.
pub fn clear_composer(pane: &str) -> Result<(), SendError> {
    let screen = look(pane).ok_or_else(|| {
        SendError::before_write("pane_unavailable", "the pane cannot be captured")
    })?;
    match classify(pane, screen.composer.as_ref()) {
        Draft::Empty => {
            own_forget(pane);
            Ok(())
        }
        Draft::Own(text) | Draft::Replies { shown: text, .. } => {
            clear_own(pane, &text, &Timing::default())
        }
        Draft::Foreign => Err(foreign()),
    }
}

fn already_there_raw(screen: &Screen, text: &str, opts: &SendOptions) -> bool {
    opts.submit && !text.is_empty() && judge(screen.composer.as_ref(), text) == Verdict::Exact
}

/// The `[Image #N]` chips in `text`, by number, in order.
fn image_markers(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(i) = text[from..].find(IMAGE_MARKER_OPEN) {
        let start = from + i;
        let after = start + IMAGE_MARKER_OPEN.len();
        let digits: String = text[after..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let end = after + digits.len();
        if !digits.is_empty() && text[end..].starts_with(']') {
            out.push((start, end + 1, digits));
            from = end + 1;
        } else {
            from = after;
        }
    }
    out
}

/// The `[Image #N]` chips of a composer draft and the uploads they stand for. The chips are
/// aligned in order with the image paths the daemon pasted into `pane` (its own-draft log);
/// without the same number of both (an image pasted in the terminal has no path) none is
/// resolved. Costs nothing for a draft without chips.
pub fn draft_chips(pane: &str, text: &str, images: &ImageStore) -> Vec<ImageChip> {
    if !text.contains(IMAGE_MARKER_OPEN) {
        return Vec::new();
    }
    let chips = image_markers(text);
    if chips.is_empty() {
        return Vec::new();
    }
    let paths = pasted_image_paths(&own_draft_log(pane).concat());
    let aligned = chips.len() == paths.len();
    chips
        .iter()
        .enumerate()
        .map(|(i, (start, end, _))| ImageChip {
            marker: text[*start..*end].to_string(),
            image: aligned
                .then(|| images.id_for_path(Path::new(&paths[i])))
                .flatten(),
        })
        .collect()
}

/// The chips of a sent user message: the k-th distinct chip, in text order, is the k-th
/// image. Where the counts differ what aligns in order is mapped and the rest is left open.
pub fn message_chips(text: &str, images: &[ImageRef]) -> Vec<ImageChip> {
    if images.is_empty() || !text.contains(IMAGE_MARKER_OPEN) {
        return Vec::new();
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (start, end, _) in image_markers(text) {
        let marker = &text[start..end];
        if seen.contains(&marker) {
            continue;
        }
        out.push(ImageChip {
            marker: marker.to_string(),
            image: images.get(seen.len()).map(|i| i.id.clone()),
        });
        seen.push(marker);
    }
    out
}

/// The image paths the daemon pasted (uploads), in order: absolute paths ending in an image
/// extension.
fn pasted_image_paths(own: &str) -> Vec<String> {
    own.split_whitespace()
        .filter(|w| w.starts_with('/'))
        .filter(|w| {
            let l = w.to_ascii_lowercase();
            [".png", ".jpg", ".jpeg", ".gif", ".webp", ".heic", ".bmp"]
                .iter()
                .any(|e| l.ends_with(e))
        })
        .map(str::to_string)
        .collect()
}

/// `text` with each `[Image #N]` replaced by the path of the image the chip shows. The
/// composer (`shown`) has the chips in the order the daemon pasted the paths (`own`, its
/// log); a chip for an image pasted in the terminal has no path, and the prompt cannot be
/// typed again without losing it.
fn expand_image_markers(text: &str, shown: &str, own: &str) -> Result<String, SendError> {
    let chips = image_markers(shown);
    let paths = pasted_image_paths(own);
    let map: HashMap<String, String> = if chips.len() == paths.len() {
        chips.into_iter().map(|(_, _, n)| n).zip(paths).collect()
    } else {
        HashMap::new()
    };
    let mut out = String::new();
    let mut last = 0;
    for (start, end, n) in image_markers(text) {
        let Some(path) = map.get(&n) else {
            return Err(SendError::before_write(
                "image_unknown",
                format!(
                    "[Image #{n}] is an image pasted in the terminal; edit and send this prompt there"
                ),
            ));
        };
        out.push_str(&text[last..start]);
        out.push_str(path);
        last = end;
    }
    out.push_str(&text[last..]);
    Ok(out)
}

/// Whether the agent takes input by now. A program that starts drops or misreads what is typed
/// too early. The composer says it for Claude, Codex and agy. OpenCode's cannot be read: there it
/// is that the program asked for bracketed paste and shows its cursor, which it does once the
/// input has the focus.
fn takes_input(pane: &str, agent: AgentKind, screen: &Screen) -> bool {
    screen.composer.is_some()
        || (agent == AgentKind::Opencode
            && Tmux::query([
                "display-message",
                "-p",
                "-t",
                pane,
                "#{bracket_paste_flag}#{cursor_flag}",
            ])
            .interactive()
            .run()
            .is_ok_and(|out| out.stdout.trim() == "11"))
}

fn foreign() -> SendError {
    SendError::before_write(
        "foreign_draft",
        "the composer holds a draft that was not typed by the harness; it is left alone",
    )
}

/// Presses the agent's key that hands the queued prompts to the running turn (see
/// [`crate::send_now`]). Only with an empty composer: the key would send a draft along.
/// `waiting`: a structured source says that prompts wait; else the screen has to.
///
/// Blocking.
pub fn send_queued_now(pane: &str, keys: &[String], waiting: bool) -> Result<(), SendError> {
    queue_ready(pane, waiting)?;
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    if !send_keys(pane, &keys) {
        return Err(SendError::after_enter(
            "enter_failed",
            "tmux send-keys failed",
        ));
    }
    Ok(())
}

/// What became of the queue after the key that takes it back.
#[derive(Debug, PartialEq, Eq)]
pub enum Took {
    /// These are in the composer now, whole.
    Back(Vec<String>),
    /// The agent had just taken them up: the key brought back an older prompt, if anything.
    Gone,
}

/// Takes the queued prompts back into the agent's empty composer with its own `keys`, then out of
/// there. `outcome` is asked again and again with what the composer shows until it knows from a
/// structured source what happened: an agent whose queue has just run empty answers the same key
/// with the last prompt of its history. While that stays unknown the composer is left alone: the
/// prompts may be there and nowhere else.
///
/// Blocking.
pub fn take_queued(
    pane: &str,
    keys: &[String],
    waiting: bool,
    timing: &Timing,
    mut outcome: impl FnMut(Option<&str>) -> Option<Took>,
) -> Result<Vec<String>, SendError> {
    queue_ready(pane, waiting)?;
    own_forget(pane);
    let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
    if !send_keys(pane, &keys) {
        return Err(SendError::after_enter(
            "enter_failed",
            "tmux send-keys failed",
        ));
    }
    let deadline = Instant::now() + timing.submit_timeout;
    let took = loop {
        std::thread::sleep(timing.poll);
        let shown = look(pane).as_ref().and_then(typed);
        if let Some(took) = outcome(shown.as_deref()) {
            break took;
        }
        if Instant::now() >= deadline {
            return Err(SendError::after_enter(
                "outcome_unknown",
                "the agent did not say whether it gave the prompts back: look into its terminal",
            ));
        }
    };
    match took {
        Took::Back(prompts) => {
            let all = prompts.join("\n");
            // Ours from here on: should it not clear, the next send does it
            own_push(pane, &all);
            let _ = clear_own(pane, &all, timing);
            Ok(prompts)
        }
        Took::Gone => {
            std::thread::sleep(timing.poll * 3);
            if let Some(old) = look(pane).as_ref().and_then(typed) {
                clear_own(pane, &old, timing)?;
            }
            Err(SendError::before_write(
                "nothing_queued",
                "the agent has just taken it up",
            ))
        }
    }
}

/// Whether the composer shows `expected`, or of a long text the end: agy scrolls it. Its dim line
/// above ("↑ 10 more lines") is no part of the text that was read.
pub fn shows_end(shown: &str, expected: &str) -> bool {
    const SCROLLS: usize = 8;
    consistent(shown, expected)
        || (shown.lines().count() >= SCROLLS && squash(expected).ends_with(&squash(shown)))
}

/// Whether the agent's key for its queue can be pressed: prompts wait, and it would go to an empty
/// composer.
fn queue_ready(pane: &str, waiting: bool) -> Result<(), SendError> {
    let screen = main_view(pane, look_again(pane)?, &Timing::default())?;
    if let Some(label) = &screen.modal {
        return Err(SendError::before_write(
            "modal_open",
            format!("Interactive menu open in terminal ({label})"),
        ));
    }
    let Some(composer) = &screen.composer else {
        return Err(SendError::before_write(
            "modal_open",
            "the composer is not on the screen: the key would not go to it",
        ));
    };
    if let Draft::Replies { shown, own } = classify(pane, Some(composer))
        && own.is_empty()
    {
        clear_own(pane, &shown, &Timing::default())?;
    } else if composer.has_text() && !composer.placeholder {
        return Err(SendError::before_write(
            "foreign_draft",
            "the composer holds a draft, which the key would take along: send or clear it first",
        ));
    }
    if !waiting && !screen.queued {
        return Err(SendError::before_write(
            "nothing_queued",
            "no prompt waits in the queue",
        ));
    }
    Ok(())
}

fn look_again(pane: &str) -> Result<Screen, SendError> {
    look(pane)
        .ok_or_else(|| SendError::before_write("pane_unavailable", "the pane cannot be captured"))
}

/// How often a screen without a composer is looked at before that is believed.
const MISSING_LOOKS: u32 = 4;

/// The screen before anything is typed. One that is just being drawn has no composer for a moment:
/// taken for an empty one, the prompt would go into the draft that stands there.
fn look_whole(pane: &str, timing: &Timing) -> Result<Screen, SendError> {
    let mut screen = look_again(pane)?;
    for _ in 1..MISSING_LOOKS {
        if screen.composer.is_some() || screen.modal.is_some() {
            break;
        }
        std::thread::sleep(timing.poll);
        screen = look_again(pane)?;
    }
    Ok(screen)
}

/// One row of the list of agents that Claude shows below its composer while subagents exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AgentRow {
    main: bool,
    /// `●`: the composer writes to this one.
    viewed: bool,
    /// `❯`: the arrow keys are at this one.
    pointed: bool,
}

// Screen fallback: no channel (neither hooks nor transcript nor status line tell whose view is open).
/// The list of agents in a plain capture: `  ● main`, and below it `  ◯ TYPE  what it does`. Only
/// what stands below the composer counts. Empty without one.
fn agent_rows(plain: &str) -> Vec<AgentRow> {
    let rule = |l: &&str| {
        let l = l.trim();
        l.chars().count() >= 16 && l.chars().all(|c| c == '─')
    };
    let mut rows = Vec::new();
    for line in plain
        .lines()
        .rev()
        .take_while(|l| !rule(l))
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let (pointed, rest) = match line.strip_prefix('❯') {
            Some(rest) => (true, rest),
            None => (false, line),
        };
        let rest = rest.trim_start();
        let Some((viewed, name)) = rest
            .strip_prefix("● ")
            .map(|n| (true, n))
            .or_else(|| rest.strip_prefix("◯ ").map(|n| (false, n)))
        else {
            continue;
        };
        let main = rows.is_empty();
        // The list starts with the main agent
        if main && name.trim() != "main" {
            continue;
        }
        rows.push(AgentRow {
            main,
            viewed,
            pointed,
        });
    }
    rows
}

/// Whether the terminal shows a subagent's view: what is typed goes to that one.
fn in_subagent_view(rows: &[AgentRow]) -> bool {
    rows.iter().any(|r| r.main && !r.viewed) && rows.iter().any(|r| !r.main && r.viewed)
}

/// Keys to press at most on the way back to the main agent: past the lines of a draft, the footer
/// and the list.
const VIEW_KEYS: u32 = 24;

/// Opens the main agent's view when the terminal shows a subagent's, whose composer looks the same:
/// the prompt would go to the subagent, and the conversation would never have it. A draft moves
/// along. With the arrow keys and Enter, each after a look at the screen: Escape would stop the
/// subagent, and Enter elsewhere send a draft.
fn main_view(pane: &str, mut screen: Screen, timing: &Timing) -> Result<Screen, SendError> {
    for _ in 0..VIEW_KEYS {
        let rows = agent_rows(&screen.plain);
        if screen.modal.is_some() || !in_subagent_view(&rows) {
            return Ok(screen);
        }
        let key = match rows.iter().find(|r| r.pointed) {
            Some(r) if r.main => "Enter",
            Some(_) => "Up",
            None => "Down",
        };
        if !send_keys(pane, &[key]) {
            break;
        }
        // Until it shows. Down may only leave the composer, which the list does not tell.
        let looks = if key == "Enter" { 10 } else { 4 };
        for _ in 0..looks {
            std::thread::sleep(timing.poll);
            screen = look_again(pane)?;
            if agent_rows(&screen.plain) != rows {
                break;
            }
        }
    }
    if in_subagent_view(&agent_rows(&screen.plain)) {
        return Err(SendError::before_write(
            "subagent_view",
            "the terminal shows a subagent, which would get the prompt: open `main` there",
        ));
    }
    Ok(screen)
}

/// How often a composer that shows other text is looked at again: a repaint, or answers of a
/// terminal of which only a part is there yet.
const SECOND_LOOKS: usize = 5;

/// Waits until the composer shows exactly `expected`. Late answers of a terminal that came with it
/// are taken out, and it is typed once more; a second time it is refused, like any other text.
/// `Ok(false)`: the composer did not show it in time.
fn verify_paste(
    pane: &str,
    text: &str,
    expected: &str,
    timing: &Timing,
    last: &mut Verdict,
) -> Result<bool, SendError> {
    let refused = |message: &str| {
        SendError::new(
            "foreign_draft",
            Phase::AfterWriteBeforeEnter,
            false,
            message,
        )
    };
    let mut typed_again = false;
    let mut other = 0;
    let mut deadline = Instant::now() + timing.paste_timeout;
    std::thread::sleep(timing.settle);
    loop {
        if let Some(s) = look(pane) {
            *last = judge(s.composer.as_ref(), expected);
            if *last == Verdict::Exact {
                return Ok(true);
            }
            let shown = s.composer.as_ref().filter(|c| c.has_text());
            if let (Verdict::Foreign, Some(c)) = (*last, shown) {
                other += 1;
                if soiled(Some(c), expected) {
                    let cleared = clear_own(pane, &c.text, timing);
                    cleared.map_err(|e| refused(&e.message))?;
                    if typed_again {
                        return Err(refused(
                            "answers of a terminal keep getting into the composer; nothing was sent",
                        ));
                    }
                    typed_again = true;
                    other = 0;
                    paste(pane, expected)?;
                    own_push(pane, expected);
                    deadline = Instant::now() + timing.paste_timeout;
                    std::thread::sleep(timing.settle);
                    continue;
                }
                if other > SECOND_LOOKS {
                    take_back(pane, &c.text, text);
                    return Err(refused(
                        "the composer shows other text than the prompt that was pasted; nothing was sent",
                    ));
                }
            }
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        std::thread::sleep(timing.poll);
    }
}

/// Takes `text`, pasted behind something else that the composer now `shown`s, out again; the rest
/// stays as it is. Only where the text is whole at the end: the keys count characters.
fn take_back(pane: &str, shown: &str, text: &str) {
    const MOST: usize = 2000;
    let count = text.chars().count();
    if count <= MOST && squash(shown).ends_with(&squash(text)) {
        let keys = vec!["BSpace"; count];
        if keys.chunks(400).all(|part| send_keys(pane, part)) {
            own_forget(pane);
        }
    }
}

/// Types `text` into the composer of `pane` and, with `submit`, sends it.
///
/// Blocking. See the module docs for the steps and [`SendError`] for how it fails.
pub fn send_prompt(pane: &str, text: &str, opts: &SendOptions) -> Result<SendReport, SendError> {
    let mut erased = None;
    match type_prompt(pane, text, opts, &mut erased) {
        Ok(report) => Ok(SendReport { erased, ..report }),
        Err(error) => Err(SendError { erased, ..error }),
    }
}

/// [`send_prompt`]; `erased` gets the draft that `force` takes out.
fn type_prompt(
    pane: &str,
    text: &str,
    opts: &SendOptions,
    erased: &mut Option<String>,
) -> Result<SendReport, SendError> {
    let text = normalize_prompt(text);
    validate_prompt(&text)?;
    let timing = &opts.timing;

    let mut screen = look_whole(pane, timing)?;
    if opts.agent == AgentKind::Claude {
        screen = main_view(pane, screen, timing)?;
    }
    if opts.submit
        && let Some(label) = &screen.modal
    {
        return Err(SendError::before_write(
            "modal_open",
            format!("Interactive menu open in terminal ({label})"),
        ));
    }

    if opts.when_ready && !takes_input(pane, opts.agent, &screen) {
        return Err(SendError::before_write(
            "not_ready",
            "the agent is still starting",
        ));
    }

    // Typed again, an `[Image #N]` chip would be plain text: it becomes the image path it
    // stands for again (the paste then shows the chip anew).
    let text = if !already_there_raw(&screen, &text, opts) && text.contains(IMAGE_MARKER_OPEN) {
        let shown = screen
            .composer
            .as_ref()
            .map(|c| c.text.clone())
            .unwrap_or_default();
        expand_image_markers(&text, &shown, &own_draft_log(pane).concat())?
    } else {
        text
    };

    // The composer already shows exactly the prompt (typed in part on the phone, in part
    // in the terminal; images as `[Image #N]`): whoever typed it, it is what the user
    // asked to send, so it is sent as it is, with Enter, and nothing is typed.
    let already_there =
        opts.submit && !text.is_empty() && judge(screen.composer.as_ref(), &text) == Verdict::Exact;

    // What is in the composer now, and whose it is.
    let mut baseline = String::new();
    match if already_there {
        Draft::Empty
    } else {
        classify(pane, screen.composer.as_ref())
    } {
        Draft::Empty if already_there => {}
        Draft::Empty => own_forget(pane),
        Draft::Replies { shown, own } => {
            clear_own(pane, &shown, timing)?;
            screen = look_again(pane)?;
            if !opts.clear_first && !own.is_empty() {
                paste(pane, &own)?;
                own_push(pane, &own);
                baseline = own;
            }
        }
        Draft::Own(own) => {
            if opts.clear_first {
                clear_own(pane, &own, timing)?;
                screen = look(pane).ok_or_else(|| {
                    SendError::before_write("pane_unavailable", "the pane cannot be captured")
                })?;
            } else {
                baseline = own;
            }
        }
        // The client replaces the draft it showed, and the composer shows just that.
        Draft::Foreign
            if opts.clear_first
                && opts.replaces.as_deref().is_some_and(|r| {
                    !r.trim().is_empty() && judge(screen.composer.as_ref(), r) == Verdict::Exact
                }) =>
        {
            let shown = opts.replaces.clone().unwrap_or_default();
            clear_own(pane, &shown, timing)?;
            screen = look(pane).ok_or_else(|| {
                SendError::before_write("pane_unavailable", "the pane cannot be captured")
            })?;
        }
        // The same with late answers of a terminal around it, or around the prompt itself.
        Draft::Foreign
            if soiled(screen.composer.as_ref(), &text)
                || (opts.clear_first
                    && opts.replaces.as_deref().is_some_and(|r| {
                        !r.trim().is_empty() && soiled(screen.composer.as_ref(), r)
                    })) =>
        {
            let shown = screen.composer.as_ref().map(|c| c.text.clone());
            clear_own(pane, &shown.unwrap_or_default(), timing)?;
            screen = look_again(pane)?;
        }
        Draft::Foreign if opts.force => {
            let shown = typed(&screen).unwrap_or_default();
            *erased = Some(shown.clone());
            clear_any(pane, &shown, timing)?;
            own_forget(pane);
            screen = look_again(pane)?;
        }
        Draft::Foreign => return Err(foreign()),
    }
    let steered = screen.working;
    let had_composer = screen.composer.is_some();

    if text.is_empty() {
        return Ok(SendReport {
            verified: had_composer,
            queued: screen.queued,
            steered,
            ..SendReport::default()
        });
    }

    if !already_there {
        paste(pane, &text)?;
        own_push(pane, &text);
    }
    let expected = format!("{baseline}{text}");

    // The paste has to show in the composer, as exactly the text.
    let mut verified = already_there;
    if !already_there && (opts.submit || had_composer) {
        let mut last = Verdict::Missing;
        if had_composer {
            verified = verify_paste(pane, &text, &expected, timing, &mut last)?;
        } else {
            // The composer cannot be read: it may show by now, and else at least no answers of a
            // terminal may stand before the text.
            let deadline = Instant::now() + timing.paste_timeout;
            std::thread::sleep(timing.settle);
            let first = squash(expected.lines().next().unwrap_or_default());
            loop {
                let screen = look(pane);
                if screen.as_ref().is_some_and(|s| s.composer.is_some()) {
                    verified = verify_paste(pane, &text, &expected, timing, &mut last)?;
                    break;
                }
                if screen.is_some_and(|s| replies::before(&squash(&s.plain), &first)) {
                    return Err(SendError::new(
                        "foreign_draft",
                        Phase::AfterWriteBeforeEnter,
                        false,
                        "answers of a terminal stand before the prompt; nothing was sent, clear the line in the terminal",
                    ));
                }
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(timing.poll);
            }
        }
        if !verified && had_composer {
            return Err(SendError::new(
                "paste_unverified",
                Phase::AfterWriteBeforeEnter,
                false,
                format!(
                    "the prompt did not show in the composer ({}); Enter was not sent",
                    if last == Verdict::Missing {
                        "empty"
                    } else {
                        "other text"
                    }
                ),
            ));
        }
    }

    if !opts.submit {
        return Ok(SendReport {
            verified,
            queued: false,
            steered,
            ..SendReport::default()
        });
    }

    let enter: Vec<&str> = opts.submit_keys.iter().map(String::as_str).collect();
    if !send_keys(pane, &enter) {
        return Err(SendError::after_enter(
            "enter_failed",
            "tmux send-keys Enter failed",
        ));
    }
    if !verified {
        // The composer could not be found: nothing to watch.
        own_forget(pane);
        return Ok(SendReport {
            verified: false,
            queued: false,
            steered,
            ..SendReport::default()
        });
    }

    // The prompt has to leave the composer. Enter once more if it was swallowed.
    let start = Instant::now();
    let mut retried = false;
    loop {
        std::thread::sleep(timing.poll);
        let s = look(pane);
        let holds = s
            .as_ref()
            .is_some_and(|s| judge(s.composer.as_ref(), &expected) == Verdict::Exact);
        if s.is_some() && !holds {
            own_forget(pane);
            // The banner needs a repaint.
            std::thread::sleep(timing.poll * 2);
            let queued = look(pane).map_or(s.is_some_and(|s| s.queued), |s| s.queued);
            return Ok(SendReport {
                verified: true,
                queued,
                steered,
                ..SendReport::default()
            });
        }
        let elapsed = start.elapsed();
        if !retried && elapsed >= timing.submit_timeout / 2 {
            retried = true;
            if !send_keys(pane, &enter) {
                return Err(SendError::after_enter(
                    "enter_failed",
                    "tmux send-keys Enter failed",
                ));
            }
        }
        if elapsed >= timing.submit_timeout {
            return Err(SendError::after_enter(
                "submit_unconfirmed",
                "the prompt is still in the composer after Enter",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_bytes_are_rejected() {
        assert!(validate_prompt("fix it\n\tand test").is_ok());
        for bad in ["a\x1b[2Jb", "a\x03", "a\rb", "a\x7f", "a\u{85}b", "\0"] {
            let e = validate_prompt(bad).unwrap_err();
            assert_eq!(e.code, "invalid_prompt");
            assert_eq!(e.phase, Phase::BeforeWrite);
            assert!(!e.duplicate_risk);
        }
        assert_eq!(normalize_prompt("a\r\nb"), "a\nb");
    }

    fn composer(text: &str) -> Composer {
        Composer {
            prefix: '❯',
            text: text.to_string(),
            placeholder: false,
        }
    }

    #[test]
    fn the_composer_is_judged_against_the_prompt() {
        let c = composer("fix the\nfailing test");
        assert_eq!(judge(Some(&c), "fix the failing test"), Verdict::Exact);
        assert_eq!(judge(Some(&c), "fix the other test"), Verdict::Foreign);
        // A paste the agent has only partly drawn yet is not someone else's text
        assert_eq!(
            judge(Some(&composer("part one,")), "part one, part two"),
            Verdict::Arriving
        );
        assert_eq!(
            judge(Some(&composer("part one, part t")), "part one, part two"),
            Verdict::Arriving
        );
        assert_eq!(
            judge(Some(&composer("part three")), "part one, part two"),
            Verdict::Foreign
        );
        assert_eq!(judge(Some(&composer("")), "x"), Verdict::Missing);
        assert_eq!(judge(None, "x"), Verdict::Missing);
        let bash = Composer {
            prefix: '!',
            text: "ls -la".into(),
            placeholder: false,
        };
        assert_eq!(judge(Some(&bash), "!ls -la"), Verdict::Exact);
    }

    #[test]
    fn a_collapsed_paste_marker_stands_for_the_text() {
        let prompt = format!("summarise this:\n{}", "line of log\n".repeat(30));
        let marker = composer("summarise this:\n[Pasted text #1 +30 lines]");
        assert_eq!(judge(Some(&marker), &prompt), Verdict::Exact);
        let only = composer("[Pasted text #2 +40 lines]");
        assert_eq!(judge(Some(&only), &prompt), Verdict::Exact);
        // Text before the marker that is not the start of the prompt is someone else's.
        let other = composer("hello [Pasted text #1 +30 lines]");
        assert_eq!(
            judge(Some(&composer("[Pasted text +30 lines]")), &prompt),
            Verdict::Exact
        );
        assert_eq!(judge(Some(&other), &prompt), Verdict::Foreign);
    }

    #[test]
    fn the_own_draft_log_survives_a_restart() {
        let dir = std::env::temp_dir().join(format!("th-own-{}", std::process::id()));
        let path = dir.join("state").join("own-drafts.json");
        let _ = std::fs::remove_dir_all(&dir);
        // Nothing saved yet: empty
        assert!(own_load(&path).is_empty());
        let mut log = OwnLog::new();
        log.insert("%7".into(), vec!["first".into(), " and more".into()]);
        own_save(&path, &log);
        // What the next daemon reads back
        assert_eq!(own_load(&path), log);
        assert!(!path.with_extension("json.tmp").exists());
        // A broken file is an empty log, not an error
        std::fs::write(&path, b"{not json").unwrap();
        assert!(own_load(&path).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn draft_chips_resolve_to_the_uploads_in_order() {
        let dir = std::env::temp_dir().join(format!("th-chips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = ImageStore::new(dir.join("up"));
        let (a, pa) = store.save_upload("image/png", None, b"first").unwrap();
        let (b, pb) = store
            .save_upload("image/png", Some("shot.png"), b"second")
            .unwrap();
        let pane = "%chips-aligned";
        own_push(pane, &format!("{}\n{}\nlook", pa.display(), pb.display()));
        let chips = draft_chips(pane, "[Image #3][Image #4] look", &store);
        assert_eq!(
            chips,
            vec![
                ImageChip {
                    marker: "[Image #3]".into(),
                    image: Some(a.id)
                },
                ImageChip {
                    marker: "[Image #4]".into(),
                    image: Some(b.id)
                },
            ]
        );
        // A chip the daemon never pasted (desktop paste) breaks the alignment: none resolves
        let chips = draft_chips(pane, "[Image #3][Image #4][Image #5]", &store);
        assert_eq!(chips.len(), 3);
        assert!(chips.iter().all(|c| c.image.is_none()));
        // No chips, no work
        assert!(draft_chips(pane, "plain", &store).is_empty());
        assert!(
            draft_chips("%chips-none", "[Image #1]", &store)[0]
                .image
                .is_none()
        );
        own_forget(pane);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn message_chips_map_distinct_chips_to_images_in_order() {
        let img = |id: &str| ImageRef {
            id: id.into(),
            url: format!("/v1/images/{id}"),
            mime_type: "image/png".into(),
            alt: None,
        };
        let text = "a [Image #2] b [Image #5] again [Image #2]";
        let chips = message_chips(text, &[img("x"), img("y")]);
        let got: Vec<_> = chips
            .iter()
            .map(|c| (c.marker.as_str(), c.image.as_deref()))
            .collect();
        assert_eq!(got, [("[Image #2]", Some("x")), ("[Image #5]", Some("y"))]);
        // More chips than images: the rest stays open
        let chips = message_chips(text, &[img("x")]);
        assert_eq!(chips[1].image, None);
        // No images or no chips: nothing
        assert!(message_chips(text, &[]).is_empty());
        assert!(message_chips("plain", &[img("x")]).is_empty());
    }

    #[test]
    fn image_chips_become_their_paths_again() {
        let own = "look /home/u/.cache/tmux-harness/uploads/a1.png and /home/u/.cache/tmux-harness/uploads/b2.jpg";
        let shown = "look [Image #7] and [Image #8] plus what I typed";
        let edited = "look again [Image #8], then [Image #7]";
        assert_eq!(
            expand_image_markers(edited, shown, own).unwrap(),
            "look again /home/u/.cache/tmux-harness/uploads/b2.jpg, then /home/u/.cache/tmux-harness/uploads/a1.png"
        );
        // Without chips nothing changes
        assert_eq!(expand_image_markers("plain", shown, own).unwrap(), "plain");
        // A chip of an image pasted in the terminal has no path
        let e = expand_image_markers("see [Image #9]", "see [Image #9]", "").unwrap_err();
        assert_eq!(e.code, "image_unknown");
        // `[Image #x]` is no chip
        assert_eq!(
            expand_image_markers("[Image #x]", shown, own).unwrap(),
            "[Image #x]"
        );
    }

    #[test]
    fn an_image_path_shown_as_an_image_marker_still_matches() {
        let sent = "the plus button should open a menu /home/u/.cache/tmux-harness/uploads/a1.png\n\nand why /home/u/.cache/tmux-harness/uploads/b2.png";
        assert!(consistent(
            "the plus button should open a menu [Image #7] and why [Image #8]",
            sent
        ));
        assert!(consistent(
            "the plus button should open a menu [Image #7]\n\nand why [Image #8]",
            sent
        ));
        // Other text is still other text
        assert!(!consistent(
            "something else [Image #7] and why [Image #8]",
            sent
        ));
        // A marker must stand for something
        assert!(!consistent("menu [Image #1]", "menu"));
        // Not a marker: `[Image #x]` with no number is literal text
        assert!(consistent("see [Image #x]", "see [Image #x]"));
    }

    #[test]
    fn a_subagents_view_is_told_from_the_main_agents() {
        let rule = "─".repeat(40);
        let screen = |list: &str| format!("● main\n{rule}\n❯ Message\n{rule}\n  status\n\n{list}");
        let view = |list: &str| in_subagent_view(&agent_rows(&screen(list)));
        // Claude Code 2.1.358
        assert!(view(
            "  ◯ main\n  ◯ general-purpose  Run a  26s\n❯ ● general-purpose  Run b  25s"
        ));
        assert!(!view("  ● main\n❯ ◯ general-purpose  Run a  26s"));
        assert!(!view("❯ ● main\n  ◯ general-purpose  Run a  26s"));
        // No list, or something else
        assert!(!view(""));
        assert!(!view("  ◯ other\n  ● thing"));
        // What the agent wrote above the composer is no list
        assert!(!in_subagent_view(&agent_rows(&format!(
            "  ◯ main\n  ● general-purpose  x\n{rule}\n❯ \n{rule}\n  status"
        ))));
        assert_eq!(
            agent_rows(&screen("❯ ◯ main\n  ● Explore  x")),
            [
                AgentRow {
                    main: true,
                    viewed: false,
                    pointed: true
                },
                AgentRow {
                    main: false,
                    viewed: true,
                    pointed: false
                },
            ]
        );
    }

    #[test]
    fn own_text_is_told_from_a_foreign_draft() {
        let pane = "%own-test-1";
        own_forget(pane);
        own_push(pane, "first draft");
        assert_eq!(
            classify(pane, Some(&composer("first draft"))),
            Draft::Own("first draft".into())
        );
        assert_eq!(
            classify(pane, Some(&composer("typed by a human"))),
            Draft::Foreign
        );
        own_push(pane, " and more");
        assert_eq!(
            classify(pane, Some(&composer("first draft and more"))),
            Draft::Own("first draft and more".into())
        );
        let mut ph = composer("");
        ph.placeholder = true;
        assert_eq!(classify(pane, Some(&ph)), Draft::Empty);
        own_forget(pane);
        assert_eq!(
            classify(pane, Some(&composer("first draft"))),
            Draft::Foreign
        );
    }
}
