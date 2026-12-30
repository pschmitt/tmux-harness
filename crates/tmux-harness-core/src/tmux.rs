use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::Value;

use crate::config::{self, Probe};
use crate::dialog::detect_dialog;
pub use crate::gate::PaneStamp;
use crate::images::ImageStore;
use crate::model::{
    AgentKind, AgentLook, CreateSessionRequest, CreateWindowRequest, Dialog, Panel, PanelKind,
    PendingAttachment, Process, SessionInfo, WindowInfo,
};
use crate::quick::Home;
use crate::run::{Answer, Tmux, TmuxError, Tool, failed};

/// One tmux pane as `list-panes` reports it, before any agent detection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneRow {
    pub tmux_session: String,
    /// `#{session_name}`: for display only, it can change; target by `tmux_session`.
    pub tmux_session_name: String,
    pub window_id: String,
    pub window_index: u32,
    pub window_name: String,
    pub pane_id: String,
    pub pane_pid: u32,
    pub cwd: String,
    /// `#{pane_current_command}`: changes when the foreground program does.
    pub command: String,
    pub state: Option<String>,
    /// Unix seconds of the last state change (`@harness_since`).
    pub since: Option<u64>,
    pub prompt: Option<String>,
    /// The pane's `@agent` option, which agent wrappers set to name the
    /// variant they start (`claude-work`).
    pub agent_option: Option<String>,
    /// `#{pane_title}`: what the program in the pane set with an escape
    /// sequence (OpenCode names the session it shows, `OC | <title>`).
    pub pane_title: String,
    /// What changes when the pane's screen does (see [`crate::gate`]).
    pub stamp: PaneStamp,
    /// The pane option `@follow_owner`: the agent pane this pane is a panel
    /// of (see [`panel_of`]).
    pub follow_owner: Option<String>,
    /// `#{pane_dead}`: the command ended and `remain-on-exit` keeps the pane.
    pub dead: bool,
    /// `#{pane_dead_status}` of a dead pane.
    pub dead_status: Option<i32>,
    /// `@harness_panel_kind`, `@harness_panel_src` and `@harness_panel_progress` of a panel.
    pub panel_kind: Option<String>,
    pub panel_src: Option<String>,
    pub panel_progress: Option<String>,
    /// `@harness_hooks_seen`: the session id whose hooks reached a daemon (see
    /// [`write_hooks_seen`]).
    pub hooks_seen: Option<String>,
}

/// The title prefix the `follow` pattern puts on a panel's pane.
const PANEL_TITLE_PREFIX: &str = "follow: ";

/// The panel a pane is: it names an agent pane in `@follow_owner`. The owner
/// is not checked here (the registry keeps the panels of known sessions).
pub fn panel_of(row: &PaneRow) -> Option<(&str, Panel)> {
    let owner = row.follow_owner.as_deref()?;
    let title = row.pane_title.as_str();
    let title = title.strip_prefix(PANEL_TITLE_PREFIX).unwrap_or(title);
    Some((
        owner,
        Panel {
            pane_id: row.pane_id.clone(),
            title: title.trim().to_string(),
            running: !row.dead,
            exit_status: row.dead.then_some(row.dead_status).flatten(),
            kind: row
                .panel_kind
                .as_deref()
                .map(PanelKind::parse)
                .unwrap_or_default(),
            src: row.panel_src.clone(),
            progress: row
                .panel_progress
                .as_deref()
                .and_then(|j| serde_json::from_str(j).ok()),
        },
    ))
}

/// The panels of `rows` by the pane of their owner, in listing order.
pub fn panels_by_owner(rows: &[PaneRow]) -> HashMap<String, Vec<Panel>> {
    let mut map: HashMap<String, Vec<Panel>> = HashMap::new();
    for (owner, panel) in rows.iter().filter_map(panel_of) {
        map.entry(owner.to_string()).or_default().push(panel);
    }
    map
}

/// Discover all live tmux panes running Claude Code, Codex, or Antigravity (`agy`).
pub fn discover_sessions(panes: &[PaneRow]) -> Vec<SessionInfo> {
    if panes.is_empty() {
        return Vec::new();
    }
    let children_map = build_process_tree();
    panes
        .iter()
        .filter_map(|pane| inspect_with_tree(pane, &children_map))
        .collect()
}

/// Detects the agent in one pane. Unlike [`discover_sessions`] this does not
/// walk all of `/proc`: it only descends from the pane's own process.
pub fn inspect_pane(pane: &PaneRow) -> Option<SessionInfo> {
    inspect_with_tree(pane, &process_subtree(pane.pane_pid))
}

fn inspect_with_tree(pane: &PaneRow, tree: &HashMap<u32, Vec<u32>>) -> Option<SessionInfo> {
    // A panel is never a conversation, whatever runs in it
    if pane.follow_owner.is_some() {
        return None;
    }
    let (kind, sid, transcript, process) = find_pane_agent(
        pane.pane_pid,
        &pane.cwd,
        &pane.pane_id,
        &pane.pane_title,
        tree,
    )?;
    let look = agent_look(kind, &process, pane.agent_option.as_deref());
    // The options outlive an agent that was killed: they tell nothing about the next one
    let current = pane
        .since
        .is_none_or(|since| told_since(since, process_start_ms(process.pid), now_ms()));
    Some(SessionInfo {
        id: format!("{}:{sid}", kind.as_str()),
        agent: kind,
        tmux_session: pane.tmux_session.clone(),
        tmux_session_name: pane.tmux_session_name.clone(),
        window_id: pane.window_id.clone(),
        window_index: pane.window_index,
        window_name: pane.window_name.clone(),
        pane_id: pane.pane_id.clone(),
        cwd: pane.cwd.clone(),
        state: pane.state.clone().filter(|_| current),
        since: pane.since.filter(|_| current),
        prompt: pane.prompt.clone().filter(|_| current),
        transcript_path: transcript.to_string_lossy().into_owned(),
        title: None,
        last_snippet: None,
        options: Vec::new(),
        dialog: None,
        model: None,
        tasks: Vec::new(),
        artifacts: Vec::new(),
        look,
        live: Default::default(),
        panels: Vec::new(),
        process: started(process.pid).map(|started| Process {
            pane_pid: pane.pane_pid,
            pid: process.pid,
            started,
        }),
    })
}

/// The agent process found in a pane.
struct AgentProcess {
    pid: u32,
    comm: String,
}

/// The variant, label, icon and colour of an agent: the config's rules (the
/// pane's `@agent` option, then the process's arguments and environment),
/// else the built-in entry of its kind.
fn agent_look(kind: AgentKind, process: &AgentProcess, agent_option: Option<&str>) -> AgentLook {
    let config = config::current();
    let probe = config.needs_probe().then(|| Probe::from_proc(process.pid));
    match config.resolve(
        kind.as_str(),
        Some(&process.comm),
        agent_option,
        probe.as_ref(),
    ) {
        Some(entry) => {
            let mut look = entry.look();
            look.agent_id.get_or_insert_with(|| kind.as_str().into());
            look
        }
        None => AgentLook {
            agent_id: Some(kind.as_str().into()),
            ..AgentLook::default()
        },
    }
}

/// All panes of the tmux server, or only the pane `only` (then somebody waits
/// for it). Only [`TmuxError::NoServer`] means that there are none; after any
/// other error they are unknown. Never starts a server.
pub fn list_pane_rows(only: Option<&str>) -> Result<Vec<PaneRow>, TmuxError> {
    // A terminal of the web UI is a session grouped with the one it shows
    // (`@harness_viewer`, see docs/web.md): it lists the same panes again
    let filter = match only {
        Some(pane) => format!("#{{?@harness_viewer,0,#{{==:#{{pane_id}},{pane}}}}}"),
        None => "#{?@harness_viewer,0,1}".into(),
    };
    let mut query = Tmux::query(["list-panes", "-a", "-F", LIST_FORMAT, "-f", &filter]);
    if only.is_some() {
        query = query.interactive();
    }
    let out = query.run()?;
    if out.truncated {
        // The panes at the end would look closed
        return Err(TmuxError::Failed("the list of panes is too long".into()));
    }
    Ok(parse_pane_rows(&out.stdout))
}

/// Whether `process` still runs, in this pane.
pub fn runs_in(pane_id: &str, process: Process) -> Result<bool, TmuxError> {
    if started(process.pid) != Some(process.started) {
        return Ok(false);
    }
    let filter = format!("#{{?@harness_viewer,0,#{{==:#{{pane_id}},{pane_id}}}}}");
    let panes = Tmux::query(["list-panes", "-a", "-F", "#{pane_pid}", "-f", &filter]);
    match panes.interactive().run() {
        Ok(out) => Ok(out.stdout.trim() == process.pane_pid.to_string()),
        Err(TmuxError::NoServer) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether a state of `since` (unix seconds) can be one of a process that started at
/// `started_ms`. Yes when the start is unknown or makes no sense (a guest system may show
/// another boot time). Some seconds of tolerance: the boot time moves with the clock.
fn told_since(since: u64, started_ms: Option<u64>, now_ms: u64) -> bool {
    started_ms.is_none_or(|ms| ms > now_ms || (since + 5) * 1000 >= ms)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Whether this very process still runs (not another one with its number).
pub fn still_runs(process: &Process) -> bool {
    started(process.pid) == Some(process.started)
}

/// `starttime` of a process, in clock ticks since the boot.
fn started(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The 22nd field; the name before the 3rd may hold spaces and brackets
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(19)?.parse().ok()
}

/// True when the pane's window is the active one of an attached session: the
/// user is looking at it.
pub fn pane_looked_at(pane_id: &str) -> bool {
    // Without an answer, we cannot mark the agent as seen by the user.
    Tmux::query([
        "display-message",
        "-p",
        "-t",
        pane_id,
        "#{&&:#{window_active},#{session_attached}}",
    ])
    .run()
    .is_ok_and(|out| !out.truncated && out.stdout.trim() == "1")
}

/// Writes the pane's state options (`@harness_state`, `@harness_since`,
/// `@harness_prompt`; a `None` unsets one) in one tmux call and, with
/// `notify`, then runs the global `@harness-on-state-change` for the pane.
pub fn write_pane_state(
    pane_id: &str,
    state: Option<&str>,
    since: Option<u64>,
    prompt: Option<&str>,
    notify: bool,
) {
    let since = since.map(|s| s.to_string());
    let mut args: Vec<&str> = Vec::new();
    for (option, value) in [
        ("@harness_state", state),
        ("@harness_since", since.as_deref()),
        ("@harness_prompt", prompt),
    ] {
        if !args.is_empty() {
            args.push(";");
        }
        args.extend(["set-option", "-p"]);
        if value.is_none() {
            args.push("-u");
        }
        args.extend(["-t", pane_id, option]);
        args.extend(value);
    }
    if notify {
        args.extend([
            ";",
            "run-shell",
            "-C",
            "-t",
            pane_id,
            "#{E:@harness-on-state-change}",
        ]);
    }
    let _ = Tmux::write(args).run();
}

/// Remembers in the pane that the hooks of `session` reach the daemon: a
/// restarted daemon knows it at once instead of suspecting them missing.
pub fn write_hooks_seen(pane_id: &str, session: &str) {
    let _ = Tmux::write([
        "set-option",
        "-p",
        "-t",
        pane_id,
        "@harness_hooks_seen",
        session,
    ])
    .run();
}

#[derive(Clone, Debug)]
pub struct PaneSnapshot {
    /// Always empty: the agent state comes from the registry, not the pane.
    pub state: (Option<String>, Option<String>),
    pub modal: Option<String>,
    /// The approval or choice dialog open in the pane.
    pub dialog: Option<Dialog>,
    pub pane_error: Option<String>,
    pub draft: Option<String>,
    pub attachments: Vec<PendingAttachment>,
    /// The agent holds prompts sent while it works (Claude's "Press up to
    /// edit queued messages").
    pub queued: bool,
    /// A foreground command shows Claude's "ctrl+b to run in background" hint.
    pub can_background: bool,
    /// Claude shows "Compacting conversation…" with its spinner.
    pub compacting: bool,
}

impl PaneSnapshot {
    /// What a pane that could not be captured looks like.
    pub fn empty() -> Self {
        Self {
            state: (None, None),
            modal: None,
            dialog: None,
            pane_error: None,
            draft: None,
            attachments: Vec::new(),
            queued: false,
            can_background: false,
            compacting: false,
        }
    }
}

/// Poll modal, pane error, and optional pending draft in a SINGLE `tmux` process
/// (instead of 3 separate forks per tick).
pub fn poll_pane_snapshot(pane_id: &str, images: &ImageStore, include_draft: bool) -> PaneSnapshot {
    let Some(output) = capture_with_cursor(pane_id) else {
        return PaneSnapshot::empty();
    };
    let (full, cursor) = split_cursor(&output);
    snapshot_from_capture_at(full, cursor, (None, None), include_draft, images)
}

/// Analyse an ANSI pane capture (`capture-pane -e -p`): open modal, pane error and, when
/// `include_draft` is set, the unsubmitted draft and its attachments. `state` is passed through.
/// Split out of [`poll_pane_snapshot`] so captures can be tested without a tmux server.
pub fn snapshot_from_capture(
    raw_pane: &str,
    state: (Option<String>, Option<String>),
    include_draft: bool,
    images: &ImageStore,
) -> PaneSnapshot {
    snapshot_from_capture_at(raw_pane, None, state, include_draft, images)
}

/// Like [`snapshot_from_capture`], with the pane's cursor: `capture-pane` strips the spaces at
/// the end of a line, and the cursor tells how many of them the draft ends with.
pub fn snapshot_from_capture_at(
    raw_pane: &str,
    cursor: Option<PaneCursor>,
    state: (Option<String>, Option<String>),
    include_draft: bool,
    images: &ImageStore,
) -> PaneSnapshot {
    let plain_pane: String = raw_pane
        .lines()
        .map(strip_ansi)
        .collect::<Vec<_>>()
        .join("\n");
    let modal = detect_open_modal_from_capture(&plain_pane);
    let dialog = detect_dialog(&plain_pane);
    let pane_error = detect_pane_error_from_capture(&plain_pane);
    let queued = detect_queued(&plain_pane);
    let can_background = detect_can_background(&plain_pane);
    let compacting = detect_compacting(&plain_pane);
    let (draft, attachments) = if include_draft {
        let text = extract_pending_prompt(raw_pane, cursor);
        let atts = extract_pending_attachments(raw_pane, text.as_deref(), images);
        (text, atts)
    } else {
        (None, Vec::new())
    };
    PaneSnapshot {
        state,
        modal,
        dialog,
        pane_error,
        draft,
        attachments,
        queued,
        can_background,
        compacting,
    }
}

// Screen fallback: only for a pane that never delivered a hook (see `Compaction`); agy has no
// compaction channel.
/// FALLBACK, for a session that delivers no hooks (the hooks are the source, see
/// `Compaction` in the daemon's hub). Whether Claude compacts the conversation: its status line "✶ Compacting conversation… (6m 20s
/// · ↓ 5.2k tokens)", the spinner's glyph first, within the last rows of the screen. Only a line
/// that starts with the glyph and the words counts: prose that mentions compaction (a bullet, a
/// quote, a message of the user) does not.
pub(crate) fn detect_compacting(plain_pane: &str) -> bool {
    /// What Claude's spinner cycles through ("*" in terminals without the others).
    const SPINNER: &[char] = &['·', '✢', '✳', '✶', '✻', '✽', '*', '∗'];
    let lines: Vec<&str> = plain_pane
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines[lines.len().saturating_sub(15)..].iter().any(|line| {
        let mut chars = line.chars();
        chars.next().is_some_and(|c| SPINNER.contains(&c))
            && chars
                .as_str()
                .trim_start()
                .strip_prefix("Compacting conversation")
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['…', '.', ' ', '(']))
    })
}

// Screen fallback: Claude has no event for "a foreground command can be moved to the background";
// the rule is read only while the hooks say a foreground Bash runs (`HookFacts`), or without tool hooks.
// agy has no channel at all.
/// Whether a foreground command can be moved to the background: Claude Code
/// shows "ctrl+b to run in background" on the tool's line (inside tmux:
/// "ctrl+b ctrl+b (twice) to run in background", after the first press
/// "Press Ctrl-B again to run in background"), in any case, often in
/// parentheses and possibly wrapped over two lines. agy's hint, "Press ctrl+b
/// to send a long task to the background.", counts as well.
pub(crate) fn detect_can_background(plain_pane: &str) -> bool {
    let lines: Vec<&str> = plain_pane
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let text = lines[lines.len().saturating_sub(15)..]
        .join(" ")
        .to_lowercase()
        .replace("ctrl-b", "ctrl+b")
        .replace("ctrl + b", "ctrl+b");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.contains("ctrl+b to send a long task to the background") {
        return true;
    }
    text.match_indices("run in background").any(|(i, _)| {
        let before = &text[..i];
        let start = before.char_indices().rev().nth(50).map_or(0, |(at, _)| at);
        before[start..].contains("ctrl+b")
    })
}

/// Ctrl+B straight to the pane, once.
pub fn press_background(pane_id: &str) -> Result<(), String> {
    send_keys(pane_id, &["C-b"])
}

/// Moves the pane's foreground command to the background: Ctrl+B straight
/// to the pane (not through tmux's prefix handling), then a look at the
/// screen. Claude inside tmux wants it twice ("press again"), so the key is
/// sent at most twice; success when the hint is gone.
pub fn run_in_background(pane_id: &str) -> Result<(), String> {
    const PRESSES: usize = 2;
    let shows_hint = || -> Result<bool, String> {
        let output = capture_with_cursor_rows(pane_id, 30).ok_or("could not read the pane")?;
        let (full, _) = split_cursor(&output);
        let plain: Vec<String> = full.lines().map(strip_ansi).collect();
        Ok(detect_can_background(&plain.join("\n")))
    };
    if !shows_hint()? {
        return Err("no command is running in the foreground".into());
    }
    for _ in 0..PRESSES {
        send_keys(pane_id, &["C-b"])?;
        // The agent redraws within a moment; look a few times before pressing again
        for _ in 0..8 {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if !shows_hint()? {
                return Ok(());
            }
        }
    }
    Err("the command is still in the foreground".into())
}

/// Opens a `pipe-pane -O` of the pane's output to `command` unless the pane has a pipe already
/// (`-o`: a pipe the user opened stays). Failures are ignored: the pane may be gone.
pub fn tap_pane_output(pane_id: &str, command: &str) {
    let _ = Tmux::write(["pipe-pane", "-o", "-O", "-t", pane_id, command]).run();
}

/// Placeholders an agent shows in its empty input line; never a draft.
const INPUT_HINTS: &[&str] = &["Press up to edit queued messages"];

// Screen fallback: Claude's transcript counts the queue (`queue-operation` records, see
// `claude_facts`); this hint is read only for a session whose transcript cannot be read, and for
// agy, whose files say what may wait but not whether it still does (`agy_queue`).
/// Whether the agent shows queued prompts: its input line's hint says so.
pub(crate) fn detect_queued(plain_pane: &str) -> bool {
    // The pane's last lines that show something: below a short screen are empty rows.
    let lines: Vec<&str> = plain_pane
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(15)..]
        .iter()
        // The second is agy's, after the queued prompt itself
        .any(|l| {
            l.contains("Press up to edit queued messages")
                || l.trim_end().ends_with("(alt+m to send immediately)")
        })
}

/// Capture any unsubmitted prompt text and pending attachments currently staged in a tmux pane.
pub fn capture_pending_state(
    pane_id: &str,
    images: &ImageStore,
) -> (Option<String>, Vec<PendingAttachment>) {
    let Some(output) = capture_with_cursor_rows(pane_id, 30) else {
        return (None, Vec::new());
    };
    let (raw, cursor) = split_cursor(&output);
    let text = extract_pending_prompt(raw, cursor);
    let attachments = extract_pending_attachments(raw, text.as_deref(), images);
    (text, attachments)
}

/// Capture any unsubmitted prompt text currently typed into a Claude/Codex/Antigravity tmux pane.
pub fn capture_pending_prompt(pane_id: &str) -> Option<String> {
    let output = capture_with_cursor_rows(pane_id, 30)?;
    let (raw, cursor) = split_cursor(&output);
    extract_pending_prompt(raw, cursor)
}

/// Where a pane's cursor is: column and row in the visible pane, and the pane's height.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaneCursor {
    pub x: usize,
    pub y: usize,
    pub pane_height: usize,
}

const CURSOR_MARK: &str = "@@th-cursor@@ ";

/// An ANSI capture of the pane's last lines, followed by a line with its cursor, from a single
/// `tmux` process. Split it with [`split_cursor`].
fn capture_with_cursor(pane_id: &str) -> Option<String> {
    capture_with_cursor_query(pane_id, 30, false).ok().flatten()
}

/// [`capture_with_cursor`] with the last `rows` lines (and the visible pane).
/// Used during a user action, ahead of background capture work.
pub(crate) fn capture_with_cursor_rows(pane_id: &str, rows: usize) -> Option<String> {
    capture_with_cursor_query(pane_id, rows, true)
        .ok()
        .flatten()
}

fn capture_with_cursor_query(
    pane_id: &str,
    rows: usize,
    interactive: bool,
) -> Result<Option<String>, TmuxError> {
    let format = format!("{CURSOR_MARK}#{{cursor_x}} #{{cursor_y}} #{{pane_height}}");
    let start = format!("-{rows}");
    capture_text(
        &[
            "capture-pane",
            "-e",
            "-p",
            "-t",
            pane_id,
            "-S",
            &start,
            ";",
            "display-message",
            "-p",
            "-t",
            pane_id,
            &format,
        ],
        interactive,
    )
}

/// A truncated capture cannot establish what the pane is showing.
fn capture_text(args: &[&str], interactive: bool) -> Result<Option<String>, TmuxError> {
    let query = Tmux::query(args.iter().copied());
    let query = if interactive {
        query.interactive()
    } else {
        query
    };
    query
        .run()
        .map(|out| (!out.truncated).then_some(out.stdout))
}

/// The capture and the cursor of [`capture_with_cursor`]'s output.
pub(crate) fn split_cursor(output: &str) -> (&str, Option<PaneCursor>) {
    let body = output.trim_end_matches('\n');
    let Some(start) = body.rfind(CURSOR_MARK) else {
        return (output, None);
    };
    let mut nums = body[start + CURSOR_MARK.len()..]
        .split_whitespace()
        .map(|n| n.parse::<usize>().ok());
    let cursor = match (
        nums.next().flatten(),
        nums.next().flatten(),
        nums.next().flatten(),
    ) {
        (Some(x), Some(y), Some(pane_height)) => Some(PaneCursor { x, y, pane_height }),
        _ => None,
    };
    (&output[..start], cursor)
}

/// Terminal columns a char takes (an approximation: wide East Asian and emoji ranges take two).
fn char_width(c: char) -> usize {
    match c as u32 {
        0x0300..=0x036F | 0x200B..=0x200F | 0xFE00..=0xFE0F => 0,
        0x1100..=0x115F
        | 0x2E80..=0xA4CF
        | 0xAC00..=0xD7A3
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE6F
        | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6
        | 0x1F300..=0x1F64F
        | 0x1F900..=0x1F9FF
        | 0x20000..=0x3FFFD => 2,
        _ => 1,
    }
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

/// The spaces the draft on a pane line ends with, which `capture-pane` strips: the distance
/// between the end of the text on the line (not its box border or padding) and the cursor. Zero
/// when the cursor sits elsewhere, in the border, or within the text.
fn trailing_spaces(plain_line: &str, cursor_x: usize) -> usize {
    let line = plain_line.trim_end();
    let (body, border) = match line.strip_suffix(['│', '┃', '|']) {
        Some(rest) => (rest.trim_end(), Some(display_width(rest))),
        None => (line, None),
    };
    let end = display_width(body);
    if cursor_x <= end || border.is_some_and(|b| cursor_x >= b) {
        return 0;
    }
    cursor_x - end
}

// Screen fallback: no channel (image chips of the composer exist only on the screen).
fn extract_pending_attachments(
    raw: &str,
    prompt_text: Option<&str>,
    images: &ImageStore,
) -> Vec<PendingAttachment> {
    let mut out = Vec::new();
    let plain_lines: Vec<String> = raw.lines().map(strip_ansi).collect();

    // 1. Antigravity ("1 media attached (clipboard, 60 KB, image/png)") in bottom ~12 lines
    for line in plain_lines.iter().rev().take(12) {
        let trimmed = line.trim();
        if let Some(idx) = trimmed.find("media attached") {
            let start = trimmed[..idx]
                .rfind(|c: char| !c.is_ascii_digit() && c != ' ')
                .map(|i| i + 1)
                .unwrap_or(0);
            let rest = trimmed[start..].trim();
            let clean = rest
                .split("(ctrl+o")
                .next()
                .unwrap_or(rest)
                .trim()
                .to_string();
            let mime = if clean.contains("image/") {
                Some("image/png".to_string())
            } else {
                None
            };
            if !clean.is_empty() && !out.iter().any(|a: &PendingAttachment| a.label == clean) {
                out.push(PendingAttachment {
                    label: clean,
                    mime_type: mime,
                    image_url: None,
                });
            }
        }
    }

    // 2. Claude Code "[Image #N]" tokens and local file paths inside the pending prompt text
    if let Some(text) = prompt_text {
        let mut cursor = text;
        while let Some(start) = cursor.find("[Image #") {
            let after = &cursor[start + 1..];
            if let Some(end) = after.find(']') {
                let label = after[..end].to_string();
                if !out.iter().any(|a| a.label == label) {
                    out.push(PendingAttachment {
                        label,
                        mime_type: Some("image/*".into()),
                        image_url: None,
                    });
                }
                cursor = &after[end + 1..];
            } else {
                break;
            }
        }
        for tok in text.split_whitespace() {
            let candidate = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | ','));
            if !candidate.starts_with('/') {
                continue;
            }
            let p = Path::new(candidate);
            if !p.is_file() {
                continue;
            }
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| candidate.to_string());
            if out.iter().any(|a| a.label == name) {
                continue;
            }
            if let Some(img) = images.register_file(p, None) {
                out.push(PendingAttachment {
                    label: name,
                    mime_type: Some(img.mime_type),
                    image_url: Some(img.url),
                });
            } else {
                out.push(PendingAttachment {
                    label: name,
                    mime_type: None,
                    image_url: None,
                });
            }
        }
    }
    out
}

/// What the composer (the agent's input box) shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composer {
    /// The character before the input: `❯`, `>`, `›` or Claude's bash-mode `!`.
    pub prefix: char,
    /// The text of the input, without the prefix and without dim text (the
    /// placeholder or a suggestion). Spaces at the end are kept when the
    /// cursor shows them.
    pub text: String,
    /// The input shows nothing but dim text: the agent's placeholder or
    /// suggestion, which is not a draft.
    pub placeholder: bool,
}

impl Composer {
    /// The prompt as the user typed it: the text of the input, with the `!` of
    /// bash mode put back.
    pub fn typed(&self) -> String {
        if self.prefix == '!' && !self.text.is_empty() {
            format!("!{}", self.text)
        } else {
            self.text.clone()
        }
    }

    /// Whether the input holds something the user (or we) typed.
    pub fn has_text(&self) -> bool {
        !self.text.trim().is_empty()
    }
}

/// Rows of the pane the draft extraction accepts between the two rules of the composer.
const DRAFT_MAX_ROWS: usize = 12;

// Screen fallback: no channel (no agent exposes the unsent text of its composer).
fn extract_pending_prompt(raw: &str, cursor: Option<PaneCursor>) -> Option<String> {
    let c = read_composer(raw, cursor, DRAFT_MAX_ROWS)?;
    if !c.has_text() || c.placeholder {
        return None;
    }
    let typed = c.typed();
    // Late answers of a terminal are nobody's draft
    match crate::replies::without(&typed) {
        Some("") => None,
        Some(rest) => Some(rest.to_string()),
        None => Some(typed),
    }
}

/// The line `raw` (with SGR codes) without its dim text, and whether it had any.
fn split_dim(raw: &str) -> (String, bool) {
    let mut out = String::with_capacity(raw.len());
    let mut sgr = SgrState::default();
    let mut had_dim = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                let mut params = String::new();
                let mut fin = '\0';
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        fin = ch;
                        break;
                    }
                    params.push(ch);
                }
                if fin == 'm' {
                    sgr.apply(&params);
                }
            }
            continue;
        }
        if sgr.dim() {
            had_dim |= !c.is_whitespace();
        } else {
            out.push(c);
        }
    }
    (out, had_dim)
}

/// The text style of an SGR stream, as far as telling dim text from typed text needs.
#[derive(Default)]
struct SgrState {
    faint: bool,
    /// A grey foreground: the 16-colour bright black or a dark grey of the palette.
    grey: bool,
}

impl SgrState {
    fn dim(&self) -> bool {
        self.faint || self.grey
    }

    fn apply(&mut self, params: &str) {
        let nums: Vec<Option<u32>> = if params.is_empty() {
            vec![Some(0)]
        } else {
            params
                .split([';', ':'])
                .map(|p| {
                    if p.is_empty() {
                        Some(0)
                    } else {
                        p.parse().ok()
                    }
                })
                .collect()
        };
        let mut i = 0;
        while i < nums.len() {
            match nums[i] {
                Some(0) => *self = Self::default(),
                Some(2) => self.faint = true,
                Some(22) => self.faint = false,
                Some(90) => self.grey = true,
                Some(30..=37 | 39 | 91..=97) => self.grey = false,
                Some(38) => {
                    // 38;5;N and 38;2;R;G;B: a grey is dim, a colour is not.
                    match nums.get(i + 1).copied().flatten() {
                        Some(5) => {
                            let n = nums.get(i + 2).copied().flatten();
                            self.grey = matches!(n, Some(8 | 59 | 102 | 145 | 237..=250));
                            i += 2;
                        }
                        Some(2) => {
                            let rgb: Vec<u32> = (2..=4)
                                .filter_map(|k| nums.get(i + k).copied().flatten())
                                .collect();
                            self.grey = rgb.len() == 3
                                && rgb[0].abs_diff(rgb[1]) < 12
                                && rgb[1].abs_diff(rgb[2]) < 12
                                && rgb[0] < 170;
                            i += 4;
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// Whether `line` is a rule with a title, `───── my topic ─`: how many characters of the title may
/// take two columns.
fn titled_rule(line: &str) -> Option<usize> {
    let title = line.trim_matches('─');
    let edge = line.chars().take_while(|c| *c == '─').count();
    (edge >= 3
        && line.ends_with('─')
        && title.starts_with(' ')
        && title.ends_with(' ')
        && !title.trim().is_empty())
    .then(|| title.chars().filter(|c| !c.is_ascii()).count())
}

// Screen fallback: no channel (send verification: whether the composer holds the prompt before
// Enter and empties after it).
/// The composer in an ANSI pane capture: the block between the last two equally long rules (agy
/// puts a shorter one above a message in the chat; Claude writes the session's name into the upper
/// one) whose first line starts with a prompt character, at most `max_rows` rows high. Dim text (a placeholder, a
/// suggestion) is told from typed text by its SGR style and never part of `text`.
pub fn read_composer(raw: &str, cursor: Option<PaneCursor>, max_rows: usize) -> Option<Composer> {
    let lines: Vec<&str> = raw.lines().collect();
    let plain: Vec<String> = lines.iter().map(|l| strip_ansi(l)).collect();
    let styled: Vec<(String, bool)> = lines.iter().map(|l| split_dim(l)).collect();

    // Find horizontal rule lines (16+ box-drawing dashes) near the bottom of the pane, and those
    // with a title in them: Claude writes the name of the session into the upper one.
    let mut rules: Vec<(usize, usize)> = Vec::new();
    let mut titled = std::collections::HashMap::new();
    for (i, line) in plain.iter().enumerate() {
        let trimmed = line.trim();
        let len = trimmed.chars().count();
        if len >= 16 && trimmed.chars().all(|c| matches!(c, '─' | '━' | '-')) {
            rules.push((i, len));
        } else if let Some(wide) = titled_rule(trimmed) {
            rules.push((i, len));
            titled.insert(i, wide);
        }
    }

    // Walk rule pairs from bottom to top looking for the prompt box starting with ❯, >, ›, or !.
    for pair in rules.windows(2).rev() {
        let ((top, top_len), (bot, bot_len)) = (pair[0], pair[1]);
        // A character of the title may be two columns wide
        let same = match titled.get(&top) {
            Some(wide) => (top_len..=top_len + wide).contains(&bot_len),
            None => top_len == bot_len,
        };
        if !same || titled.contains_key(&bot) || bot <= top + 1 || bot - top > max_rows {
            continue;
        }
        let block_plain = &plain[top + 1..bot];
        let block_vis = &styled[top + 1..bot];
        let Some(first_idx) = block_plain.iter().position(|l| !l.trim().is_empty()) else {
            continue;
        };
        let first_plain = block_plain[first_idx].trim_start();
        let Some(prefix) = ['❯', '>', '›', '!']
            .into_iter()
            .find(|p| first_plain.starts_with(*p))
        else {
            continue;
        };

        // What is not dim: the first line without its prefix, then the other lines.
        let strip_prefix = |s: &str| -> String {
            let t = s.trim_start();
            t.strip_prefix(prefix)
                .unwrap_or(t)
                .trim_start_matches([' ', '\u{a0}'])
                .trim_end()
                .to_string()
        };
        let mut any_dim = block_vis.iter().any(|(_, d)| *d);
        let mut hint = false;

        // The row of the pane the cursor is on, as an index into `lines`.
        let cursor_row = cursor
            .filter(|c| c.pane_height <= lines.len() && c.y < c.pane_height)
            .map(|c| lines.len() - c.pane_height + c.y);
        let mut collected = Vec::new();
        // The cursor row of the last collected line, when the cursor is on it.
        let mut cursor_on_last = None;
        let first_rest = strip_prefix(&block_vis[first_idx].0);
        if INPUT_HINTS.iter().any(|h| first_rest.starts_with(h)) {
            hint = true;
        } else if !first_rest.is_empty() {
            collected.push(first_rest);
            cursor_on_last =
                (cursor_row == Some(top + 1 + first_idx)).then_some(top + 1 + first_idx);
        }
        for (k, extra) in block_vis[first_idx + 1..].iter().enumerate() {
            let t = extra.0.trim();
            if !t.is_empty() {
                collected.push(t.to_string());
                let abs = top + 2 + first_idx + k;
                cursor_on_last = (cursor_row == Some(abs)).then_some(abs);
            }
        }
        let mut joined = collected.join("\n").trim().to_string();
        // The spaces the user typed last: `capture-pane` cuts them off, the cursor stands behind.
        if let (Some(row), Some(c)) = (cursor_on_last, cursor)
            && !joined.is_empty()
        {
            joined.push_str(&" ".repeat(trailing_spaces(&styled[row].0, c.x)));
        }
        if hint {
            any_dim = true;
        }
        let placeholder = joined.trim().is_empty() && any_dim;
        return Some(Composer {
            prefix,
            text: joined,
            placeholder,
        });
    }
    None
}

pub(crate) fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    chars.next();
                    for ch in chars.by_ref() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                // OSC, as in a hyperlink: up to BEL or ST (`ESC \`)
                Some(']') => {
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Send a user prompt (possibly multiline) into a live tmux pane: pasted, verified, then Enter
/// (see [`crate::send`]).
pub fn send_text(pane_id: &str, agent: AgentKind, text: &str) -> Result<(), String> {
    send_text_opts(pane_id, agent, text, true, false)
}

/// [`crate::send::send_prompt`] for callers that only want to know whether it worked.
pub fn send_text_opts(
    pane_id: &str,
    agent: AgentKind,
    text: &str,
    submit: bool,
    clear_first: bool,
) -> Result<(), String> {
    crate::send::send_prompt(
        pane_id,
        text,
        &crate::send::SendOptions::new(agent, submit, clear_first),
    )
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Why the keys of an answer were not sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResponseError {
    /// The pane shows no dialog: a key would land in the composer.
    NoDialog,
    /// The pane shows another dialog than the one the answer is for.
    Stale,
    Failed(String),
}

impl From<String> for ResponseError {
    fn from(e: String) -> Self {
        Self::Failed(e)
    }
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoDialog => "no dialog is open in the terminal",
            Self::Stale => "another dialog is open by now",
            Self::Failed(e) => e,
        })
    }
}

/// The dialog an answer is for, read from the screen right before the key:
/// `expected` is the id of the dialog the user saw.
fn dialog_to_answer(pane_id: &str, expected: Option<&str>) -> Result<Dialog, ResponseError> {
    let dialog = detect_pane_dialog(pane_id)
        .ok_or(ResponseError::NoDialog)?
        .with_content_id();
    match expected {
        Some(id) if dialog.id.as_deref() != Some(id) => Err(ResponseError::Stale),
        _ => Ok(dialog),
    }
}

/// Send an approval or response key sequence into a live tmux pane. An answer
/// to a dialog is typed only while the pane shows one (the one with the id
/// `dialog`, when given).
pub fn send_response(
    pane_id: &str,
    agent: AgentKind,
    action: &str,
    text: Option<&str>,
    dialog: Option<&str>,
) -> Result<(), ResponseError> {
    match action {
        "approve" => {
            let d = dialog_to_answer(pane_id, dialog)?;
            if d.numbered {
                send_keys(pane_id, &[approve_key(&d)])?;
            } else {
                choose_by_cursor(pane_id, &d, label_position(&d, "yes"))?;
            }
        }
        "deny" => {
            let d = dialog_to_answer(pane_id, dialog)?;
            if d.numbered {
                send_keys(pane_id, &[deny_key(&d)])?;
            } else {
                choose_by_cursor(pane_id, &d, label_position(&d, "no"))?;
            }
        }
        // `interrupt` stops the running turn: the Escape key, unless a structured
        // backend (the Codex app-server) takes it first
        "escape" | "interrupt" => send_keys(pane_id, &["Escape"])?,
        // Ctrl+B moves a foreground command to the background (Claude, agy)
        "background" => {
            if !matches!(agent, AgentKind::Claude | AgentKind::Agy) {
                return Err("only Claude and agy can run a command in the background from the keys (OpenCode has an API call, Codex none)".to_string().into());
            }
            run_in_background(pane_id)?;
        }
        other if other.starts_with("option:") => {
            let key = &other["option:".len()..];
            let [digit @ b'1'..=b'9'] = key.as_bytes() else {
                return Err(format!("invalid option: {key}").into());
            };
            let d = dialog_to_answer(pane_id, dialog)?;
            if d.numbered {
                send_keys(pane_id, &[key])?;
            } else {
                // A chooser without digits is moved to, not typed at
                let n = usize::from(digit - b'1');
                choose_by_cursor(pane_id, &d, (n < d.options.len()).then_some(n))?;
            }
        }
        "keys" => {
            if let Some(t) = text {
                send_text(pane_id, agent, t)?;
            }
        }
        other => return Err(format!("unknown response action: {other}").into()),
    }
    Ok(())
}

/// The index of the first option whose label starts with `word`, in any case.
fn label_position(dialog: &Dialog, word: &str) -> Option<usize> {
    dialog
        .options
        .iter()
        .position(|o| o.label.to_lowercase().starts_with(word))
}

/// Answers a chooser whose options carry no digit: arrow keys from the
/// option the cursor is on to option `index`, then Enter.
fn choose_by_cursor(pane_id: &str, dialog: &Dialog, index: Option<usize>) -> Result<(), String> {
    let target = index.ok_or("the dialog has no such option")?;
    let from = dialog.options.iter().position(|o| o.selected).unwrap_or(0);
    let step = if target >= from { "Down" } else { "Up" };
    let mut keys = vec![step; target.abs_diff(from)];
    keys.push("Enter");
    send_keys(pane_id, &keys)
}

/// The key that approves a dialog: its first option.
fn approve_key(dialog: &Dialog) -> &str {
    dialog.options.first().map_or("1", |o| o.key.as_str())
}

/// The key that denies a dialog: the "No" option, else the last one.
fn deny_key(dialog: &Dialog) -> &str {
    dialog
        .options
        .iter()
        .find(|o| o.label.to_lowercase().starts_with("no"))
        .or(dialog.options.last())
        .map_or("2", |o| o.key.as_str())
}

/// The environment an agent started from here gets. agy reports its status
/// with OSC 7501 only to terminals that answer its query, which tmux does not
/// do, unless it is told to.
fn launch_env(agent: AgentKind) -> Vec<&'static str> {
    match agent {
        AgentKind::Agy => vec!["AGY_CLI_OSC7501=on"],
        _ => Vec::new(),
    }
}

/// Ends the pane's copy mode, if it is in one: while somebody has scrolled up, tmux takes the
/// keys for itself (Enter copies, Escape clears the selection) and the agent never gets them.
/// Without a mode this does nothing. An error only when tmux did not answer: then the keys that
/// would follow are better not sent.
pub fn leave_copy_mode(pane_id: &str) -> Result<(), TmuxError> {
    match Tmux::write(["copy-mode", "-q", "-t", pane_id]).run_batch() {
        Ok(_) | Err(TmuxError::NoServer) => Ok(()),
        Err(error) => Err(error),
    }
}

/// Runs a tmux command that changes something; its output.
fn write(args: &[&str]) -> Result<String, String> {
    match Tmux::write(args.iter().copied()).run() {
        Ok(out) => Ok(out.stdout),
        Err(error) => Err(failed(args[0], &error)),
    }
}

pub fn send_keys(pane_id: &str, keys: &[&str]) -> Result<(), String> {
    leave_copy_mode(pane_id).map_err(|e| format!("no keys were sent: {e}"))?;
    let mut args = vec!["send-keys", "-t", pane_id];
    args.extend(keys);
    write(&args).map(drop)
}

/// Fields 12 to 15 are [`PaneStamp::parse`]'s, 16 to 18 the panel's (`@follow_owner`, `pane_dead`,
/// `pane_dead_status`), 19 is the session name, 20 to 22 the panel's kind, source and progress
/// (`@harness_panel_*`), 23 the session whose hooks were seen; the prompt comes last because it may hold tabs.
const LIST_FORMAT: &str = "#{session_id}\t#{window_id}\t#{window_index}\t#{window_name}\t#{pane_id}\t#{pane_pid}\t#{pane_current_path}\t#{pane_current_command}\t#{@harness_state}\t#{@harness_since}\t#{@agent}\t#{pane_title}\t#{window_activity}\t#{history_size}\t#{cursor_x}\t#{cursor_y}\t#{@follow_owner}\t#{pane_dead}\t#{pane_dead_status}\t#{session_name}\t#{@harness_panel_kind}\t#{@harness_panel_src}\t#{@harness_panel_progress}\t#{@harness_hooks_seen}\t#{@harness_prompt}";

fn parse_pane_rows(text: &str) -> Vec<PaneRow> {
    let mut panes = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.splitn(25, '\t').collect();
        if fields.len() < 8 {
            continue;
        }
        let Ok(window_index) = fields[2].parse::<u32>() else {
            continue;
        };
        // A pane whose command ended has no pid; only a panel is kept then
        // (`remain-on-exit`), for its exit status
        let is_panel = fields.get(16).is_some_and(|s| !s.trim().is_empty());
        let Some(pane_pid) = fields[5]
            .parse::<u32>()
            .ok()
            .or_else(|| is_panel.then_some(0))
        else {
            continue;
        };
        let state = fields
            .get(8)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let since = fields.get(9).and_then(|s| s.trim().parse().ok());
        let prompt = fields
            .get(24)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let opt = |i: usize| {
            fields
                .get(i)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let agent_option = fields
            .get(10)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let pane_title = fields
            .get(11)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let follow_owner = fields
            .get(16)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let dead = fields.get(17).is_some_and(|s| s.trim() == "1");
        let dead_status = fields.get(18).and_then(|s| s.trim().parse().ok());
        panes.push(PaneRow {
            tmux_session: fields[0].to_string(),
            tmux_session_name: fields.get(19).map(|s| s.to_string()).unwrap_or_default(),
            window_id: fields[1].to_string(),
            window_index,
            window_name: fields[3].to_string(),
            pane_id: fields[4].to_string(),
            pane_pid,
            cwd: fields[6].to_string(),
            command: fields[7].to_string(),
            state,
            since,
            prompt,
            agent_option,
            pane_title,
            stamp: fields.get(12..16).map(PaneStamp::parse).unwrap_or_default(),
            follow_owner,
            dead,
            dead_status,
            panel_kind: opt(20),
            panel_src: opt(21),
            panel_progress: opt(22),
            hooks_seen: opt(23),
        });
    }
    panes
}

/// The process tree below `root` only, in the shape of [`build_process_tree`],
/// from `/proc/PID/task/TID/children`. Falls back to the full walk on kernels
/// without that file.
fn process_subtree(root: u32) -> HashMap<u32, Vec<u32>> {
    let mut tree: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        let Ok(tasks) = fs::read_dir(format!("/proc/{pid}/task")) else {
            continue;
        };
        for task in tasks.flatten() {
            let path = task.path().join("children");
            let Ok(text) = fs::read_to_string(&path) else {
                if pid == root {
                    return build_process_tree();
                }
                continue;
            };
            for child in text
                .split_whitespace()
                .filter_map(|c| c.parse::<u32>().ok())
            {
                tree.entry(pid).or_default().push(child);
                stack.push(child);
            }
        }
    }
    tree
}

fn build_process_tree() -> HashMap<u32, Vec<u32>> {
    let mut tree: HashMap<u32, Vec<u32>> = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return tree;
    };
    for entry in entries.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Some(ppid) = read_ppid(pid) {
            tree.entry(ppid).or_default().push(pid);
        }
    }
    tree
}

fn read_ppid(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let after_comm = stat.rsplit_once(')')?.1;
    after_comm.split_whitespace().nth(1)?.parse().ok()
}

fn find_pane_agent(
    root_pid: u32,
    cwd: &str,
    pane_id: &str,
    pane_title: &str,
    tree: &HashMap<u32, Vec<u32>>,
) -> Option<(AgentKind, String, PathBuf, AgentProcess)> {
    let config = config::current();
    let fallback_id = || format!("pane-{}", pane_id.trim_start_matches('%'));
    let mut stack = vec![root_pid];
    while let Some(pid) = stack.pop() {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm"))
            .unwrap_or_default()
            .trim()
            .to_string();
        // The built-in rules first, then the config's `processes`.
        let kind =
            if matches!(comm.as_str(), "claude" | ".claude-wrapped") || is_version_name(&comm) {
                Some(AgentKind::Claude)
            } else if matches!(comm.as_str(), "codex" | ".codex-wrapped") {
                Some(AgentKind::Codex)
            } else if matches!(comm.as_str(), "agy" | ".agy-wrapped")
                || comm.starts_with("antigravity")
                || comm.starts_with(".antigravity")
            {
                Some(AgentKind::Agy)
            } else if matches!(comm.as_str(), "opencode" | ".opencode-wrapped") {
                Some(AgentKind::Opencode)
            } else {
                config.kind_for_process(&comm)
            };
        if let Some(kind) = kind {
            let (sid, path) = match kind {
                AgentKind::Claude => resolve_claude(pid, cwd),
                AgentKind::Codex => resolve_codex(pid),
                AgentKind::Agy => resolve_agy(pid),
                AgentKind::Opencode => resolve_opencode(cwd, pane_title, pid, pane_id),
            }
            .unwrap_or_else(|| {
                let path = if kind == AgentKind::Opencode {
                    opencode_db_path().unwrap_or_default()
                } else {
                    PathBuf::new()
                };
                (fallback_id(), path)
            });
            return Some((kind, sid, path, AgentProcess { pid, comm }));
        }
        if let Some(children) = tree.get(&pid) {
            stack.extend(children.iter().copied());
        }
    }
    None
}

fn is_version_name(comm: &str) -> bool {
    let parts: Vec<&str> = comm.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn proc_env(pid: u32, key: &str) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/environ")).ok()?;
    let prefix = format!("{key}=");
    for item in raw.split(|&b| b == 0) {
        if let Ok(s) = std::str::from_utf8(item)
            && let Some(val) = s.strip_prefix(&prefix)
        {
            return Some(val.to_string());
        }
    }
    None
}

fn resolve_claude(pid: u32, cwd: &str) -> Option<(String, PathBuf)> {
    let home = std::env::var("HOME").ok()?;
    let cfg = proc_env(pid, "CLAUDE_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.claude"));
    let session_meta = PathBuf::from(&cfg)
        .join("sessions")
        .join(format!("{pid}.json"));
    let sid = fs::read_to_string(&session_meta)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| {
            v.get("sessionId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })?;

    let encoded_cwd = encode_claude_cwd(cwd);
    let direct = PathBuf::from(&cfg)
        .join("projects")
        .join(&encoded_cwd)
        .join(format!("{sid}.jsonl"));
    if direct.is_file() {
        return Some((sid, direct));
    }
    // Fallback: search projects/*/<sid>.jsonl
    let projects = PathBuf::from(&cfg).join("projects");
    if let Ok(dirs) = fs::read_dir(&projects) {
        for dir in dirs.flatten() {
            let candidate = dir.path().join(format!("{sid}.jsonl"));
            if candidate.is_file() {
                return Some((sid, candidate));
            }
        }
    }
    None
}

fn encode_claude_cwd(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn resolve_codex(pid: u32) -> Option<(String, PathBuf)> {
    let fds = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    for entry in fds.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        let name = target.file_name()?.to_string_lossy();
        if name.starts_with("rollout-") && name.ends_with(".jsonl") {
            let sid =
                extract_uuid(&name).unwrap_or_else(|| name.trim_end_matches(".jsonl").to_string());
            return Some((sid, target));
        }
    }
    None
}

fn resolve_agy(pid: u32) -> Option<(String, PathBuf)> {
    // Only match open file descriptors owned by THIS exact agy process so a fresh
    // conversation never steals another pane's transcript ID.
    let (mut open, mut log) = (None, None);
    for entry in fs::read_dir(format!("/proc/{pid}/fd")).ok()?.flatten() {
        let Ok(target) = fs::read_link(entry.path()) else {
            continue;
        };
        if open.is_none() {
            open = agy_transcript_from_path(&target);
        }
        if target.extension().is_some_and(|e| e == "log")
            && target.parent().is_some_and(|d| d.ends_with("log"))
        {
            log = Some(target);
        }
    }
    // Attached to the shared server, which holds the files (the window opens one only for a
    // moment): the window's own log says what it shows
    if let Some(log) = &log
        && let Some(client) = crate::agy_log::client(log, pid)
    {
        let sid = client.conversation?;
        crate::agy_server::note_window(&sid, pid, None);
        let transcript = log
            .parent()?
            .parent()?
            .join("brain")
            .join(&sid)
            .join(".system_generated/logs/transcript.jsonl");
        return Some((sid, transcript));
    }
    let open = open?;
    crate::agy_log::not_a_client(&open.0);
    let port = log.and_then(|log| crate::agy_log::own_port(&log, pid));
    crate::agy_server::note_window(&open.0, pid, port);
    Some(open)
}

fn agy_transcript_from_path(path: &Path) -> Option<(String, PathBuf)> {
    let s = path.to_string_lossy();
    // Match <appDataDir>/brain/<id>/...
    if let Some(idx) = s.find("/brain/") {
        let rest = &s[idx + "/brain/".len()..];
        let id = rest.split('/').next().unwrap_or("").to_string();
        if !id.is_empty() {
            let root = &s[..idx];
            let transcript = PathBuf::from(root)
                .join("brain")
                .join(&id)
                .join(".system_generated/logs/transcript.jsonl");
            return Some((id, transcript));
        }
    }
    // Match <appDataDir>/conversations/<id>.db(.wal/.shm) or <appDataDir>/presence/<id>.lock
    for marker in ["/conversations/", "/presence/"] {
        if let Some(idx) = s.find(marker) {
            let rest = &s[idx + marker.len()..];
            let file = rest.split('/').next().unwrap_or("");
            let id = file
                .strip_suffix(".db-wal")
                .or_else(|| file.strip_suffix(".db-shm"))
                .or_else(|| file.strip_suffix(".db"))
                .or_else(|| file.strip_suffix(".lock"))
                .unwrap_or("")
                .to_string();
            if !id.is_empty() {
                let root = &s[..idx];
                let transcript = PathBuf::from(root)
                    .join("brain")
                    .join(&id)
                    .join(".system_generated/logs/transcript.jsonl");
                return Some((id, transcript));
            }
        }
    }
    None
}

/// Detect whether an interactive TUI modal/picker (e.g. /model, /resume, /config, /permissions)
/// is currently open in `pane_id`. Returns a short human-readable label when detected.
pub fn detect_open_modal(pane_id: &str) -> Option<String> {
    let text = capture_plain(pane_id, 60)?;
    detect_open_modal_from_capture(&text)
        .or_else(|| detect_dialog(&text).map(|_| "Approval dialog".to_string()))
}

/// A plain capture of the last `lines` lines of `pane_id` during a user action.
pub fn capture_plain(pane_id: &str, lines: u32) -> Option<String> {
    capture_plain_query(pane_id, lines, true).ok().flatten()
}

fn capture_plain_query(
    pane_id: &str,
    lines: u32,
    interactive: bool,
) -> Result<Option<String>, TmuxError> {
    let start = format!("-{lines}");
    capture_text(
        &["capture-pane", "-p", "-t", pane_id, "-S", &start],
        interactive,
    )
}

/// What one read of a panel's pane returns.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PanelScreen {
    /// `#{history_size}` at the read.
    pub history_size: u32,
    /// The newest history lines asked for, oldest first, with their SGR colours.
    pub history: Vec<String>,
    /// The visible lines with their colours, the blank ones at the end dropped.
    pub screen: Vec<String>,
}

const PANEL_MARK: &str = "@@th-panel@@";

/// Reads a panel's pane in one `tmux` process: its `history_size`, the newest
/// `history_lines` lines of its history (`capture-pane -e -p -S -N -E -1`; none
/// when 0) and the visible screen. A failed capture retains its typed error.
pub fn capture_panel(pane_id: &str, history_lines: usize) -> Result<PanelScreen, TmuxError> {
    let size = format!("{PANEL_MARK}size #{{history_size}}");
    let start = format!("-{history_lines}");
    let screen = format!("{PANEL_MARK}screen");
    let mut args = vec!["display-message", "-p", "-t", pane_id, &size];
    if history_lines > 0 {
        args.extend([
            ";",
            "capture-pane",
            "-e",
            "-p",
            "-t",
            pane_id,
            "-S",
            &start,
            "-E",
            "-1",
        ]);
    }
    args.extend([
        ";",
        "display-message",
        "-p",
        "-t",
        pane_id,
        &screen,
        ";",
        "capture-pane",
        "-e",
        "-p",
        "-t",
        pane_id,
    ]);
    let output = capture_text(&args, false)?
        .ok_or_else(|| TmuxError::Failed("panel capture truncated".into()))?;
    parse_panel_capture(&output).ok_or_else(|| TmuxError::Failed("malformed panel capture".into()))
}

/// [`capture_panel`]'s output: the size marker, the history, the screen marker, the screen.
pub fn parse_panel_capture(out: &str) -> Option<PanelScreen> {
    let rest = out.strip_prefix(PANEL_MARK)?.strip_prefix("size ")?;
    let (size, rest) = rest.split_once('\n')?;
    let (history, screen) = rest.split_once(&format!("{PANEL_MARK}screen\n"))?;
    Some(PanelScreen {
        history_size: size.trim().parse().ok()?,
        history: history.lines().map(str::to_string).collect(),
        screen: visible_lines(screen),
    })
}

/// The lines of a `capture-pane -e -p` output without the blank ones at the
/// end (a line is blank when nothing is left of it after the colour
/// sequences and the spaces are removed).
pub fn visible_lines(captured: &str) -> Vec<String> {
    let mut lines: Vec<String> = captured.lines().map(str::to_string).collect();
    while lines
        .last()
        .is_some_and(|l| strip_ansi(l).trim().is_empty())
    {
        lines.pop();
    }
    lines
}

/// What changed between two screens of a panel: the new number of lines and
/// the lines that differ by index (the lines past the old end included).
/// `None` when the screens are equal.
pub fn diff_lines(old: &[String], new: &[String]) -> Option<(usize, Vec<(usize, String)>)> {
    let changes: Vec<(usize, String)> = new
        .iter()
        .enumerate()
        .filter(|(i, line)| old.get(*i) != Some(*line))
        .map(|(i, line)| (i, line.clone()))
        .collect();
    (old.len() != new.len() || !changes.is_empty()).then_some((new.len(), changes))
}

/// Sends Ctrl-C to one pane (the stop of a panel).
pub fn send_interrupt(pane_id: &str) -> Result<(), String> {
    send_keys(pane_id, &["C-c"])
}

const BATCH_MARK: &str = "@@th-capture@@ ";

/// Plain captures of several panes (`(pane id, last lines)`) from a single
/// `tmux` process: one `display-message` marker and one `capture-pane` per
/// pane, joined with `;`. tmux stops a command sequence at the first error
/// (a pane that closed meanwhile), so the panes that did not come back are
/// captured one by one after an ordinary refusal. A timeout, busy runner or
/// truncated output does not fan out into per-pane requests.
pub fn capture_plain_many(requests: &[(String, u32)]) -> HashMap<String, String> {
    match requests {
        [] => return HashMap::new(),
        [(pane, lines)] => {
            return capture_plain_query(pane, *lines, false)
                .ok()
                .flatten()
                .map(|text| HashMap::from([(pane.clone(), text)]))
                .unwrap_or_default();
        }
        _ => {}
    }
    let mut args = Vec::new();
    for (i, (pane, lines)) in requests.iter().enumerate() {
        if i > 0 {
            args.push(";".into());
        }
        args.extend([
            "display-message".into(),
            "-p".into(),
            "-t".into(),
            pane.clone(),
            // A literal `%1` would be expanded by strftime.
            format!("{BATCH_MARK}#{{pane_id}}"),
            ";".into(),
            "capture-pane".into(),
            "-p".into(),
            "-t".into(),
            pane.clone(),
            "-S".into(),
            format!("-{lines}"),
        ]);
    }
    let panes: Vec<&str> = requests.iter().map(|(p, _)| p.as_str()).collect();
    let Ok(batch) = Tmux::query(args.iter().map(String::as_str)).run_batch() else {
        return HashMap::new();
    };
    let out = batch.output;
    let (text, complete) = completed_batch_text(
        &out.stdout,
        out.truncated,
        batch.refused.as_deref(),
        &format!("{BATCH_MARK}\n"),
    );
    let found = parse_marked_captures(text, &panes, complete);
    if out.truncated || !batch.refused.as_deref().is_some_and(pane_missing) {
        return found;
    }
    capture_missing(requests, found, |pane, lines| {
        capture_plain_query(pane, lines, false)
    })
}

/// When a pane is already gone, tmux prints an empty marker for that pane
/// and then refuses its capture. The preceding section is complete. Without
/// that marker (or when the runner truncated stdout), drop the last section
/// conservatively as it may have been interrupted.
fn completed_batch_text<'a>(
    text: &'a str,
    truncated: bool,
    refused: Option<&str>,
    empty_marker: &str,
) -> (&'a str, bool) {
    if truncated {
        return (text, false);
    }
    match refused {
        None => (text, true),
        Some(message) if message.starts_with("can't find pane: ") => text
            .strip_suffix(empty_marker)
            .map_or((text, false), |text| (text, true)),
        Some(_) => (text, false),
    }
}

fn pane_missing(message: &str) -> bool {
    message.starts_with("can't find pane: ")
}

/// The batch may have stopped at a pane that closed. Keep its known-good
/// captures and retry only missing panes after an ordinary tmux refusal.
/// Once a query stalls, runs out of slots, or cannot start, stop rather than
/// multiplying its deadline by the number of panes left.
fn capture_missing<T>(
    requests: &[(String, u32)],
    mut found: HashMap<String, T>,
    capture: impl Fn(&str, u32) -> Result<Option<T>, TmuxError>,
) -> HashMap<String, T> {
    for (pane, lines) in requests {
        if found.contains_key(pane) {
            continue;
        }
        match capture(pane, *lines) {
            Ok(Some(screen)) => {
                found.insert(pane.clone(), screen);
            }
            Err(TmuxError::Failed(message)) if pane_missing(&message) => continue,
            Ok(None) | Err(_) => break,
        }
    }
    found
}

/// Splits the output of [`capture_plain_many`]'s command into one capture per
/// pane. `panes` is the order of the request; a section starts at its marker
/// line. After a failed run (`complete` is false) the last section is dropped:
/// the command that failed may have been its own `capture-pane`, which would
/// read as an empty screen.
pub(crate) fn parse_marked_captures(
    output: &str,
    panes: &[&str],
    complete: bool,
) -> HashMap<String, String> {
    let mut sections: Vec<(&str, String)> = Vec::new();
    let mut next = 0;
    for line in output.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        if let Some(pane) = panes.get(next)
            && bare.strip_prefix(BATCH_MARK) == Some(*pane)
        {
            sections.push((pane, String::new()));
            next += 1;
        } else if let Some((_, text)) = sections.last_mut() {
            text.push_str(line);
        }
    }
    if !complete {
        sections.pop();
    }
    sections
        .into_iter()
        .map(|(pane, text)| (pane.to_string(), text))
        .collect()
}

const SCREEN_MARK: &str = "@@th-screen@@ ";

/// An `-e` capture of a pane's last lines and the pane's cursor, from
/// [`capture_screens_many`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawScreen {
    /// `capture-pane -e -p`: the history lines asked for and the visible pane,
    /// with SGR sequences.
    pub raw: String,
    pub cursor: Option<PaneCursor>,
}

/// SGR-carrying captures of several panes (`(pane id, last lines)`) from a
/// single `tmux` process: per pane one `display-message` (marker, cursor and
/// pane height) and one `capture-pane -e`, joined with `;`. As with
/// [`capture_plain_many`], panes that did not come back (one closed meanwhile:
/// tmux stops the list at the first error) are captured one by one, and panes
/// that cannot be captured are left out.
pub fn capture_screens_many(requests: &[(String, u32)]) -> HashMap<String, RawScreen> {
    let one = |pane: &str, lines: u32| {
        capture_with_cursor_query(pane, lines as usize, false).map(|out| {
            out.map(|out| {
                let (raw, cursor) = split_cursor(&out);
                RawScreen {
                    raw: raw.to_string(),
                    cursor,
                }
            })
        })
    };
    match requests {
        [] => return HashMap::new(),
        [(pane, lines)] => {
            return one(pane, *lines)
                .ok()
                .flatten()
                .map(|s| HashMap::from([(pane.clone(), s)]))
                .unwrap_or_default();
        }
        _ => {}
    }
    let mut args = Vec::new();
    for (i, (pane, lines)) in requests.iter().enumerate() {
        if i > 0 {
            args.push(";".into());
        }
        args.extend([
            "display-message".into(),
            "-p".into(),
            "-t".into(),
            pane.clone(),
            format!("{SCREEN_MARK}#{{pane_id}} #{{cursor_x}} #{{cursor_y}} #{{pane_height}}"),
            ";".into(),
            "capture-pane".into(),
            "-e".into(),
            "-p".into(),
            "-t".into(),
            pane.clone(),
            "-S".into(),
            format!("-{lines}"),
        ]);
    }
    let panes: Vec<&str> = requests.iter().map(|(p, _)| p.as_str()).collect();
    let Ok(batch) = Tmux::query(args.iter().map(String::as_str)).run_batch() else {
        return HashMap::new();
    };
    let out = batch.output;
    let (text, complete) = completed_batch_text(
        &out.stdout,
        out.truncated,
        batch.refused.as_deref(),
        &format!("{SCREEN_MARK}   \n"),
    );
    let found = parse_marked_screens(text, &panes, complete);
    if out.truncated || !batch.refused.as_deref().is_some_and(pane_missing) {
        return found;
    }
    capture_missing(requests, found, one)
}

/// Splits the output of [`capture_screens_many`]'s command, like
/// [`parse_marked_captures`], reading the cursor from the marker line
/// (`MARK %pane x y height`).
pub(crate) fn parse_marked_screens(
    output: &str,
    panes: &[&str],
    complete: bool,
) -> HashMap<String, RawScreen> {
    let mut sections: Vec<(&str, Option<PaneCursor>, String)> = Vec::new();
    let mut next = 0;
    for line in output.split_inclusive('\n') {
        let bare = line.trim_end_matches('\n');
        let header = panes.get(next).and_then(|pane| {
            let rest = bare.strip_prefix(SCREEN_MARK)?.strip_prefix(*pane)?;
            let mut nums = rest.split_whitespace().map(|n| n.parse::<usize>().ok());
            // (A pane id that merely starts with `pane` leaves no space.)
            (rest.is_empty() || rest.starts_with(' ')).then(|| {
                match (
                    nums.next().flatten(),
                    nums.next().flatten(),
                    nums.next().flatten(),
                ) {
                    (Some(x), Some(y), Some(pane_height)) => Some(PaneCursor { x, y, pane_height }),
                    _ => None,
                }
            })
        });
        if let Some(cursor) = header {
            sections.push((panes[next], cursor, String::new()));
            next += 1;
        } else if let Some((_, _, text)) = sections.last_mut() {
            text.push_str(line);
        }
    }
    if !complete {
        sections.pop();
    }
    sections
        .into_iter()
        .map(|(pane, cursor, raw)| (pane.to_string(), RawScreen { raw, cursor }))
        .collect()
}

/// The last `lines` history lines and the visible pane of a capture taken
/// with at least that many history lines: what `capture-pane -S -LINES` would
/// have returned. A capture with less history comes back whole.
pub fn tail_rows(capture: &str, lines: u32, pane_height: Option<usize>) -> &str {
    let Some(height) = pane_height else {
        return capture;
    };
    let keep = lines as usize + height;
    let total = capture.matches('\n').count() + usize::from(!capture.ends_with('\n'));
    if total <= keep {
        return capture;
    }
    let skip = total - keep;
    let mut at = 0;
    for _ in 0..skip {
        match capture[at..].find('\n') {
            Some(i) => at += i + 1,
            None => return "",
        }
    }
    &capture[at..]
}

/// The plain text of an `-e` capture: what `capture-pane -p` shows of the same
/// screen (SGR sequences removed, trailing spaces of a line trimmed).
pub fn plain_of_raw(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for line in raw.split_inclusive('\n') {
        let (body, nl) = match line.strip_suffix('\n') {
            Some(b) => (b, "\n"),
            None => (line, ""),
        };
        out.push_str(strip_ansi(body).trim_end());
        out.push_str(nl);
    }
    out
}

/// One Shift-Tab into `pane_id`.
pub fn press_shift_tab(pane_id: &str) -> Result<(), String> {
    send_keys(pane_id, &["BTab"])
}

/// A pane as the permission-mode cycle drives it (see `mode::cycle_to`).
pub struct PaneModePort<'a>(pub &'a str);

impl crate::mode::ModePort for PaneModePort<'_> {
    fn capture(&mut self) -> Result<String, String> {
        capture_plain(self.0, 60).ok_or_else(|| "tmux capture-pane failed".to_string())
    }
    fn press(&mut self) -> Result<(), String> {
        press_shift_tab(self.0)
    }
    fn wait(&mut self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

impl crate::effort::SliderPort for PaneModePort<'_> {
    fn capture(&mut self) -> Result<String, String> {
        crate::mode::ModePort::capture(self)
    }
    fn key(&mut self, key: &str) -> Result<(), String> {
        send_keys(self.0, &[key])
    }
    fn wait(&mut self, ms: u64) {
        crate::mode::ModePort::wait(self, ms)
    }
}

/// The approval or choice dialog open in `pane_id`, if any.
pub fn detect_pane_dialog(pane_id: &str) -> Option<Dialog> {
    detect_dialog(&capture_plain(pane_id, 60)?)
}

/// A prompt line (`>` / `❯`), but not the cursor row of a numbered menu (`❯ 1. Yes`).
pub(crate) fn is_composer_line(line: &str) -> bool {
    if line == ">" || line == "❯" {
        return true;
    }
    let Some(rest) = line.strip_prefix("> ").or_else(|| line.strip_prefix("❯ ")) else {
        return false;
    };
    let mut chars = rest.trim_start().chars();
    !(chars.next().is_some_and(|c| c.is_ascii_digit()) && matches!(chars.next(), Some('.' | ')')))
}

// Screen fallback: no channel (the pickers and settings menus are TUI-local state in every agent).
pub fn detect_open_modal_from_capture(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    // Only inspect the bottom portion of the pane where modal footers and titles live.
    let tail_start = lines.len().saturating_sub(14);
    let tail = &lines[tail_start..];
    let footer_start = lines.len().saturating_sub(4);
    let footer = &lines[footer_start..];

    // A chooser without digits: the cursor on its option looks like a composer (`❯ No, exit`),
    // but nothing is ever below a composer that reads like this. agy has its status bar there.
    let chooser = |l: &str| {
        let l = l.to_lowercase();
        (l.contains("enter to confirm") && l.contains("esc to cancel"))
            || (l.contains("navigate") && l.ends_with("enter confirm"))
    };
    if footer.iter().rev().take(2).any(|l| chooser(l)) {
        return Some(modal_title(tail));
    }

    // If an active agent prompt line (`>` / `❯`) is visible near the bottom, the composer is open
    // and accepting input (even when agy displays a task list or "esc to cancel" status bar below).
    let prompt_window_start = lines.len().saturating_sub(12);
    let has_active_prompt = lines[prompt_window_start..]
        .iter()
        .any(|l| is_composer_line(l));
    if has_active_prompt {
        return None;
    }

    let has_nav_footer = footer.iter().any(|l| {
        let lower = l.to_lowercase();
        lower.contains("enter to select")
            || lower.contains("enter to confirm")
            || lower.contains("↑/↓ to navigate")
            || lower.contains("↑↓ to navigate")
            || lower.contains("space to toggle")
    });
    if !has_nav_footer {
        return None;
    }

    Some(modal_title(tail))
}

/// A recognizable modal title in the lines above the footer.
fn modal_title(tail: &[&str]) -> String {
    for line in tail {
        let lower = line.to_lowercase();
        if lower.contains("select model")
            || lower.contains("choose a model")
            || lower.contains("switch model")
        {
            return "Select model".into();
        }
        if lower.contains("resume") && lower.contains("session") {
            return "Resume session".into();
        }
        if lower.contains("settings") || lower.contains("configuration") {
            return "Settings".into();
        }
        if lower.contains("permissions") {
            return "Permissions".into();
        }
    }
    "Menu open in terminal".into()
}

/// Detect whether the agent pane is currently displaying a usage/quota limit or API error
/// (e.g. "You've hit your limit", "API Error: 529", "credit balance is too low", "token expired").
pub fn detect_pane_error(pane_id: &str) -> Option<String> {
    let text = capture_plain_query(pane_id, 18, false).ok().flatten()?;
    detect_pane_error_from_capture(&text)
}

// Screen fallback: typed errors come from the agents' structured records; this reads only the
// agent's own retry and error lines that no channel carries (e.g. Claude's in-flight "Retrying").
/// Whether an error line from [`detect_pane_error_from_capture`] is a retry the agent does by
/// itself, not a final error.
pub fn is_retry_line(line: &str) -> bool {
    is_retry_head(&line_head(&line.to_lowercase()))
}

/// The lowercased line without the marker the TUI draws before it ("⎿ ", "● ", "• ", "┃ ").
fn line_head(lower: &str) -> String {
    lower
        .trim_start_matches(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '⎿' | '●' | '•' | '·' | '┃' | '│' | '*' | '-' | ':' | '⚠' | '\u{fe0f}'
                )
        })
        .to_string()
}

/// OpenCode "Retry due · attempt 8 · …", Claude "Retrying in 12s · attempt 3/10", Codex
/// "Reconnecting... 2/5"; "attempt" has to be followed by a number.
fn is_retry_head(head: &str) -> bool {
    let attempt_n = head
        .split("attempt ")
        .skip(1)
        .any(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
    let reconnect_n = head.starts_with("reconnecting")
        && head.contains('/')
        && head.chars().any(|c| c.is_ascii_digit());
    ((head.starts_with("retry due") || head.starts_with("retrying in")) && attempt_n) || reconnect_n
}

pub fn detect_pane_error_from_capture(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return None;
    }
    let start = lines.len().saturating_sub(14);
    for (i, line) in lines.iter().enumerate().skip(start).rev() {
        // Skip user input prompt lines or normal status bars so discussing errors doesn't false-trigger.
        if line.starts_with('>') || line.starts_with('❯') || line.contains("/tasks") {
            continue;
        }
        let lower = line.to_lowercase();
        // The line without the marker the TUI draws before it ("⎿ ", "● ", "• ", "┃ "): an error
        // line starts with the agent's own words, a mention in prose does not
        let head = line_head(&lower);
        // Generic words ("usage limit", "quota exceeded") only count at the start of the line
        let is_quota = lower.contains("you've hit your limit")
            || head.starts_with("usage limit")
            || head.starts_with("claude usage limit")
            || head.starts_with("quota exceeded")
            || lower.contains("exceeded your current quota")
            || lower.contains("out of extra usage")
            || lower.contains("credit balance is too low")
            || head.starts_with("rate limit exceeded")
            || lower.contains("rate_limit_error")
            || head.starts_with("weekly limit reached")
            || head.starts_with("5-hour limit reached")
            || lower.contains("hit your usage limit");
        // An agent's own "Error: …" line (OpenCode, agy) with a provider cause anywhere in it
        let is_error_line = head.starts_with("error")
            && (lower.contains("invalid api key")
                || lower.contains("quota exceeded")
                || lower.contains("resource has been exhausted")
                || lower.contains("usage limit")
                || lower.contains("rate limit")
                || lower.contains("overloaded"));
        let is_api_err = is_error_line
            || head.starts_with("api error")
            || lower.contains("overloaded_error")
            || lower.contains("authentication_error")
            || lower.contains("invalid x-api-key")
            || lower.contains("oauth token has expired")
            || head.starts_with("529 overloaded")
            || head.starts_with("500 internal server error")
            || head.starts_with("502 bad gateway")
            || head.starts_with("503 service unavailable");
        // A provider error the agent retries by itself: OpenCode "Retry due · attempt 8 · Provider
        // request failed with HTTP 504 (…)", Claude "Retrying in 12s · attempt 3/10", Codex
        // "Reconnecting... 2/5"; "attempt" has to be followed by a number
        let is_retry = is_retry_head(&head);
        if is_quota || is_api_err || is_retry {
            // The TUI wraps a long one: an open parenthesis continues on the next line
            let mut full = line.to_string();
            let mut next = i + 1;
            while full.matches('(').count() > full.matches(')').count() && next < lines.len() {
                full.push(' ');
                full.push_str(lines[next]);
                next += 1;
            }
            let clean: String = full.chars().take(200).collect();
            return Some(clean);
        }
    }
    None
}

/// Spawn a new detached tmux window running the requested coding agent.
/// `cmd` with the model flag of a model the user picked: `--model <id>` for
/// every agent (Codex also `-m`). OpenCode's TUI took `--model` until v2,
/// whose TUI refuses it (`Unrecognized flag`; only `opencode run` and
/// `mini` take it), so for it the flag is added only when `cmd --help`
/// lists it, else the model is left out and the session starts with
/// OpenCode's default. Model ids are plain words (`opus`, `claude-opus-4-7`,
/// `gpt-5.5`, `anthropic/claude-sonnet`, `opus[1m]`), so anything else is
/// refused rather than quoted into a shell line.
pub fn launch_with_model(
    kind: AgentKind,
    cmd: &str,
    model: Option<&str>,
) -> Result<String, String> {
    launch_with_model_probe(kind, cmd, model, opencode_takes_model)
}

fn launch_with_model_probe(
    kind: AgentKind,
    cmd: &str,
    model: Option<&str>,
    takes_model: impl FnOnce(&str) -> bool,
) -> Result<String, String> {
    let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) else {
        return Ok(cmd.to_string());
    };
    if !valid_model(model) {
        return Err(format!("invalid model id: {model}"));
    }
    if kind == AgentKind::Opencode && !takes_model(cmd) {
        return Ok(cmd.to_string());
    }
    Ok(format!("{cmd} --model {model}"))
}

/// Whether the top-level help of an agent command lists `--model`.
pub fn help_lists_model_flag(help: &str) -> bool {
    help.lines().any(|l| {
        l.split(|c: char| !(c.is_alphanumeric() || c == '-'))
            .any(|w| w == "--model")
    })
}

/// Asks `cmd --help` (it is the user's own agent command), once per command.
fn opencode_takes_model(cmd: &str) -> bool {
    static SEEN: std::sync::OnceLock<Mutex<HashMap<String, bool>>> = std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&known) = seen.lock().unwrap_or_else(|e| e.into_inner()).get(cmd) {
        return known;
    }
    let Ok(help) = Tool::new("sh", Duration::from_secs(10))
        .args(["-c", &format!("{cmd} --help")])
        .run()
    else {
        // No answer this time; ask again the next time
        return false;
    };
    let takes = help_lists_model_flag(&String::from_utf8_lossy(&help.stdout));
    seen.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cmd.to_string(), takes);
    takes
}

/// Whether `model` is a plain model id.
pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 100
        && !model.starts_with('-')
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._:/@+-[]#".contains(c))
}

/// A reasoning effort (`high`, `xhigh`) or OpenCode model variant: one plain
/// lowercase word, safe to type after `/effort`.
pub fn valid_effort(effort: &str) -> bool {
    (2..=20).contains(&effort.len()) && effort.bytes().all(|c| c.is_ascii_lowercase())
}

/// Opens a window with a new conversation. What only the daemon makes of a
/// request (`quick`, `operation_id`) is not looked at.
pub fn create_session(req: &CreateSessionRequest) -> Result<SessionInfo, String> {
    launch_window(Launch {
        agent: req.agent,
        command: req.command.as_deref(),
        cwd: req.cwd.as_deref(),
        tmux_session: req.tmux_session.as_deref(),
        window_name: req.window_name.as_deref(),
        agent_id: req.agent_id.as_deref(),
        model: req.model.as_deref(),
        prompt: req.prompt.as_deref(),
        resume: None,
        keep_when_dead: false,
    })
}

/// A conversation to resume in a new window: the agent's own id of it and
/// the window index to take when that is free.
#[derive(Clone, Copy)]
pub struct ResumeAt<'a> {
    pub agent_session: &'a str,
    /// `None`: the next free one.
    pub window_index: Option<u32>,
    /// The model to resume with (see [`crate::resume::resume_command`]).
    pub model: Option<&'a str>,
}

/// Everything that starts an agent in a new window.
struct Launch<'a> {
    agent: AgentKind,
    command: Option<&'a str>,
    cwd: Option<&'a str>,
    tmux_session: Option<&'a str>,
    window_name: Option<&'a str>,
    agent_id: Option<&'a str>,
    model: Option<&'a str>,
    /// The first prompt of a new conversation.
    prompt: Option<&'a str>,
    resume: Option<ResumeAt<'a>>,
    /// Its pane stays when it ends, with its last words.
    keep_when_dead: bool,
}

/// Opens a window of `record` running the agent's resume command (see
/// [`crate::resume`]): same tmux session and window name, the old window
/// index when it is free, the old directory.
pub fn resume_session(record: &crate::resume::ClosedRecord) -> Result<SessionInfo, String> {
    launch_window(Launch {
        agent: record.kind,
        command: Some(&record.command),
        cwd: Some(&record.cwd),
        tmux_session: Some(&record.tmux_session),
        window_name: Some(&record.window_name),
        agent_id: record.agent_id.as_deref(),
        model: None,
        prompt: None,
        resume: Some(ResumeAt {
            agent_session: &record.agent_session,
            window_index: Some(record.window_index),
            model: record.model.as_deref(),
        }),
        keep_when_dead: false,
    })
}

/// Opens a window beside `shown` running the resume command of conversation
/// `id`, a branch of the one `shown` has, as the same configured agent.
pub fn branch_conversation(
    shown: &SessionInfo,
    id: &str,
    model: Option<&str>,
) -> Result<SessionInfo, String> {
    if !crate::resume::is_plain_id(id) {
        return Err("not a conversation id".into());
    }
    launch_window(Launch {
        agent: shown.agent,
        command: None,
        cwd: Some(&shown.cwd),
        tmux_session: Some(&shown.tmux_session),
        window_name: Some(&shown.window_name),
        agent_id: shown.look.agent_id.as_deref(),
        model: None,
        prompt: None,
        resume: Some(ResumeAt {
            agent_session: id,
            window_index: None,
            model,
        }),
        keep_when_dead: false,
    })
}

/// What a window that shows a recorded conversation again has of before.
#[derive(Clone, Copy, Default)]
pub struct Reopen<'a> {
    pub window_name: Option<&'a str>,
    pub model: Option<&'a str>,
    /// Its pane stays when the agent ends, with its last words.
    pub keep_when_dead: bool,
}

/// Opens a window running the resume command of the recorded conversation
/// `id` of the configured agent `agent_id`, in its directory.
pub fn resume_conversation(
    kind: AgentKind,
    agent_id: &str,
    id: &str,
    cwd: &str,
    tmux_session: Option<&str>,
    how: &Reopen<'_>,
) -> Result<SessionInfo, String> {
    if !crate::resume::is_plain_id(id) {
        return Err("not a conversation id".into());
    }
    launch_window(Launch {
        agent: kind,
        command: None,
        cwd: Some(cwd),
        tmux_session,
        window_name: how.window_name,
        agent_id: Some(agent_id),
        model: None,
        prompt: None,
        resume: Some(ResumeAt {
            agent_session: id,
            window_index: None,
            model: how.model,
        }),
        keep_when_dead: how.keep_when_dead,
    })
}

/// The command that starts agent `agent_id` (a configured entry) or, without
/// one, the plain agent of `kind`.
pub fn agent_command(kind: AgentKind, agent_id: Option<&str>) -> String {
    let from_entry = agent_id.and_then(|id| {
        config::current()
            .entries()
            .iter()
            .find(|e| e.id == id)
            .and_then(|e| e.launch_command())
    });
    from_entry.unwrap_or_else(|| kind.as_str().to_string())
}

/// Whether somebody uses this panel right now: it has the focus in a window
/// on a screen, or is scrolled (copy mode). Also true when the pane no longer
/// runs the command of `pid`, or cannot be asked: then it is not to be closed.
pub fn panel_in_use(pane_id: &str, pid: u32) -> bool {
    const FORMAT: &str = "#{pane_dead} #{pane_pid} #{pane_in_mode} #{&&:#{pane_active},#{&&:#{window_active},#{session_attached}}}";
    let Ok(out) = Tmux::query(["display-message", "-p", "-t", pane_id, FORMAT]).run() else {
        return true;
    };
    if out.truncated {
        return true;
    }
    let text = out.stdout;
    let fields: Vec<&str> = text.trim_end().split(' ').collect();
    let [dead, now, mode, focused] = fields[..] else {
        return true;
    };
    !matches!(dead, "0" | "1")
        || (dead != "1" && now != pid.to_string())
        || mode != "0"
        || focused != "0"
}

/// Kills the pane (the window with it when it is the only pane). After
/// [`TmuxError::TimedOut`] it may still go.
pub fn kill_pane(pane_id: &str) -> Result<(), TmuxError> {
    Tmux::write(["kill-pane", "-t", pane_id]).run().map(drop)
}

/// Where [`move_window`] puts a window, among the windows of its tmux session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// Directly before the window with this id.
    Before(String),
    /// Directly after the window with this id.
    After(String),
    /// At this position (0 is first) in the order of the windows; clamped to
    /// the last one.
    Index(usize),
}

/// The `swap-window` pairs (source, target; window ids) that bring `window`
/// to `placement` in `order` (the window ids by position), each between
/// neighbours, so the other windows keep their relative order. Empty when it
/// is in place already. Errors when `window` or the anchor of the placement
/// is not in `order`, or is the window itself.
pub fn plan_window_swaps(
    order: &[String],
    window: &str,
    placement: &Placement,
) -> Result<Vec<(String, String)>, String> {
    let from = order
        .iter()
        .position(|w| w == window)
        .ok_or_else(|| format!("window {window} is not in the tmux session"))?;
    let rest: Vec<&String> = order.iter().filter(|w| *w != window).collect();
    let anchor_pos = |anchor: &str| {
        if anchor == window {
            return Err("a window cannot be placed next to itself".to_string());
        }
        rest.iter()
            .position(|w| *w == anchor)
            .ok_or_else(|| format!("window {anchor} is not in the tmux session"))
    };
    let to = match placement {
        Placement::Before(anchor) => anchor_pos(anchor)?,
        Placement::After(anchor) => anchor_pos(anchor)? + 1,
        Placement::Index(n) => (*n).min(rest.len()),
    };
    let neighbours: Vec<&String> = if to < from {
        order[to..from].iter().rev().collect()
    } else {
        order[from + 1..=to].iter().collect()
    };
    Ok(neighbours
        .into_iter()
        .map(|n| (window.to_string(), n.clone()))
        .collect())
}

/// The window ids of a tmux session in order of their index, and the id of its
/// active window.
fn window_order(tmux_session: &str) -> Result<(Vec<String>, Option<String>), String> {
    let out = Tmux::query([
        "list-windows",
        "-t",
        tmux_session,
        "-F",
        "#{window_index}\t#{window_id}\t#{window_active}",
    ])
    .interactive()
    .run()
    .map_err(|e| format!("tmux list-windows failed: {e}"))?;
    if out.truncated {
        return Err("tmux list-windows output truncated".into());
    }
    let mut rows: Vec<(u32, String, bool)> = out
        .stdout
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            let index = fields.next()?.parse().ok()?;
            let id = fields.next()?.to_string();
            let active = match fields.next()? {
                "0" => false,
                "1" => true,
                _ => return None,
            };
            Some((index, id, active))
        })
        .collect::<Option<_>>()
        .ok_or("tmux returned invalid window order")?;
    rows.sort();
    let active = rows.iter().find(|r| r.2).map(|r| r.1.clone());
    Ok((rows.into_iter().map(|(_, id, _)| id).collect(), active))
}

/// Moves the window `window_id` of the tmux session `tmux_session` (its id or
/// name) to `placement`, as one `swap-window -s W -t NEIGHBOUR` per neighbour passed, chained
/// into a single tmux command: the other windows keep their relative order
/// and indices are only exchanged between windows, so `renumber-windows` and
/// gaps in the numbering do not matter, no window is created or killed and
/// the active window stays the same (it is selected again by id afterwards). (`move-window -a/-b` would shift every
/// later window up by one instead.) Returns whether anything moved.
pub fn move_window(
    tmux_session: &str,
    window_id: &str,
    placement: &Placement,
) -> Result<bool, String> {
    let (order, active) = window_order(tmux_session)?;
    let swaps = plan_window_swaps(&order, window_id, placement)?;
    if swaps.is_empty() {
        return Ok(false);
    }
    let mut args: Vec<String> = Vec::new();
    for (i, (src, dst)) in swaps.iter().enumerate() {
        if i > 0 {
            args.push(";".into());
        }
        args.extend(["swap-window", "-s", src, "-t", dst].map(String::from));
    }
    // Whether `swap-window` keeps the session's current window, its current
    // index or neither (with and without `-d`) differs between versions and
    // flags: select the active window again by id. Selecting the window that
    // is current already changes nothing (not even the "last window").
    if let Some(active) = &active {
        args.extend([";", "select-window", "-t", active].map(String::from));
    }
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    write(&args).map(|_| true)
}

/// Whether window `index` of the tmux session named `session` is free.
fn window_index_free(session: &str, index: u32) -> Result<bool, String> {
    match Tmux::query([
        "list-windows",
        "-t",
        &format!("={session}"),
        "-F",
        "#{window_index}",
    ])
    .interactive()
    .run()
    {
        Ok(out) if !out.truncated => {
            let indices = out
                .stdout
                .lines()
                .map(|line| line.trim().parse::<u32>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "tmux returned invalid window indices".to_string())?;
            Ok(!indices.contains(&index))
        }
        Ok(_) => Err("tmux window indices truncated".into()),
        Err(error) if session_missing(&error) => Ok(false),
        Err(error) => Err(format!("tmux list-windows failed: {error}")),
    }
}

/// Whether a tmux session has exactly this name. Only an explicit missing
/// session/server permits creating a replacement; an unknown result does not.
pub fn session_exists(name: &str) -> Result<bool, String> {
    match Tmux::query(["has-session", "-t", &format!("={name}")])
        .interactive()
        .run()
    {
        Ok(_) => Ok(true),
        Err(error) if session_missing(&error) => Ok(false),
        Err(error) => Err(format!("tmux has-session failed: {error}")),
    }
}

fn session_missing(error: &TmuxError) -> bool {
    matches!(error, TmuxError::NoServer)
        || matches!(error, TmuxError::Failed(message) if message.starts_with("can't find session: ") || message == "no sessions")
}

/// The directory a new window starts in: `cwd` (`~` is the home directory),
/// or the home directory when it is empty or does not exist.
fn window_cwd(cwd: Option<&str>) -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".into());
    let resolved = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) if raw.starts_with("~/") => format!("{home}/{}", &raw[2..]),
        Some(raw) if raw != "~" => raw.to_string(),
        _ => home.clone(),
    };
    if crate::quick::there(Path::new(&resolved)) {
        resolved
    } else {
        home
    }
}

/// Opens a window with the user's shell and makes it the current one of its
/// tmux session, so that a terminal attached there shows it.
pub fn create_shell_window(req: &CreateWindowRequest) -> Result<WindowInfo, String> {
    const FORMAT: &str = "#{session_id}\t#{window_id}\t#{pane_id}";
    fn given(value: &Option<String>) -> Option<&str> {
        value.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }
    fn run(args: &[&str]) -> Result<String, String> {
        write(args).map(|out| out.trim().to_string())
    }
    let cwd = window_cwd(req.cwd.as_deref());
    let session = match (given(&req.pane), given(&req.tmux_session)) {
        (Some(pane), _) => {
            // tmux answers for a pane that is gone too, with an empty line.
            let out = Tmux::query(["display-message", "-p", "-t", pane, "#{session_id}"])
                .interactive()
                .run()
                .map_err(|e| format!("tmux display-message failed: {e}"))?;
            if out.truncated {
                return Err("tmux session id truncated".into());
            }
            let id = out.stdout.trim().to_string();
            if id.is_empty() {
                return Err(format!("no pane {pane}"));
            }
            Some(id)
        }
        (None, Some(session)) => Some(session.to_string()),
        (None, None) => match crate::quick::home()? {
            Home::Any => None,
            Home::Session(id) => Some(id),
            Home::New => {
                let new = ["new-session", "-d", "-s", "main", "-P", "-F", FORMAT];
                return window_info(&run(&[&new[..], &["-c", &cwd]].concat())?);
            }
        },
    };
    let line = if let Some(session) = &session {
        let target = format!("{session}:");
        run(&["new-window", "-P", "-F", FORMAT, "-c", &cwd, "-t", &target])?
    } else {
        // Without a server there is no session yet: start one.
        run(&["new-window", "-P", "-F", FORMAT, "-c", &cwd]).or_else(|_| {
            run(&[
                "new-session",
                "-d",
                "-s",
                "main",
                "-P",
                "-F",
                FORMAT,
                "-c",
                &cwd,
            ])
        })?
    };
    window_info(&line)
}

fn window_info(line: &str) -> Result<WindowInfo, String> {
    let mut fields = line.split('\t').map(String::from);
    match (fields.next(), fields.next(), fields.next()) {
        (Some(tmux_session), Some(window_id), Some(pane_id)) => Ok(WindowInfo {
            tmux_session,
            window_id,
            pane_id,
        }),
        _ => Err(format!("unexpected tmux output: {line}")),
    }
}

fn launch_window(spec: Launch<'_>) -> Result<SessionInfo, String> {
    let Launch {
        agent,
        command,
        cwd,
        tmux_session,
        window_name,
        agent_id,
        model,
        prompt,
        resume,
        keep_when_dead,
    } = spec;
    let config = config::current();
    let entry = agent_id
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| config.entries().iter().find(|e| e.id == id));
    let entry_command = entry.and_then(|e| e.launch_command());
    let command = command.or(entry_command.as_deref());
    let final_cwd = window_cwd(cwd);

    let default_cmd = match agent {
        AgentKind::Claude => "claude",
        AgentKind::Codex => "codex",
        AgentKind::Agy => "agy",
        AgentKind::Opencode => "opencode",
    };
    let cmd = command
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_cmd);

    let default_name = Path::new(&final_cwd)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(cmd);
    let win_name = window_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_name);

    let launch = match resume {
        Some(r) => crate::resume::resume_command(agent, cmd, r.agent_session, r.model),
        None => {
            let command = launch_with_model(agent, cmd, model)?;
            crate::quick::with_prompt(agent, &command, prompt.unwrap_or_default())?
        }
    };
    let agent_cmd = launch.as_str();
    // It could end before tmux is told to keep its pane, so something else runs first
    let cmd = if keep_when_dead {
        "sleep 30"
    } else {
        agent_cmd
    };
    let home = match tmux_session.map(str::trim).filter(|s| !s.is_empty()) {
        Some(_) => Home::Any,
        None => crate::quick::home()?,
    };
    let tmux_session = match &home {
        Home::Any => tmux_session,
        Home::Session(id) => Some(id.as_str()),
        Home::New => Some("main"),
    };
    let mut args = vec![
        "new-window".to_string(),
        "-d".to_string(),
        "-P".to_string(),
        "-F".to_string(),
        "#{session_id}\t#{window_id}\t#{window_index}\t#{window_name}\t#{pane_id}\t#{session_name}"
            .to_string(),
        "-c".to_string(),
        final_cwd.clone(),
        "-n".to_string(),
        win_name.to_string(),
    ];
    if let Some(ts) = tmux_session.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-t".to_string());
        match resume.and_then(|r| r.window_index) {
            Some(index) if window_index_free(ts, index)? => {
                args.push(format!("={ts}:{index}"));
            }
            // By its name exactly: tmux also looks for a window called that, and for
            // names that begin with it
            _ if !ts.starts_with(['$', '=', '@', '%']) && !ts.contains(':') => {
                args.push(format!("={ts}:"));
            }
            _ => args.push(ts.to_string()),
        }
    }
    let env = launch_env(agent);
    for kv in &env {
        args.extend(["-e".to_string(), kv.to_string()]);
    }
    args.push(cmd.to_string());

    let output = match Tmux::write(args.iter().map(String::as_str)).run() {
        Ok(output) => output,
        // The window may be there already: do not make another one
        Err(error @ (TmuxError::TimedOut | TmuxError::Busy | TmuxError::Spawn(_))) => {
            return Err(failed("new-window", &error));
        }
        Err(error) => {
            let session_name = tmux_session
                .map(str::trim)
                .filter(|s| !s.is_empty() && !s.starts_with('$'))
                .unwrap_or("main");
            // Only a missing session is made up for; any other error is the answer.
            if session_exists(session_name)? {
                return Err(failed("new-window", &error));
            }
            // No tmux server/session running yet — bootstrap a detached one. A server
            // it starts must outlive this daemon.
            let mut args = vec![
                "new-session",
                "-d",
                "-s",
                session_name,
                "-P",
                "-F",
                "#{session_id}\t#{window_id}\t#{window_index}\t#{window_name}\t#{pane_id}\t#{session_name}",
                "-c",
                &final_cwd,
                "-n",
                win_name,
            ];
            args.extend(env.iter().flat_map(|kv| ["-e", kv]));
            args.push(cmd);
            Tmux::starting_server(args)
                .run()
                .map_err(|e| failed("new-session", &e))?
        }
    };
    let line = output.stdout;
    let fields: Vec<&str> = line.trim().split('\t').collect();
    if fields.len() < 5 {
        return Err(format!("unexpected tmux output: {}", line.trim()));
    }
    let window_index = fields[2].parse::<u32>().unwrap_or(0);
    let pane_id = fields[4].to_string();
    if keep_when_dead {
        let mut args = vec!["set-option", "-p", "-t", &pane_id, "remain-on-exit", "on"];
        args.extend([";", "respawn-pane", "-k", "-t", &pane_id, "-c", &final_cwd]);
        args.extend(env.iter().flat_map(|kv| ["-e", kv]));
        args.push(agent_cmd);
        write(&args)?;
    }
    let sid = format!("pane-{}", pane_id.trim_start_matches('%'));
    // Name the variant, as the wrappers do, so that detection finds it again.
    if let Some(variant) = entry.and_then(|e| e.pane_agent.as_deref()) {
        let _ = write(&["set-option", "-p", "-t", &pane_id, "@agent", variant]);
    }
    let look = match entry {
        Some(e) => e.look(),
        None => AgentLook {
            agent_id: Some(agent.as_str().into()),
            ..AgentLook::default()
        },
    };
    let transcript_path = if agent == AgentKind::Opencode {
        opencode_db_path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };

    Ok(SessionInfo {
        id: format!("{}:{sid}", agent.as_str()),
        agent,
        tmux_session: fields[0].to_string(),
        tmux_session_name: fields.get(5).map(|s| s.to_string()).unwrap_or_default(),
        window_id: fields[1].to_string(),
        window_index,
        window_name: fields[3].to_string(),
        pane_id,
        cwd: final_cwd,
        state: Some("idle".into()),
        since: None,
        prompt: None,
        transcript_path,
        title: None,
        last_snippet: None,
        options: Vec::new(),
        dialog: None,
        model: None,
        tasks: Vec::new(),
        artifacts: Vec::new(),
        look,
        live: Default::default(),
        panels: Vec::new(),
        process: None,
    })
}

/// OpenCode's database: `$XDG_DATA_HOME/opencode/opencode.db`, else
/// `~/.local/share/opencode/opencode.db`.
fn opencode_db_path() -> Option<PathBuf> {
    let data = match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
    };
    let db = data.join("opencode/opencode.db");
    db.is_file().then_some(db)
}

/// The session of an OpenCode pane, or `None` when it has none yet (a new TUI
/// shows an empty conversation, and the pane keeps its `pane-N` id). See
/// [`pick_opencode_session`] for the order; there is no guess.
fn resolve_opencode(
    cwd: &str,
    pane_title: &str,
    pid: u32,
    pane_id: &str,
) -> Option<(String, PathBuf)> {
    let db = opencode_db_path()?;
    let candidates = opencode_sessions_in(cwd);
    let me = opencode_tui(pid, pane_title);
    let id = pick_opencode_session(&me, &candidates, || opencode_peers(cwd, pane_id))?;
    Some((id, db))
}

/// A session of OpenCode's database: `created_ms` is its `time_created`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpencodeSession {
    pub id: String,
    pub title: String,
    pub created_ms: u64,
}

/// What tells which session an OpenCode TUI shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpencodeTui {
    /// The terminal title (`OC | <session title>`).
    pub title: String,
    /// `--session ID` of its arguments.
    pub argv_session: Option<String>,
    /// When its process started, in unix milliseconds.
    pub started_ms: Option<u64>,
}

/// Size and modification time of OpenCode's database and its write-ahead
/// log: OpenCode writes through the WAL, so a change shows in either file.
pub fn opencode_db_signature(db: &Path) -> (u64, u64, u64, u64) {
    let sig = |p: &Path| -> (u64, u64) {
        fs::metadata(p)
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0);
                (m.len(), mt)
            })
            .unwrap_or((0, 0))
    };
    let (db_len, db_mt) = sig(db);
    let (wal_len, wal_mt) = sig(Path::new(&format!("{}-wal", db.display())));
    (db_len, db_mt, wal_len, wal_mt)
}

/// Per directory: the signature the rows were read under, whether that read
/// may be reused, and the rows.
type OpencodeSessionCache = HashMap<String, ((u64, u64, u64, u64), bool, Vec<OpencodeSession>)>;

/// A read is only reused when it happened this long after the newest change
/// of the files: file times are coarse, so two writes within one tick can
/// leave size and time alike (git's "racy" check).
const OPENCODE_SETTLE_NS: u64 = 1_000_000_000;

/// The last answer per directory with the database signature it was read
/// under: discovery asks every few seconds, and a `sqlite3` process per pane
/// and pass costs more than everything else it does while nothing changes.
static OPENCODE_SESSIONS: Mutex<Option<OpencodeSessionCache>> = Mutex::new(None);

/// The root sessions of OpenCode's database in `cwd`, newest first. Tables
/// `session_v2` (OpenCode 2) before `session`. Read again only when the
/// database or its WAL changed.
fn opencode_sessions_in(cwd: &str) -> Vec<OpencodeSession> {
    let Some(db) = opencode_db_path() else {
        return Vec::new();
    };
    let sig = opencode_db_signature(&db);
    if let Some((cached_sig, settled, rows)) = OPENCODE_SESSIONS
        .lock()
        .ok()
        .and_then(|c| c.as_ref().and_then(|m| m.get(cwd).cloned()))
        && settled
        && cached_sig == sig
    {
        return rows;
    }
    let now_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let rows = query_opencode_sessions(&db, cwd);
    let settled = now_ns.saturating_sub(sig.1.max(sig.3)) >= OPENCODE_SETTLE_NS;
    if let Ok(mut cache) = OPENCODE_SESSIONS.lock() {
        let map = cache.get_or_insert_with(HashMap::new);
        // Forget directories of other signatures: they are stale anyway.
        map.retain(|_, (s, _, _)| *s == sig);
        map.insert(cwd.to_string(), (sig, settled, rows.clone()));
    }
    rows
}

fn query_opencode_sessions(db: &Path, cwd: &str) -> Vec<OpencodeSession> {
    let escaped = cwd.replace('\'', "''");
    for table in ["session_v2", "session"] {
        // The title comes last: it may hold anything but a newline.
        let sql = format!(
            "SELECT id || char(9) || coalesce(time_created, 0) || char(9) || \
             replace(coalesce(title, ''), char(10), ' ') FROM {table} \
             WHERE parent_id IS NULL AND directory = '{escaped}' ORDER BY time_updated DESC;"
        );
        let Some(out) = Tool::new("sqlite3", Duration::from_secs(10))
            .args(["-readonly", &db.to_string_lossy(), &sql])
            .run()
            .ok()
            .and_then(Answer::complete)
        else {
            continue;
        };
        let rows: Vec<OpencodeSession> = String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| {
                let mut f = l.splitn(3, '\t');
                Some(OpencodeSession {
                    id: f.next()?.to_string(),
                    created_ms: f.next()?.parse().ok()?,
                    title: f.next()?.to_string(),
                })
            })
            .collect();
        if !rows.is_empty() {
            return rows;
        }
    }
    Vec::new()
}

/// The session id the OpenCode process `pid` was started with (`--session ID`,
/// `-s ID`, `--session=ID`), from its arguments. The arguments are only
/// matched, never kept or printed.
fn opencode_args_session(pid: u32) -> Option<String> {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let args: Vec<String> = raw
        .split(|&b| b == 0)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    args.iter()
        .enumerate()
        .find_map(|(i, arg)| {
            if let Some(id) = arg.strip_prefix("--session=") {
                return Some(id.to_string());
            }
            if matches!(arg.as_str(), "--session" | "-s") {
                return args.get(i + 1).cloned();
            }
            None
        })
        .filter(|id| crate::resume::is_plain_id(id))
}

/// When the process `pid` started, in unix milliseconds: its `starttime`
/// (clock ticks since boot, `/proc/PID/stat`) plus the boot time
/// (`/proc/stat`).
fn process_start_ms(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let system = fs::read_to_string("/proc/stat").ok()?;
    start_ms_from(&stat, &system)
}

/// [`process_start_ms`] from the files' contents. The clock tick is 100 Hz on
/// every Linux kernel that matters (`USER_HZ`).
fn start_ms_from(pid_stat: &str, system_stat: &str) -> Option<u64> {
    let after_comm = pid_stat.rsplit_once(')')?.1;
    // Field 22 is `starttime`; the fields after the name begin at the 3rd.
    let ticks: u64 = after_comm.split_whitespace().nth(19)?.parse().ok()?;
    Some(ticks_ms(boot_time_from(system_stat)?, ticks))
}

fn boot_time_from(system_stat: &str) -> Option<u64> {
    let line = system_stat.lines().find_map(|l| l.strip_prefix("btime "))?;
    line.trim().parse().ok()
}

/// When the system started, in unix seconds.
pub(crate) fn boot_time() -> Option<u64> {
    boot_time_from(&fs::read_to_string("/proc/stat").ok()?)
}

/// Clock ticks since `boot` in unix milliseconds.
pub(crate) fn ticks_ms(boot: u64, ticks: u64) -> u64 {
    boot * 1000 + ticks * 10
}

fn opencode_tui(pid: u32, pane_title: &str) -> OpencodeTui {
    OpencodeTui {
        title: pane_title.to_string(),
        argv_session: opencode_args_session(pid),
        started_ms: process_start_ms(pid),
    }
}

/// The OpenCode process below `pane_pid`.
fn opencode_pid_under(pane_pid: u32) -> Option<u32> {
    let tree = process_subtree(pane_pid);
    let mut stack = vec![pane_pid];
    while let Some(pid) = stack.pop() {
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        if matches!(comm.trim(), "opencode" | ".opencode-wrapped") {
            return Some(pid);
        }
        stack.extend(tree.get(&pid).into_iter().flatten().copied());
    }
    None
}

/// The other OpenCode TUIs in panes of the directory `cwd`.
/// `None` when tmux could not be asked.
fn opencode_peers(cwd: &str, own_pane: &str) -> Option<Vec<OpencodeTui>> {
    Some(
        list_pane_rows(None)
            .ok()?
            .into_iter()
            .filter(|r| r.pane_id != own_pane && r.cwd == cwd)
            .filter_map(|r| Some(opencode_tui(opencode_pid_under(r.pane_pid)?, &r.pane_title)))
            .collect(),
    )
}

/// What a TUI's title and arguments say about its session.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    Session(String),
    /// A title that several sessions share, and the arguments settle nothing.
    Ambiguous,
    /// Neither says anything: a new TUI.
    Unknown,
}

fn shown_session(tui: &OpencodeTui, candidates: &[OpencodeSession]) -> Shown {
    let title = tui.title.strip_prefix("OC | ").map_or("", str::trim);
    let argv = tui.argv_session.as_deref();
    if !title.is_empty() {
        let same: Vec<&OpencodeSession> = candidates
            .iter()
            .filter(|c| c.title.trim() == title)
            .collect();
        match same.as_slice() {
            [] => {}
            [one] => return Shown::Session(one.id.clone()),
            many => {
                return match many.iter().find(|c| Some(c.id.as_str()) == argv) {
                    Some(c) => Shown::Session(c.id.clone()),
                    None => Shown::Ambiguous,
                };
            }
        }
    }
    argv.map_or(Shown::Unknown, |id| Shown::Session(id.to_string()))
}

/// Slack for the boot time's whole seconds when comparing a session's creation
/// with the start of the TUI.
const START_SLACK_MS: u64 = 1500;

/// The one of `candidates` (the sessions of the pane's directory) that an
/// OpenCode TUI shows, or `None`: the pane is then a new, empty conversation.
/// OpenCode has no mapping from a TUI to its session, so, in order:
///
/// 1. the title `OC | <title>` names exactly one session of the directory (a
///    title shared by several is settled by `--session` of the TUI's
///    arguments);
/// 2. else `--session <id>` of the arguments;
/// 3. else the one session of the directory created at or after the start of
///    the TUI's process that no other OpenCode pane claims (a new TUI after
///    its first prompt, before the title shows); this needs every other
///    OpenCode pane of the directory to be settled by 1 or 2, else it is not
///    certain whose the session is.
///
/// The newest session of the directory is never a guess.
pub fn pick_opencode_session(
    me: &OpencodeTui,
    candidates: &[OpencodeSession],
    peers: impl FnOnce() -> Option<Vec<OpencodeTui>>,
) -> Option<String> {
    match shown_session(me, candidates) {
        Shown::Session(id) => return Some(id),
        Shown::Ambiguous => return None,
        Shown::Unknown => {}
    }
    let started = me.started_ms?;
    let mut claimed = Vec::new();
    // Unknown peers may show the session just as well
    for peer in peers()? {
        match shown_session(&peer, candidates) {
            Shown::Session(id) => claimed.push(id),
            _ => return None,
        }
    }
    let mut fresh = candidates
        .iter()
        .filter(|c| c.created_ms + START_SLACK_MS >= started && !claimed.contains(&c.id));
    let only = fresh.next()?;
    fresh.next().is_none().then(|| only.id.clone())
}

/// The id of the OpenCode session shown in `pane_id`, resolved from the live
/// pane (see [`pick_opencode_session`]); `None` when the pane has none.
pub fn opencode_exact_session(pane_id: &str, cwd: &str) -> Option<String> {
    let row = list_pane_rows(Some(pane_id)).ok()?.into_iter().next()?;
    let pid = opencode_pid_under(row.pane_pid)?;
    let candidates = opencode_sessions_in(cwd);
    let me = opencode_tui(pid, &row.pane_title);
    pick_opencode_session(&me, &candidates, || opencode_peers(cwd, pane_id))
        .filter(|id| crate::resume::is_plain_id(id) && !id.starts_with("pane-"))
}

/// Focus the tmux window and pane of an agent session.
/// If another pane in that window is currently zoomed (hiding `pane_id`), unzoom it first.
pub fn focus_pane(window_id: &str, pane_id: &str) -> Result<(), String> {
    if !window_id.is_empty() {
        write(&["select-window", "-t", window_id])?;

        // Check whether a *different* pane in this window is zoomed and hiding our target pane.
        if let Ok(out) = Tmux::query([
            "display-message",
            "-p",
            "-t",
            window_id,
            "#{window_zoomed_flag}\t#{pane_id}",
        ])
        .interactive()
        .run()
            && !out.truncated
        {
            let text = out.stdout;
            let mut parts = text.trim().split('\t');
            let zoomed = parts.next().unwrap_or("0") == "1";
            let active_pane = parts.next().unwrap_or("");
            if zoomed && !pane_id.is_empty() && active_pane != pane_id {
                let _ = write(&["resize-pane", "-Z", "-t", window_id]);
            }
        }
    }

    if !pane_id.is_empty() {
        write(&["select-pane", "-t", pane_id])?;
    }
    Ok(())
}

fn extract_uuid(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 36 {
        return None;
    }
    for i in (0..=bytes.len() - 36).rev() {
        let slice = &text[i..i + 36];
        let b = slice.as_bytes();
        if b[8] == b'-'
            && b[13] == b'-'
            && b[18] == b'-'
            && b[23] == b'-'
            && slice
                .bytes()
                .enumerate()
                .all(|(j, ch)| matches!(j, 8 | 13 | 18 | 23) || ch.is_ascii_hexdigit())
        {
            return Some(slice.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_state_from_before_the_process_is_not_its_own() {
        let now = 2_000_000;
        assert!(told_since(1000, None, now));
        assert!(told_since(1000, Some(900_000), now));
        assert!(told_since(1000, Some(1_004_000), now));
        assert!(!told_since(1000, Some(1_006_000), now));
        // A start in the future says that the clocks cannot be compared
        assert!(told_since(1000, Some(3_000_000), now));
    }

    #[test]
    fn retry_lines_are_told_apart_from_final_errors() {
        assert!(is_retry_line("⎿  Retrying in 12s · attempt 3/10"));
        assert!(is_retry_line(
            "Retry due · attempt 8 · Provider request failed with HTTP 504"
        ));
        assert!(is_retry_line("Reconnecting... 2/5"));
        assert!(!is_retry_line("⎿  API Error: 500 Internal Server Error"));
        assert!(!is_retry_line("Usage limit: an amber card"));
    }

    #[test]
    fn retry_warnings_are_pane_errors_with_their_wrapped_tail() {
        let screen = "  ┃  working on it\n\n  Retry due · attempt 8 · Provider request failed with HTTP 504 (POST\n     https://llm.example.com/v1/chat/completions)\n\n  ▣ Build · model\n";
        assert_eq!(
            detect_pane_error_from_capture(screen).as_deref(),
            Some(
                "Retry due · attempt 8 · Provider request failed with HTTP 504 (POST https://llm.example.com/v1/chat/completions)"
            )
        );
        assert_eq!(
            detect_pane_error_from_capture("⎿ Retrying in 12s · attempt 3/10\n").as_deref(),
            Some("⎿ Retrying in 12s · attempt 3/10")
        );
        assert!(detect_pane_error_from_capture("all good\n").is_none());
        // Prose that only mentions these words is no error
        let prose = "• Retries: when an agent retries a failed request on its own, an amber card \"Retrying · attempt N\" appears\n  • Pasted text: the API Error: line from before is gone\n";
        assert!(detect_pane_error_from_capture(prose).is_none());
        assert_eq!(
            detect_pane_error_from_capture("  ⎿  API Error: Connection lost mid-response.\n")
                .as_deref(),
            Some("⎿  API Error: Connection lost mid-response.")
        );
    }

    #[test]
    fn opencode_db_signature_changes_with_the_wal() {
        let dir = std::env::temp_dir().join(format!("th-ocsig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("opencode.db");
        std::fs::write(&db, b"db").unwrap();
        let a = super::opencode_db_signature(&db);
        assert_eq!(
            a,
            super::opencode_db_signature(&db),
            "unchanged files, same signature"
        );
        std::fs::write(dir.join("opencode.db-wal"), b"wal").unwrap();
        let b = super::opencode_db_signature(&db);
        assert_ne!(a, b, "a write to the WAL changes the signature");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn oc(id: &str, title: &str, created_ms: u64) -> OpencodeSession {
        OpencodeSession {
            id: id.into(),
            title: title.into(),
            created_ms,
        }
    }

    fn tui(title: &str, argv: Option<&str>, started_ms: Option<u64>) -> OpencodeTui {
        OpencodeTui {
            title: title.into(),
            argv_session: argv.map(str::to_string),
            started_ms,
        }
    }

    fn pick(
        me: &OpencodeTui,
        candidates: &[OpencodeSession],
        peers: Vec<OpencodeTui>,
    ) -> Option<String> {
        pick_opencode_session(me, candidates, || Some(peers))
    }

    #[test]
    fn opencode_session_of_a_pane_comes_from_its_title() {
        // Two sessions in one directory: each pane names its own.
        let two = [oc("ses_b", "Fix login", 10), oc("ses_a", "Add cache", 20)];
        let by_title = |t: &str, argv| pick(&tui(t, argv, None), &two, vec![]);
        assert_eq!(by_title("OC | Add cache", None).as_deref(), Some("ses_a"));
        assert_eq!(by_title("OC | Fix login", None).as_deref(), Some("ses_b"));
        // No title, an unknown title or none: no session, never the newest.
        assert_eq!(by_title("OpenCode", None), None);
        assert_eq!(by_title("OC | Other", None), None);
        assert_eq!(by_title("OC | ", None), None);
        assert_eq!(by_title("", None), None);
        // The same title twice: only the session the TUI was started with.
        let dup = [
            oc("ses_b", "Same", 1),
            oc("ses_a", "Same", 2),
            oc("ses_c", "Other", 3),
        ];
        let same = |argv| pick(&tui("OC | Same", argv, None), &dup, vec![]);
        assert_eq!(same(None), None);
        assert_eq!(same(Some("ses_c")), None);
        assert_eq!(same(Some("ses_a")).as_deref(), Some("ses_a"));
    }

    #[test]
    fn opencode_argv_names_the_session_of_a_titleless_tui() {
        let two = [oc("ses_b", "Fix login", 10)];
        let me = tui("OpenCode", Some("ses_z"), Some(5));
        assert_eq!(pick(&me, &two, vec![]).as_deref(), Some("ses_z"));
        // A title that names another session wins: the TUI switched.
        let me = tui("OC | Fix login", Some("ses_z"), Some(5));
        assert_eq!(pick(&me, &two, vec![]).as_deref(), Some("ses_b"));
    }

    #[test]
    fn a_fresh_opencode_pane_is_not_an_older_session() {
        // The TUI started a day and a bit after the only session.
        let old = [oc("ses_old", "Old work", 1_000_000)];
        let fresh = tui("OpenCode", None, Some(1_000_000 + 86_400_000));
        assert_eq!(pick(&fresh, &old, vec![]), None);
        // Neither is a session whose creation date is not known.
        assert_eq!(pick(&fresh, &[oc("ses_x", "x", 0)], vec![]), None);
        // Nor without a start time.
        assert_eq!(pick(&tui("", None, None), &old, vec![]), None);
    }

    #[test]
    fn opencode_session_created_after_the_start_belongs_to_the_pane() {
        let sessions = [oc("ses_new", "", 1_000_500), oc("ses_old", "Old", 1_000)];
        let me = tui("OpenCode", None, Some(1_000_000));
        assert_eq!(pick(&me, &sessions, vec![]).as_deref(), Some("ses_new"));
        // Slightly before the start still counts (the boot time is in seconds).
        let sessions = [oc("ses_new", "", 999_000)];
        assert_eq!(pick(&me, &sessions, vec![]).as_deref(), Some("ses_new"));
        // Two new sessions: not certain whose.
        let two = [oc("ses_1", "", 1_000_500), oc("ses_2", "", 1_000_600)];
        assert_eq!(pick(&me, &two, vec![]), None);
    }

    #[test]
    fn opencode_session_another_pane_claims_is_not_taken() {
        let sessions = [
            oc("ses_mine", "", 1_000_500),
            oc("ses_peer", "Peer work", 1_000_100),
        ];
        let me = tui("OpenCode", None, Some(1_000_000));
        // The peer shows ses_peer by its title: ses_mine is left for this pane.
        let peer = tui("OC | Peer work", None, Some(900_000));
        assert_eq!(
            pick(&me, &sessions, vec![peer]).as_deref(),
            Some("ses_mine")
        );
        // The peer's session was created after this TUI started: still its own.
        let only = [oc("ses_peer", "Peer work", 1_000_100)];
        let peer = tui("OC | Peer work", None, Some(900_000));
        assert_eq!(pick(&me, &only, vec![peer]), None);
        // A peer that is itself unsettled: not certain which of them it is.
        let other_new = tui("OpenCode", None, Some(1_000_050));
        assert_eq!(pick(&me, &sessions, vec![other_new]), None);
    }

    #[test]
    fn process_start_is_boot_time_plus_ticks() {
        let stat = "123 (open code) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 4200 0";
        let sys = "cpu 1 2 3\nbtime 1700000000\nprocesses 5\n";
        assert_eq!(start_ms_from(stat, sys), Some(1_700_000_042_000));
        assert_eq!(start_ms_from("garbage", sys), None);
    }

    #[test]
    fn the_model_flag_is_added_to_the_launch_command() {
        let no = |_: &str| -> bool { panic!("no probe") };
        let yes = |_: &str| true;
        let k = AgentKind::Claude;
        assert_eq!(
            launch_with_model_probe(k, "claude", None, no).unwrap(),
            "claude"
        );
        assert_eq!(
            launch_with_model_probe(k, "claude", Some(" "), no).unwrap(),
            "claude"
        );
        assert_eq!(
            launch_with_model_probe(k, "claude-w", Some("opus[1m]"), no).unwrap(),
            "claude-w --model opus[1m]"
        );
        assert_eq!(
            launch_with_model_probe(AgentKind::Codex, "codex", Some("gpt-6.3-astra"), no).unwrap(),
            "codex --model gpt-6.3-astra"
        );
        assert_eq!(
            launch_with_model_probe(AgentKind::Agy, "agy", Some("gemini-4-neon-high"), no).unwrap(),
            "agy --model gemini-4-neon-high"
        );
        assert_eq!(
            launch_with_model_probe(
                AgentKind::Opencode,
                "opencode",
                Some("anthropic/claude-sonnet#high"),
                yes
            )
            .unwrap(),
            "opencode --model anthropic/claude-sonnet#high"
        );
        // OpenCode v2's TUI has no --model: the flag is left out
        assert_eq!(
            launch_with_model_probe(AgentKind::Opencode, "opencode", Some("a/b"), |_| false)
                .unwrap(),
            "opencode"
        );
        for bad in ["a b", "x;y", "$(id)", "--help", "a'b"] {
            assert!(
                launch_with_model_probe(k, "claude", Some(bad), no).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_model_flag_is_found_in_help_text() {
        // opencode v1: a flag line; opencode v2 (TUI): none
        assert!(help_lists_model_flag(
            "  -m, --model string   Model to use in the format provider/model\n"
        ));
        assert!(!help_lists_model_flag(
            "FLAGS\n  --standalone  Run with a private server\n  --session, -s string  Session ID\n"
        ));
        assert!(!help_lists_model_flag("  --model-foo  other\n"));
    }

    use super::*;

    #[test]
    fn splits_batched_captures_at_the_markers() {
        let out =
            "@@th-capture@@ %1\nline a\n\nline b\n@@th-capture@@ %2\n@@th-capture@@ %3\n❯ hi\n";
        let got = parse_marked_captures(out, &["%1", "%2", "%3"], true);
        assert_eq!(got["%1"], "line a\n\nline b\n");
        assert_eq!(got["%2"], "", "an empty screen is a capture too");
        assert_eq!(got["%3"], "❯ hi\n");

        // A marker of a pane out of turn, or of one nobody asked for, is
        // screen content.
        let out = "@@th-capture@@ %1\n@@th-capture@@ %9\n@@th-capture@@ %1\n";
        let got = parse_marked_captures(out, &["%1", "%2"], true);
        assert_eq!(got.len(), 1);
        assert_eq!(got["%1"], "@@th-capture@@ %9\n@@th-capture@@ %1\n");
    }

    #[test]
    fn a_failed_batch_keeps_only_the_finished_sections() {
        // %3 was gone: its marker never came, and %2's capture may be the
        // command that failed.
        let out = "@@th-capture@@ %1\nA\n@@th-capture@@ %2\n";
        let got = parse_marked_captures(out, &["%1", "%2", "%3"], false);
        assert_eq!(got.keys().collect::<Vec<_>>(), ["%1"]);
        assert!(parse_marked_captures("", &["%1"], false).is_empty());
    }

    #[test]
    fn parses_pane_rows() {
        let text = "$1\t@2\t3\tname\t%4\t1234\t/home/u\tclaude\tworking\t1766063000\t\tOC | t\t1766063100\t7\t4\t2\t\t0\t\tmain\t\t\t\tuuid-1\tfix it\tand more\n\
                    $1\t@2\t3\tname\t%5\t1235\t/home/u\tzsh\t\t\t\t\t\t\t\t\t\t\n\
                    broken line\n";
        let rows = parse_pane_rows(text);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].pane_id, "%4");
        assert_eq!(rows[0].tmux_session, "$1");
        assert_eq!(rows[0].tmux_session_name, "main");
        assert_eq!(rows[1].tmux_session_name, "");
        assert_eq!(rows[0].pane_pid, 1234);
        assert_eq!(rows[0].command, "claude");
        assert_eq!(rows[0].state.as_deref(), Some("working"));
        assert_eq!(rows[0].since, Some(1766063000));
        assert_eq!(rows[0].prompt.as_deref(), Some("fix it\tand more"));
        assert_eq!(rows[0].hooks_seen.as_deref(), Some("uuid-1"));
        assert_eq!(rows[0].agent_option, None);
        assert_eq!(rows[0].pane_title, "OC | t");
        assert_eq!(
            rows[0].stamp,
            PaneStamp {
                activity: 1766063100,
                history: 7,
                cursor_x: 4,
                cursor_y: 2
            }
        );
        assert_eq!(rows[1].stamp, PaneStamp::default());
        assert_eq!(rows[1].command, "zsh");
        assert_eq!(rows[1].pane_title, "");
        assert_eq!(rows[1].state, None);
        assert_eq!(rows[1].prompt, None);

        let with_option = parse_pane_rows(
            "$1\t@2\t3\tn\t%6\t1\t/h\tclaude\tidle\t5\tclaude-work\tt\t1\t2\t3\t4\t\t0\t\tn2\t\t\t\t\tp\tq\n",
        );
        assert_eq!(with_option[0].agent_option.as_deref(), Some("claude-work"));
        assert_eq!(with_option[0].prompt.as_deref(), Some("p\tq"));
        assert_eq!(with_option[0].tmux_session_name, "n2");
    }

    #[test]
    fn panel_rows_carry_kind_source_and_progress() {
        let json = r#"{"steps":[{"label":"a","startedAt":5,"endedAt":9},{"label":"b","startedAt":9,"endedAt":null}],"current":1}"#;
        let text = format!(
            "$1\t@2\t3\tw\t%7\t99\t/h\tless\t\t\t\tfollow: d\t5\t1\t0\t0\t%4\t0\t\tn\tdiff\t/s/x.diff\t\tp\n\
             $1\t@2\t3\tw\t%8\t98\t/h\tx\t\t\t\tfollow: p\t5\t1\t0\t0\t%4\t0\t\tn\tprogress\t\t{json}\tp\n"
        );
        let panels = panels_by_owner(&parse_pane_rows(&text));
        let p = &panels["%4"];
        assert_eq!(p[0].kind, PanelKind::Diff);
        assert_eq!(p[0].src.as_deref(), Some("/s/x.diff"));
        assert_eq!(p[0].progress, None);
        assert_eq!(p[1].kind, PanelKind::Progress);
        assert_eq!(p[1].progress.as_ref().unwrap().current, Some(1));
        assert_eq!(p[1].progress.as_ref().unwrap().steps[0].ended_at, Some(9));
    }

    #[test]
    fn parses_panel_rows() {
        let text = "$1\t@2\t3\tw\t%7\t99\t/h\ttail\t\t\t\tfollow: gradle tests\t5\t1\t0\t0\t%4\t0\t\t\t\n\
                    $1\t@2\t3\tw\t%8\t98\t/h\tcargo\t\t\t\tfollow: build\t5\t1\t0\t0\t%4\t1\t2\t\t\n\
                    $1\t@2\t3\tw\t%9\t97\t/h\tzsh\t\t\t\tmine\t5\t1\t0\t0\t\t0\t\t\t\n\
                    $1\t@2\t3\tw\t%10\t96\t/h\tzsh\t\t\t\tfollow: x\t5\t1\t0\t0\t%5\t1\t\t\t\n";
        let rows = parse_pane_rows(text);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].follow_owner.as_deref(), Some("%4"));
        assert!(!rows[0].dead);
        assert_eq!(rows[1].follow_owner.as_deref(), Some("%4"));
        assert!(rows[1].dead);
        assert_eq!(rows[1].dead_status, Some(2));
        assert_eq!(rows[2].follow_owner, None);
        let panels = panels_by_owner(&rows);
        assert_eq!(
            panels["%4"],
            [
                Panel {
                    pane_id: "%7".into(),
                    title: "gradle tests".into(),
                    running: true,
                    exit_status: None,
                    ..Default::default()
                },
                Panel {
                    pane_id: "%8".into(),
                    title: "build".into(),
                    running: false,
                    exit_status: Some(2),
                    ..Default::default()
                },
            ]
        );
        // A dead pane without a status (killed) has none to report
        assert_eq!(panels["%5"][0].exit_status, None);
        assert!(!panels["%5"][0].running);
        assert!(!panels.contains_key(""));

        // The pid of a dead pane is empty: a panel stays, another pane goes
        let rows = parse_pane_rows(
            "$1\t@2\t3\tw\t%7\t\t/h\ttail\t\t\t\tfollow: a\t5\t1\t0\t0\t%4\t1\t\t\t\n\
             $1\t@2\t3\tw\t%8\t\t/h\tzsh\t\t\t\tb\t5\t1\t0\t0\t\t1\t\t\t\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pane_pid, 0);
        assert!(rows[0].dead);
    }

    #[test]
    fn a_panel_is_never_inspected_as_an_agent() {
        let row =
            parse_pane_rows("$1\t@2\t3\tw\t%7\t1\t/h\tclaude\t\t\t\tt\t5\t1\t0\t0\t%4\t0\t\t\t\n")
                .remove(0);
        assert!(inspect_with_tree(&row, &HashMap::new()).is_none());
    }

    #[test]
    fn a_panel_capture_splits_into_size_history_and_screen() {
        let out = "@@th-panel@@size 3\nh1\n\x1b[31mh2\x1b[0m\n@@th-panel@@screen\ns1\n\n\n";
        assert_eq!(
            parse_panel_capture(out),
            Some(PanelScreen {
                history_size: 3,
                history: vec!["h1".into(), "\x1b[31mh2\x1b[0m".into()],
                screen: vec!["s1".into()],
            })
        );
        // Without a history capture
        let out = "@@th-panel@@size 0\n@@th-panel@@screen\n\n";
        assert_eq!(parse_panel_capture(out).unwrap().history.len(), 0);
        assert_eq!(parse_panel_capture("garbage"), None);
    }

    #[test]
    fn panel_lines_drop_the_blank_tail_and_keep_colours() {
        let got = visible_lines("\x1b[31mred\x1b[0m\n\nlast\n\x1b[0m  \n\n");
        assert_eq!(got, ["\x1b[31mred\x1b[0m", "", "last"]);
        assert!(visible_lines("\n\n").is_empty());
    }

    #[test]
    fn panel_diff_lists_the_lines_that_changed() {
        let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let old = v(&["a", "b", "c"]);
        assert_eq!(diff_lines(&old, &old), None);
        assert_eq!(
            diff_lines(&old, &v(&["a", "B", "c", "d"])),
            Some((4, vec![(1, "B".into()), (3, "d".into())]))
        );
        // Shorter: no changed line, only the new count
        assert_eq!(diff_lines(&old, &v(&["a", "b"])), Some((2, vec![])));
        assert_eq!(
            diff_lines(&[], &v(&["x"])),
            Some((1, vec![(0, "x".into())]))
        );
        assert_eq!(diff_lines(&old, &[]), Some((0, vec![])));
    }

    #[test]
    fn subtree_of_this_process_contains_its_children() {
        let mut child = std::process::Command::new("sleep")
            .arg("5")
            .spawn()
            .unwrap();
        // The other tests spawn and reap processes meanwhile; a build sandbox under load can show a
        // stale tree for a moment, so look again for a bit before failing.
        let found = (0..50).any(|_| {
            let tree = process_subtree(std::process::id());
            let seen = tree
                .get(&std::process::id())
                .is_some_and(|c| c.contains(&child.id()));
            if !seen {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            seen
        });
        let _ = child.kill();
        let _ = child.wait();
        assert!(found);
    }

    #[test]
    fn trailing_spaces_stand_between_the_text_and_the_cursor() {
        assert_eq!(trailing_spaces("❯ fix the", 9), 0);
        assert_eq!(trailing_spaces("❯ fix the", 10), 1);
        assert_eq!(trailing_spaces("❯ fix the", 12), 3);
        // Within the text.
        assert_eq!(trailing_spaces("❯ fix the", 4), 0);
        // A box: its padding and border are not spaces of the draft.
        assert_eq!(trailing_spaces("│ > fix the       │", 13), 2);
        assert_eq!(trailing_spaces("│ > fix the       │", 18), 0);
        // Wide characters take two columns.
        assert_eq!(trailing_spaces("❯ 日本 ", 7), 1);
    }

    #[test]
    fn cursor_line_is_split_off_the_capture() {
        let out = "a\nb\n@@th-cursor@@ 7 3 24\n";
        let (capture, cursor) = split_cursor(out);
        assert_eq!(capture, "a\nb\n");
        assert_eq!(
            cursor,
            Some(PaneCursor {
                x: 7,
                y: 3,
                pane_height: 24
            })
        );
        assert_eq!(split_cursor("a\nb\n"), ("a\nb\n", None));
    }

    #[test]
    fn marked_screens_carry_the_cursor_and_split_per_pane() {
        let out = "@@th-screen@@ %1 4 9 24\nline a\n\n@@th-screen@@ %12 0 1 10\nline b\n";
        let got = parse_marked_screens(out, &["%1", "%12"], true);
        assert_eq!(got["%1"].raw, "line a\n\n");
        assert_eq!(
            got["%1"].cursor,
            Some(PaneCursor {
                x: 4,
                y: 9,
                pane_height: 24
            })
        );
        assert_eq!(got["%12"].raw, "line b\n");
        assert_eq!(got["%12"].cursor.unwrap().pane_height, 10);
        // A failed run loses the section it stopped in
        let got = parse_marked_screens(out, &["%1", "%12"], false);
        assert!(got.contains_key("%1") && !got.contains_key("%12"));
        // `%1` must not match the header of `%12`
        let got = parse_marked_screens("@@th-screen@@ %12 0 0 5\nx\n", &["%1"], true);
        assert!(got.is_empty());
        // Garbled numbers: the screen without a cursor
        let got = parse_marked_screens("@@th-screen@@ %1 x\nx\n", &["%1"], true);
        assert_eq!(got["%1"].cursor, None);
    }

    #[test]
    fn tail_rows_cut_like_a_shorter_capture() {
        let text = "1\n2\n3\n4\n5\n6\n";
        // Visible pane of 2 rows plus 2 history lines
        assert_eq!(tail_rows(text, 2, Some(2)), "3\n4\n5\n6\n");
        assert_eq!(tail_rows(text, 0, Some(2)), "5\n6\n");
        // Less history than asked: all of it
        assert_eq!(tail_rows(text, 60, Some(2)), text);
        // Without the pane's height nothing is cut
        assert_eq!(tail_rows(text, 0, None), text);
        // No trailing newline
        assert_eq!(tail_rows("1\n2\n3", 0, Some(2)), "2\n3");
    }

    #[test]
    fn hyperlinks_leave_only_their_text() {
        let raw =
            "a \x1b[1m\x1b]8;id=x;https://example.com/a\x1b\\more\x1b]8;;\x1b\\ b\x1b]0;t\x07c";
        assert_eq!(strip_ansi(raw), "a more bc");
    }

    #[test]
    fn a_chooser_without_digits_is_no_composer() {
        for screen in [
            include_str!("../tests/fixtures/screens/claude/dialog_trust_folder_2_1_354.txt"),
            include_str!("../tests/fixtures/screens/claude/dialog_bypass_warning_2_1_354.txt"),
            include_str!("../tests/fixtures/agy/trust-1.6.1.txt"),
        ] {
            assert!(detect_open_modal_from_capture(screen).is_some());
        }
    }

    #[test]
    fn a_typed_command_with_agys_completions_open_is_the_composer() {
        let screen = include_str!("../tests/fixtures/agy/model-completion-1.6.4.txt");
        let composer = read_composer(screen, None, 40).unwrap();
        assert_eq!(composer.text, "/model gemini-pro-orchestrator");
        assert_eq!(
            detect_open_modal_from_capture(&strip_ansi_lines(screen)),
            None
        );
    }

    fn strip_ansi_lines(text: &str) -> String {
        text.lines().map(strip_ansi).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn an_effort_is_one_plain_word() {
        for ok in ["low", "xhigh", "max", "default"] {
            assert!(valid_effort(ok), "{ok}");
        }
        for bad in [
            "",
            "a",
            "High",
            "very high",
            "low;rm",
            "--help",
            &"x".repeat(21),
        ] {
            assert!(!valid_effort(bad), "{bad}");
        }
    }

    #[test]
    fn plain_of_raw_strips_sgr_and_trailing_blanks() {
        let raw = "\x1b[1;31mred\x1b[0m plain\n\x1b[44mblue   \x1b[0m\n\nend\n";
        assert_eq!(plain_of_raw(raw), "red plain\nblue\n\nend\n");
        assert_eq!(plain_of_raw("a  "), "a");
    }
}

#[cfg(test)]
mod move_plan_tests {
    use super::{Placement, plan_window_swaps};

    fn order() -> Vec<String> {
        ["@1", "@2", "@3", "@4"].map(String::from).to_vec()
    }

    /// Applies the swaps to `order` the way tmux does (exchanging places).
    fn apply(mut order: Vec<String>, swaps: &[(String, String)]) -> Vec<String> {
        for (a, b) in swaps {
            let (i, j) = (
                order.iter().position(|w| w == a).unwrap(),
                order.iter().position(|w| w == b).unwrap(),
            );
            order.swap(i, j);
        }
        order
    }

    fn moved(window: &str, placement: Placement) -> Vec<String> {
        let swaps = plan_window_swaps(&order(), window, &placement).unwrap();
        apply(order(), &swaps)
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn first_to_last_and_back() {
        assert_eq!(
            moved("@1", Placement::After("@4".into())),
            ids(&["@2", "@3", "@4", "@1"])
        );
        assert_eq!(
            moved("@4", Placement::Before("@1".into())),
            ids(&["@4", "@1", "@2", "@3"])
        );
        assert_eq!(
            moved("@1", Placement::Index(99)),
            ids(&["@2", "@3", "@4", "@1"])
        );
        assert_eq!(
            moved("@4", Placement::Index(0)),
            ids(&["@4", "@1", "@2", "@3"])
        );
    }

    #[test]
    fn middle_moves_keep_the_others_in_order() {
        assert_eq!(
            moved("@2", Placement::After("@3".into())),
            ids(&["@1", "@3", "@2", "@4"])
        );
        assert_eq!(
            moved("@3", Placement::Before("@2".into())),
            ids(&["@1", "@3", "@2", "@4"])
        );
        assert_eq!(
            moved("@1", Placement::Before("@4".into())),
            ids(&["@2", "@3", "@1", "@4"])
        );
        assert_eq!(
            moved("@2", Placement::Index(2)),
            ids(&["@1", "@3", "@2", "@4"])
        );
    }

    #[test]
    fn a_window_in_place_needs_no_swap() {
        for (window, placement) in [
            ("@2", Placement::After("@1".into())),
            ("@2", Placement::Before("@3".into())),
            ("@1", Placement::Index(0)),
            ("@4", Placement::Index(3)),
            ("@4", Placement::Index(10)),
        ] {
            assert!(
                plan_window_swaps(&order(), window, &placement)
                    .unwrap()
                    .is_empty(),
                "{window} {placement:?}"
            );
        }
    }

    #[test]
    fn unknown_or_own_anchors_are_errors() {
        assert!(plan_window_swaps(&order(), "@9", &Placement::Index(0)).is_err());
        assert!(plan_window_swaps(&order(), "@1", &Placement::Before("@9".into())).is_err());
        assert!(plan_window_swaps(&order(), "@1", &Placement::After("@1".into())).is_err());
    }
}
