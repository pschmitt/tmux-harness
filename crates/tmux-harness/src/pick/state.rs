//! The picker's data: sessions, sorting, filtering, row formatting, event
//! application and key handling. No I/O, so it is all unit-tested.

use ratatui::layout::Rect;
use serde::Deserialize;
use serde_json::Value;

/// One agent session as the daemon reports it (`SessionInfo`, camelCase).
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub agent: String,
    pub tmux_session: String,
    /// The session's name, for display; empty from an older daemon.
    pub tmux_session_name: String,
    pub window_id: String,
    pub window_index: u32,
    pub window_name: String,
    pub pane_id: String,
    pub cwd: String,
    pub state: Option<String>,
    pub since: Option<u64>,
    pub prompt: Option<String>,
    pub title: Option<String>,
    pub last_snippet: Option<String>,
    /// The look the daemon reports (from its config), used for remote hosts.
    pub agent_id: Option<String>,
    pub label: Option<String>,
    pub icon: Option<String>,
    pub color: Option<String>,
    /// The host the session runs on: empty for the local one, else the
    /// `[[hosts]]` name. Not part of the daemon's JSON.
    #[serde(skip)]
    pub host: String,
    /// Position of the host in the list: 0 local, then config order.
    #[serde(skip)]
    pub host_rank: usize,
}

impl Session {
    /// Identifies the session across hosts (pane ids repeat on every host).
    /// For a local session this is the pane id.
    pub fn key(&self) -> String {
        if self.host.is_empty() {
            self.pane_id.clone()
        } else {
            format!("{}\u{1f}{}", self.host, self.pane_id)
        }
    }
}

/// An event of the daemon's `/v1/events` stream that the picker uses.
#[derive(Clone, Debug, PartialEq)]
pub enum DaemonEvent {
    Snapshot(Vec<Session>),
    Upsert(Box<Session>),
    Removed { pane_id: String },
}

/// Parses one text frame of `/v1/events`; `hook` and unknown events are `None`.
pub fn parse_event(text: &str) -> Option<DaemonEvent> {
    let v: Value = serde_json::from_str(text).ok()?;
    match v.get("type")?.as_str()? {
        "snapshot" => Some(DaemonEvent::Snapshot(
            serde_json::from_value(v.get("sessions")?.clone()).ok()?,
        )),
        "session.added" | "session.updated" => Some(DaemonEvent::Upsert(
            serde_json::from_value(v.get("session")?.clone()).ok()?,
        )),
        "session.removed" => Some(DaemonEvent::Removed {
            pane_id: v.get("paneId")?.as_str()?.to_string(),
        }),
        _ => None,
    }
}

// --- sorting, filtering, formatting -----------------------------------------

/// How much a state needs the user: lower sorts first.
fn attention_rank(state: Option<&str>) -> u8 {
    match state {
        Some("waiting") => 0,
        Some("error") => 1,
        Some("done") => 2,
        Some("working") => 3,
        _ => 4,
    }
}

pub fn state_label(state: Option<&str>) -> &'static str {
    match state {
        Some("waiting") => "needs input",
        Some("error") => "error",
        Some("done") => "done",
        Some("working") => "working",
        _ => "idle",
    }
}

impl Session {
    /// The tmux session as shown: its name, else its id (an older daemon
    /// sends no name). Every tmux target keeps using `tmux_session`.
    pub fn session_label(&self) -> &str {
        if self.tmux_session_name.is_empty() {
            &self.tmux_session
        } else {
            &self.tmux_session_name
        }
    }

    /// The tmux session's name when it is not "main" (where nearly every
    /// agent runs), shown in front of the window name; else None.
    pub fn session_prefix(&self) -> Option<&str> {
        let label = self.session_label();
        (!label.is_empty() && label != "main").then_some(label)
    }

    /// The window name, as shown in a row; `session:window` outside "main".
    pub fn display_name(&self) -> String {
        match self.session_prefix() {
            Some(p) => format!("{p}:{}", self.window_name),
            None => self.window_name.clone(),
        }
    }
}

/// By host (local first, then config order), then sessions that need
/// attention first, then most recently changed first.
pub fn compare_sessions(a: &Session, b: &Session) -> std::cmp::Ordering {
    a.host_rank
        .cmp(&b.host_rank)
        .then_with(|| attention_rank(a.state.as_deref()).cmp(&attention_rank(b.state.as_deref())))
        .then(b.since.cmp(&a.since))
        .then_with(|| a.session_label().cmp(b.session_label()))
        .then(a.window_index.cmp(&b.window_index))
        .then_with(|| a.pane_id.cmp(&b.pane_id))
}

pub fn sort_sessions(sessions: &mut [Session]) {
    sessions.sort_by(compare_sessions);
}

/// Every whitespace-separated word of `query` must appear, case-insensitively,
/// in one of the session's visible fields.
pub fn matches_filter(s: &Session, query: &str) -> bool {
    let hay = [
        if s.host.is_empty() {
            "local"
        } else {
            s.host.as_str()
        },
        s.agent.as_str(),
        state_label(s.state.as_deref()),
        s.session_label(),
        s.tmux_session.as_str(),
        s.window_name.as_str(),
        s.cwd.as_str(),
        s.title.as_deref().unwrap_or(""),
        s.prompt.as_deref().unwrap_or(""),
        s.last_snippet.as_deref().unwrap_or(""),
    ]
    .join("\n")
    .to_lowercase();
    query
        .split_whitespace()
        .all(|w| hay.contains(&w.to_lowercase()))
}

/// "5s", "3m", "2h", "4d"; "-" when the state never changed.
pub fn age(now: u64, since: Option<u64>) -> String {
    let Some(since) = since else {
        return "-".into();
    };
    let d = now.saturating_sub(since);
    match d {
        0..60 => format!("{d}s"),
        60..3600 => format!("{}m", d / 60),
        3600..86400 => format!("{}h", d / 3600),
        _ => format!("{}d", d / 86400),
    }
}

/// Collapses whitespace runs and cuts to `max` characters with an ellipsis.
pub fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut out: String = flat.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The last two path components, for rows without a title.
pub fn short_path(cwd: &str) -> String {
    let parts: Vec<&str> = cwd.trim_end_matches('/').rsplit('/').take(2).collect();
    match parts.as_slice() {
        [last] => (*last).to_string(),
        [last, parent] if !parent.is_empty() => format!("{parent}/{last}"),
        [last, _] => format!("/{last}"),
        _ => cwd.to_string(),
    }
}

/// The six cells of a row: state, agent, `session:window`, title or cwd, age,
/// last prompt or reply snippet.
pub fn row_cells(s: &Session, now: u64) -> [String; 6] {
    let title = match s.title.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(t) => one_line(t, 60),
        None => short_path(&s.cwd),
    };
    let snippet = s
        .last_snippet
        .as_deref()
        .or(s.prompt.as_deref())
        .map(|t| one_line(t, 200))
        .unwrap_or_default();
    [
        state_label(s.state.as_deref()).to_string(),
        s.agent.clone(),
        s.display_name(),
        title,
        age(now, s.since),
        snippet,
    ]
}

/// Greedy word wrap to `width` columns (chars); long words are split.
pub fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for line in text.lines() {
        let mut cur = String::new();
        let mut cur_len = 0;
        for word in line.split(' ').filter(|w| !w.is_empty()) {
            let mut word: Vec<char> = word.chars().collect();
            while word.len() > width {
                if cur_len > 0 {
                    out.push(std::mem::take(&mut cur));
                    cur_len = 0;
                }
                out.push(word.drain(..width).collect());
            }
            let wl = word.len();
            if cur_len > 0 && cur_len + 1 + wl > width {
                out.push(std::mem::take(&mut cur));
                cur_len = 0;
            }
            if cur_len > 0 {
                cur.push(' ');
                cur_len += 1;
            }
            cur.extend(word);
            cur_len += wl;
        }
        out.push(cur);
    }
    out
}

/// Deletes the last word and the spaces before it, like Ctrl-w in a shell.
fn delete_word(text: &mut String) {
    let trimmed = text.trim_end().len();
    text.truncate(trimmed);
    let keep = text.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    text.truncate(keep);
}

// --- the application state --------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Typing edits the filter (the default, like fzf).
    Filter,
    /// Typing edits the line to send to the selected session.
    Send,
}

/// What the main loop must do after a key.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Continue,
    Quit,
    Switch(Box<Session>),
    /// Like `Switch`, but a session of another host always opens the local
    /// `@HOST` window (the way out when the kitty window is missing).
    SwitchWindow(Box<Session>),
    Send {
        host: String,
        id: String,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    /// Alt-Enter: like Enter, but a remote session opens its local window.
    AltEnter,
    Tab,
    Esc,
    Backspace,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    /// Shift-Up or Alt-Up: scroll the preview back.
    PreviewUp,
    /// Shift-Down or Alt-Down: scroll the preview forward.
    PreviewDown,
}

/// A mouse event, reduced to what the picker uses; positions are screen cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Click { col: u16, row: u16 },
    WheelUp { col: u16, row: u16 },
    WheelDown { col: u16, row: u16 },
}

/// Two clicks on the same row within this time are a double-click.
pub const DOUBLE_CLICK: std::time::Duration = std::time::Duration::from_millis(500);
/// Rows a PgUp/PgDn moves.
const PAGE: isize = 10;
/// Preview lines per wheel notch or Shift-arrow.
const SCROLL_STEP: usize = 3;

/// Where the last frame put things, for hit-testing mouse events. `draw`
/// fills it in; it is the only place that knows the layout.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hits {
    /// The inner area of the session list.
    pub list: Rect,
    /// Index of the first row shown (the list's scroll offset).
    pub list_offset: usize,
    /// The inner area of the preview.
    pub preview: Rect,
    /// How far the preview can scroll back at most.
    pub max_scroll: usize,
    /// Row of the key hints and the column range `[from, to)` of each hint.
    pub footer_row: u16,
    pub footer_keys: Vec<(u16, u16, Key)>,
}

fn inside(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
}

/// What the picker knows about one remote host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostState {
    pub name: String,
    /// Why the host is greyed out; `None` while it answers or is still being
    /// asked for the first time.
    pub error: Option<String>,
    /// Whether it answered at least once.
    pub loaded: bool,
    fails: u32,
}

/// Failed polls in a row before a host's sessions are dropped; one lost
/// answer must not make the rows flicker.
const FAILS_BEFORE_DROP: u32 = 2;

pub struct App {
    sessions: Vec<Session>,
    /// The configured remote hosts, in config order (rank 1, 2, ...).
    pub hosts: Vec<HostState>,
    pub filter: String,
    pub mode: Mode,
    pub input: String,
    pub connected: bool,
    pub status: String,
    /// This machine's name, for the host column.
    pub local_name: String,
    /// Pane id of the selected session; the selection follows the session
    /// when the order changes.
    selected_pane: Option<String>, // a `Session::key`
    /// Row index used when the selected session is gone or none is chosen.
    cursor: usize,
    /// The last reply of the previewed session and its pane.
    pub preview: Option<(String, String)>,
    /// The live screen of a pane, or why it could not be captured.
    pub screen: Option<(String, Result<String, String>)>,
    /// The `@agent` option of the panes (agent variants), by pane id.
    pub variants: std::collections::HashMap<String, String>,
    requested: Option<(String, Option<String>, Option<u64>)>,
    /// Lines the preview is scrolled back from the bottom of the screen.
    pub preview_scroll: usize,
    /// The layout of the last frame.
    pub hits: std::cell::RefCell<Hits>,
    /// The last click: when, and on which row.
    last_click: Option<(std::time::Instant, usize)>,
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

impl App {
    pub fn new() -> Self {
        Self::with_hosts(&[])
    }

    /// An app that also lists the given remote hosts.
    pub fn with_hosts(hosts: &[String]) -> Self {
        let mut app = Self::empty();
        app.hosts = hosts
            .iter()
            .map(|name| HostState {
                name: name.clone(),
                error: None,
                loaded: false,
                fails: 0,
            })
            .collect();
        app
    }

    fn empty() -> Self {
        Self {
            sessions: Vec::new(),
            hosts: Vec::new(),
            filter: String::new(),
            mode: Mode::Filter,
            input: String::new(),
            connected: true,
            status: String::new(),
            local_name: "local".into(),
            selected_pane: None,
            cursor: 0,
            preview: None,
            screen: None,
            variants: std::collections::HashMap::new(),
            requested: None,
            preview_scroll: 0,
            hits: std::cell::RefCell::new(Hits::default()),
            last_click: None,
        }
    }

    /// The sessions as listed: sorted and filtered.
    pub fn visible(&self) -> Vec<&Session> {
        let mut v: Vec<&Session> = self
            .sessions
            .iter()
            .filter(|s| matches_filter(s, &self.filter))
            .collect();
        v.sort_by(|a, b| compare_sessions(a, b));
        v
    }

    pub fn total(&self) -> usize {
        self.sessions.len()
    }

    /// Sessions of this machine.
    pub fn local_total(&self) -> usize {
        self.sessions.iter().filter(|s| s.host.is_empty()).count()
    }

    /// Whether remote hosts are configured (the list then has a host column).
    pub fn has_hosts(&self) -> bool {
        !self.hosts.is_empty()
    }

    /// Index of the selected row in [`App::visible`].
    pub fn selected_index(&self) -> Option<usize> {
        let vis = self.visible();
        if vis.is_empty() {
            return None;
        }
        let by_pane = self
            .selected_pane
            .as_ref()
            .and_then(|p| vis.iter().position(|s| &s.key() == p));
        Some(by_pane.unwrap_or_else(|| self.cursor.min(vis.len() - 1)))
    }

    pub fn selected(&self) -> Option<Session> {
        let i = self.selected_index()?;
        self.visible().get(i).map(|s| (*s).clone())
    }

    fn select_index(&mut self, i: usize) {
        let pane = self.visible().get(i).map(|s| s.key());
        if pane != self.selected_pane {
            self.preview_scroll = 0;
        }
        self.cursor = i;
        self.selected_pane = pane;
    }

    fn move_by(&mut self, delta: isize) {
        let n = self.visible().len();
        if n == 0 {
            return;
        }
        let cur = self.selected_index().unwrap_or(0) as isize;
        self.select_index((cur + delta).clamp(0, n as isize - 1) as usize);
    }

    /// Applies a daemon event. Snippets are not part of the event stream, so
    /// an update keeps the snippet the picker already has.
    pub fn apply(&mut self, ev: DaemonEvent) {
        match ev {
            DaemonEvent::Snapshot(list) => {
                // Only the local sessions: the remote ones come from `set_host`
                let (old, remote): (Vec<Session>, Vec<Session>) =
                    std::mem::take(&mut self.sessions)
                        .into_iter()
                        .partition(|s| s.host.is_empty());
                self.sessions = list;
                for s in &mut self.sessions {
                    if s.last_snippet.is_none() {
                        s.last_snippet = old
                            .iter()
                            .find(|o| o.pane_id == s.pane_id)
                            .and_then(|o| o.last_snippet.clone());
                    }
                }
                self.sessions.extend(remote);
            }
            DaemonEvent::Upsert(s) => {
                let mut s = *s;
                match self
                    .sessions
                    .iter_mut()
                    .find(|o| o.host.is_empty() && o.pane_id == s.pane_id)
                {
                    Some(o) => {
                        if s.last_snippet.is_none() {
                            s.last_snippet = o.last_snippet.take();
                        }
                        *o = s;
                    }
                    None => self.sessions.push(s),
                }
            }
            DaemonEvent::Removed { pane_id } => self
                .sessions
                .retain(|s| !(s.host.is_empty() && s.pane_id == pane_id)),
        }
        // Keep the cursor inside the list
        let n = self.visible().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    /// Takes over the snippets of a `?summary=1` listing.
    pub fn apply_snippets(&mut self, list: &[Session]) {
        for s in self.sessions.iter_mut().filter(|s| s.host.is_empty()) {
            if let Some(n) = list.iter().find(|n| n.pane_id == s.pane_id)
                && n.last_snippet.is_some()
            {
                s.last_snippet = n.last_snippet.clone();
            }
        }
    }

    /// Takes over the answer of a remote host. A host that fails twice in a
    /// row loses its sessions and shows the reason; one failure keeps what was
    /// shown. An answer for a host that is not configured is ignored.
    pub fn set_host(&mut self, name: &str, result: Result<Vec<Session>, String>) {
        let Some(i) = self.hosts.iter().position(|h| h.name == name) else {
            return;
        };
        match result {
            Ok(list) => {
                let h = &mut self.hosts[i];
                (h.error, h.loaded, h.fails) = (None, true, 0);
                self.sessions.retain(|s| s.host != name);
                for mut s in list {
                    s.host = name.to_string();
                    s.host_rank = i + 1;
                    self.sessions.push(s);
                }
            }
            Err(e) => {
                let h = &mut self.hosts[i];
                h.fails += 1;
                if h.fails >= FAILS_BEFORE_DROP || !h.loaded {
                    h.error = Some(e);
                    self.sessions.retain(|s| s.host != name);
                }
            }
        }
        let n = self.visible().len();
        self.cursor = self.cursor.min(n.saturating_sub(1));
    }

    /// The session whose last reply should be fetched now: the selected one,
    /// when it or its state changed since the last request.
    pub fn take_preview_request(&mut self) -> Option<Session> {
        let s = self.selected();
        let key = s.as_ref().map(|s| (s.key(), s.state.clone(), s.since));
        if key == self.requested {
            return None;
        }
        self.requested = key;
        s
    }

    pub fn set_screen(&mut self, pane_id: String, screen: Result<String, String>) {
        self.screen = Some((pane_id, screen));
    }

    /// The `@agent` variant of a session's pane.
    pub fn variant<'a>(&'a self, s: &'a Session) -> Option<&'a str> {
        if !s.host.is_empty() {
            return s.agent_id.as_deref();
        }
        self.variants.get(&s.pane_id).map(String::as_str)
    }

    pub fn set_preview(&mut self, pane_id: String, text: String) {
        self.preview = Some((pane_id, text));
    }

    pub fn on_key(&mut self, key: Key) -> Outcome {
        match self.mode {
            Mode::Filter => self.key_filter(key),
            Mode::Send => self.key_send(key),
        }
    }

    /// Edits the filter and puts the selection on the first match, as fzf does.
    fn edit_filter(&mut self, edit: impl FnOnce(&mut String)) {
        let before = self.filter.clone();
        edit(&mut self.filter);
        if self.filter != before {
            self.select_index(0);
        }
    }

    fn scroll_preview(&mut self, up: bool) {
        let max = self.hits.borrow().max_scroll;
        self.preview_scroll = if up {
            (self.preview_scroll + SCROLL_STEP).min(max)
        } else {
            self.preview_scroll.saturating_sub(SCROLL_STEP)
        };
    }

    /// Typing goes to the filter; everything else is a control key.
    fn key_filter(&mut self, key: Key) -> Outcome {
        self.status.clear();
        match key {
            Key::Ctrl('c') => return Outcome::Quit,
            Key::Esc => {
                if self.filter.is_empty() {
                    return Outcome::Quit;
                }
                self.edit_filter(String::clear);
            }
            Key::Enter => {
                if let Some(s) = self.selected() {
                    return Outcome::Switch(Box::new(s));
                }
            }
            Key::AltEnter | Key::Ctrl('o') => {
                if let Some(s) = self.selected() {
                    return Outcome::SwitchWindow(Box::new(s));
                }
            }
            Key::Tab => {
                if self.selected().is_some() {
                    self.mode = Mode::Send;
                    self.input.clear();
                }
            }
            Key::Backspace => self.edit_filter(|f| {
                f.pop();
            }),
            Key::Ctrl('u') => self.edit_filter(String::clear),
            Key::Ctrl('w') => self.edit_filter(delete_word),
            Key::Char(c) => self.edit_filter(|f| f.push(c)),
            Key::Down | Key::Ctrl('n') => self.move_by(1),
            Key::Up | Key::Ctrl('p') | Key::Ctrl('k') => self.move_by(-1),
            Key::PageDown => self.move_by(PAGE),
            Key::PageUp => self.move_by(-PAGE),
            Key::Home => self.select_index(0),
            Key::End => {
                let n = self.visible().len();
                self.select_index(n.saturating_sub(1));
            }
            Key::PreviewUp => self.scroll_preview(true),
            Key::PreviewDown => self.scroll_preview(false),
            Key::Ctrl(_) => {}
        }
        Outcome::Continue
    }

    /// Handles a mouse event against the layout of the last frame. `now` is
    /// passed in so that double-clicks can be tested.
    pub fn on_mouse(&mut self, m: Mouse, now: std::time::Instant) -> Outcome {
        let hits = self.hits.borrow().clone();
        match m {
            Mouse::WheelUp { col, row } | Mouse::WheelDown { col, row } => {
                let up = matches!(m, Mouse::WheelUp { .. });
                if inside(hits.preview, col, row) {
                    self.scroll_preview(up);
                } else if inside(hits.list, col, row) {
                    self.move_by(if up { -1 } else { 1 });
                }
                Outcome::Continue
            }
            Mouse::Click { col, row } => {
                if row == hits.footer_row {
                    let hint = hits
                        .footer_keys
                        .iter()
                        .find(|(from, to, _)| col >= *from && col < *to);
                    return match hint {
                        Some((_, _, key)) => self.on_key(*key),
                        None => Outcome::Continue,
                    };
                }
                if !inside(hits.list, col, row) {
                    return Outcome::Continue;
                }
                let index = hits.list_offset + usize::from(row - hits.list.y);
                if index >= self.visible().len() {
                    // below the sessions: the greyed-out host lines
                    return Outcome::Continue;
                }
                self.status.clear();
                let double = self
                    .last_click
                    .is_some_and(|(t, i)| i == index && now.duration_since(t) <= DOUBLE_CLICK);
                self.select_index(index);
                if double && self.mode == Mode::Filter {
                    self.last_click = None;
                    return self
                        .selected()
                        .map_or(Outcome::Continue, |s| Outcome::Switch(Box::new(s)));
                }
                self.last_click = Some((now, index));
                Outcome::Continue
            }
        }
    }

    fn key_send(&mut self, key: Key) -> Outcome {
        match key {
            Key::Enter => {
                self.mode = Mode::Filter;
                let text = std::mem::take(&mut self.input);
                match self.selected() {
                    Some(s) if !text.trim().is_empty() => Outcome::Send {
                        host: s.host,
                        id: s.id,
                        text,
                    },
                    _ => Outcome::Continue,
                }
            }
            Key::Esc | Key::Ctrl('c') => {
                self.mode = Mode::Filter;
                self.input.clear();
                Outcome::Continue
            }
            Key::Backspace => {
                self.input.pop();
                Outcome::Continue
            }
            Key::Ctrl('u') => {
                self.input.clear();
                Outcome::Continue
            }
            Key::Ctrl('w') => {
                delete_word(&mut self.input);
                Outcome::Continue
            }
            Key::Char(c) => {
                self.input.push(c);
                Outcome::Continue
            }
            _ => Outcome::Continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(pane: &str, state: &str, since: u64) -> Session {
        Session {
            id: format!("id-{pane}"),
            agent: "claude".into(),
            tmux_session: "main".into(),
            window_id: "@1".into(),
            window_index: 1,
            window_name: "work".into(),
            pane_id: pane.into(),
            cwd: "/home/u/src/proj".into(),
            state: Some(state.into()),
            since: Some(since),
            ..Session::default()
        }
    }

    fn panes(app: &App) -> Vec<String> {
        app.visible().iter().map(|s| s.pane_id.clone()).collect()
    }

    #[test]
    fn sorts_attention_first_then_recent() {
        let mut v = vec![
            s("%1", "idle", 10),
            s("%2", "working", 50),
            s("%3", "waiting", 5),
            s("%4", "done", 20),
            s("%5", "waiting", 30),
            s("%6", "error", 1),
        ];
        sort_sessions(&mut v);
        let order: Vec<&str> = v.iter().map(|s| s.pane_id.as_str()).collect();
        assert_eq!(order, ["%5", "%3", "%6", "%4", "%2", "%1"]);
    }

    #[test]
    fn rows_name_the_session_only_outside_main() {
        let mut x = s("%1", "idle", 1);
        x.tmux_session = "$0".into();
        x.window_name = "tmux-harness".into();
        // An older daemon sends only the id: shown, it is not "main"
        assert_eq!(x.display_name(), "$0:tmux-harness");
        x.tmux_session_name = "main".into();
        assert_eq!(x.display_name(), "tmux-harness");
        assert_eq!(x.session_prefix(), None);
        x.tmux_session_name = "work".into();
        assert_eq!(x.display_name(), "work:tmux-harness");
        assert_eq!(x.session_prefix(), Some("work"));
        assert_eq!(x.tmux_session, "$0");
        assert!(matches_filter(&x, "work"));
        assert!(matches_filter(&x, "$0"));
        let json = r#"{"tmuxSession":"$0","tmuxSessionName":"main","windowName":"w"}"#;
        let parsed: Session = serde_json::from_str(json).unwrap();
        assert_eq!(parsed.display_name(), "w");
    }

    #[test]
    fn filter_matches_words_in_any_field() {
        let mut a = s("%1", "waiting", 1);
        a.title = Some("Fix the parser".into());
        assert!(matches_filter(&a, ""));
        assert!(matches_filter(&a, "PARSER claude"));
        assert!(matches_filter(&a, "needs"));
        assert!(matches_filter(&a, "proj main"));
        assert!(!matches_filter(&a, "parser codex"));
    }

    #[test]
    fn ages() {
        assert_eq!(age(100, Some(95)), "5s");
        assert_eq!(age(1000, Some(1000 - 180)), "3m");
        assert_eq!(age(100_000, Some(100_000 - 7300)), "2h");
        assert_eq!(age(1_000_000, Some(1_000_000 - 400_000)), "4d");
        assert_eq!(age(5, Some(10)), "0s");
        assert_eq!(age(5, None), "-");
    }

    #[test]
    fn one_line_collapses_and_cuts() {
        assert_eq!(one_line("a \n  b\tc", 20), "a b c");
        assert_eq!(one_line("abcdefghij", 5), "abcd…");
    }

    #[test]
    fn row_formatting() {
        let mut a = s("%1", "waiting", 90);
        a.prompt = Some("do the\nthing".into());
        let cells = row_cells(&a, 100);
        assert_eq!(
            cells,
            [
                "needs input",
                "claude",
                "work",
                "src/proj",
                "10s",
                "do the thing"
            ]
        );
        a.title = Some("Parser fix".into());
        a.last_snippet = Some("Done, tests pass".into());
        let cells = row_cells(&a, 100);
        assert_eq!(cells[3], "Parser fix");
        assert_eq!(cells[5], "Done, tests pass");
    }

    #[test]
    fn wraps_text() {
        assert_eq!(wrap_text("aaa bbb ccc", 7), ["aaa bbb", "ccc"]);
        assert_eq!(wrap_text("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap_text("a\n\nb", 5), ["a", "", "b"]);
    }

    #[test]
    fn parses_events() {
        let snap = r#"{"type":"snapshot","host":"h","sessions":[{"id":"i","agent":"claude","tmuxSession":"m","windowId":"@1","windowIndex":2,"windowName":"w","paneId":"%1","cwd":"/x","state":"working","since":7,"transcriptPath":""}]}"#;
        let Some(DaemonEvent::Snapshot(l)) = parse_event(snap) else {
            panic!()
        };
        assert_eq!(l[0].pane_id, "%1");
        assert_eq!(l[0].window_index, 2);
        assert_eq!(l[0].since, Some(7));
        let upd =
            r#"{"type":"session.updated","session":{"id":"i","agent":"codex","paneId":"%1"}}"#;
        assert!(matches!(parse_event(upd), Some(DaemonEvent::Upsert(s)) if s.agent == "codex"));
        let rm = r#"{"type":"session.removed","id":"i","paneId":"%1"}"#;
        assert_eq!(
            parse_event(rm),
            Some(DaemonEvent::Removed {
                pane_id: "%1".into()
            })
        );
        assert_eq!(
            parse_event(r#"{"type":"hook","paneId":"%1","event":{}}"#),
            None
        );
        assert_eq!(parse_event("nope"), None);
    }

    #[test]
    fn applies_events() {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(vec![
            s("%1", "idle", 1),
            s("%2", "working", 2),
        ]));
        assert_eq!(panes(&app), ["%2", "%1"]);
        // An update reorders and keeps the snippet
        let mut with_snippet = s("%1", "idle", 1);
        with_snippet.last_snippet = Some("hello".into());
        app.apply(DaemonEvent::Upsert(Box::new(with_snippet)));
        app.apply(DaemonEvent::Upsert(Box::new(s("%1", "waiting", 9))));
        assert_eq!(panes(&app), ["%1", "%2"]);
        assert_eq!(
            app.visible()[0].last_snippet.as_deref(),
            Some("hello"),
            "snippet kept"
        );
        app.apply(DaemonEvent::Upsert(Box::new(s("%3", "done", 3))));
        assert_eq!(panes(&app), ["%1", "%3", "%2"]);
        app.apply(DaemonEvent::Removed {
            pane_id: "%1".into(),
        });
        assert_eq!(panes(&app), ["%3", "%2"]);
        let mut n = s("%3", "done", 3);
        n.last_snippet = Some("reply".into());
        app.apply_snippets(&[n]);
        assert_eq!(app.visible()[0].last_snippet.as_deref(), Some("reply"));
    }

    #[test]
    fn selection_follows_the_session() {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(vec![
            s("%1", "waiting", 5),
            s("%2", "idle", 1),
        ]));
        app.on_key(Key::Down);
        assert_eq!(app.selected().unwrap().pane_id, "%2");
        // %2 now needs attention and sorts above %1; the selection stays on it
        app.apply(DaemonEvent::Upsert(Box::new(s("%2", "waiting", 9))));
        assert_eq!(panes(&app), ["%2", "%1"]);
        assert_eq!(app.selected().unwrap().pane_id, "%2");
        assert_eq!(app.selected_index(), Some(0));
    }

    #[test]
    fn preview_request_only_on_change() {
        let mut app = App::new();
        assert!(app.take_preview_request().is_none());
        app.apply(DaemonEvent::Snapshot(vec![
            s("%1", "working", 5),
            s("%2", "idle", 1),
        ]));
        assert_eq!(app.take_preview_request().unwrap().pane_id, "%1");
        assert!(app.take_preview_request().is_none());
        app.apply(DaemonEvent::Upsert(Box::new(s("%1", "done", 8))));
        assert_eq!(app.take_preview_request().unwrap().pane_id, "%1");
        app.on_key(Key::Down);
        assert_eq!(app.take_preview_request().unwrap().pane_id, "%2");
    }

    fn typed(app: &mut App, text: &str) {
        for c in text.chars() {
            app.on_key(Key::Char(c));
        }
    }

    fn two() -> App {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(vec![
            s("%1", "waiting", 5),
            s("%2", "idle", 1),
        ]));
        app
    }

    #[test]
    fn typing_filters_and_letters_are_no_commands() {
        let mut app = App::new();
        assert_eq!(app.on_key(Key::Enter), Outcome::Continue);
        app = two();
        // q, s, w, j, k, g and / are plain text
        typed(&mut app, "qswjkg/");
        assert_eq!(app.filter, "qswjkg/");
        assert_eq!(app.mode, Mode::Filter);
        assert!(panes(&app).is_empty());
        assert_eq!(
            app.on_key(Key::Enter),
            Outcome::Continue,
            "nothing selected"
        );
        app.on_key(Key::Ctrl('u'));
        typed(&mut app, "idle");
        assert_eq!(panes(&app), ["%2"]);
        assert!(matches!(app.on_key(Key::Enter), Outcome::Switch(s) if s.pane_id == "%2"));
    }

    #[test]
    fn editing_the_filter() {
        let mut app = two();
        typed(&mut app, "wor king");
        app.on_key(Key::Backspace);
        assert_eq!(app.filter, "wor kin");
        app.on_key(Key::Ctrl('w'));
        assert_eq!(app.filter, "wor ");
        app.on_key(Key::Ctrl('w'));
        assert_eq!(app.filter, "");
        typed(&mut app, "abc");
        app.on_key(Key::Ctrl('u'));
        assert_eq!(app.filter, "");
        app.on_key(Key::Backspace);
        assert_eq!(app.filter, "", "backspace on an empty filter is harmless");
    }

    #[test]
    fn esc_clears_the_filter_then_quits_and_ctrl_c_quits() {
        let mut app = two();
        typed(&mut app, "idle");
        assert_eq!(app.on_key(Key::Esc), Outcome::Continue);
        assert_eq!((app.filter.as_str(), panes(&app).len()), ("", 2));
        assert_eq!(app.on_key(Key::Esc), Outcome::Quit);
        typed(&mut app, "x");
        assert_eq!(app.on_key(Key::Ctrl('c')), Outcome::Quit);
    }

    #[test]
    fn navigation_keys_and_selection_reset_on_typing() {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(
            (1..=25).map(|n| s(&format!("%{n}"), "idle", n)).collect(),
        ));
        let sel = |app: &App| app.selected_index().unwrap();
        app.on_key(Key::Ctrl('n'));
        assert_eq!(sel(&app), 1);
        app.on_key(Key::Down);
        app.on_key(Key::Ctrl('p'));
        app.on_key(Key::Ctrl('k'));
        assert_eq!(sel(&app), 0);
        app.on_key(Key::Up);
        assert_eq!(sel(&app), 0, "clamped at the top");
        app.on_key(Key::PageDown);
        assert_eq!(sel(&app), 10);
        app.on_key(Key::PageUp);
        assert_eq!(sel(&app), 0);
        app.on_key(Key::End);
        assert_eq!(sel(&app), 24);
        app.on_key(Key::PageDown);
        assert_eq!(sel(&app), 24);
        app.on_key(Key::Home);
        assert_eq!(sel(&app), 0);
        // typing puts the selection back on the first match
        app.on_key(Key::End);
        app.on_key(Key::Char('i'));
        assert_eq!(sel(&app), 0);
    }

    #[test]
    fn tab_sends_a_line() {
        let mut app = two();
        app.on_key(Key::Tab);
        assert_eq!(app.mode, Mode::Send);
        typed(&mut app, "hi there");
        app.on_key(Key::Ctrl('w'));
        typed(&mut app, "you");
        assert_eq!(
            app.on_key(Key::Enter),
            Outcome::Send {
                host: String::new(),
                id: "id-%1".into(),
                text: "hi you".into()
            }
        );
        assert_eq!(app.mode, Mode::Filter);
        app.on_key(Key::Tab);
        assert_eq!(app.on_key(Key::Enter), Outcome::Continue, "empty text");
        app.on_key(Key::Tab);
        app.on_key(Key::Char('x'));
        app.on_key(Key::Esc);
        assert_eq!((app.mode, app.input.as_str()), (Mode::Filter, ""));
        // Tab with nothing selected does not enter send mode
        typed(&mut app, "nomatch");
        app.on_key(Key::Tab);
        assert_eq!(app.mode, Mode::Filter);
    }

    #[test]
    fn local_window_keys() {
        let mut app = two();
        assert!(matches!(app.on_key(Key::AltEnter), Outcome::SwitchWindow(s) if s.pane_id == "%1"));
        assert!(matches!(
            app.on_key(Key::Ctrl('o')),
            Outcome::SwitchWindow(_)
        ));
    }

    #[test]
    fn preview_scrolls_within_its_limit() {
        let mut app = two();
        app.hits.borrow_mut().max_scroll = 4;
        app.on_key(Key::PreviewUp);
        assert_eq!(app.preview_scroll, 3);
        app.on_key(Key::PreviewUp);
        assert_eq!(app.preview_scroll, 4);
        app.on_key(Key::PreviewDown);
        assert_eq!(app.preview_scroll, 1);
        app.on_key(Key::PreviewDown);
        assert_eq!(app.preview_scroll, 0);
        // moving to another session shows its bottom again
        app.on_key(Key::PreviewUp);
        app.on_key(Key::Down);
        assert_eq!(app.preview_scroll, 0);
    }

    fn with_layout(app: &App) {
        *app.hits.borrow_mut() = Hits {
            list: Rect::new(1, 2, 30, 5),
            list_offset: 0,
            preview: Rect::new(33, 2, 40, 5),
            max_scroll: 10,
            footer_row: 9,
            footer_keys: vec![(0, 10, Key::Enter), (10, 20, Key::Tab)],
        };
    }

    #[test]
    fn mouse_click_selects_and_double_click_enters() {
        use std::time::{Duration, Instant};
        let mut app = two();
        with_layout(&app);
        let t0 = Instant::now();
        // row 3 is the second session (list starts at row 2)
        assert_eq!(
            app.on_mouse(Mouse::Click { col: 5, row: 3 }, t0),
            Outcome::Continue
        );
        assert_eq!(app.selected().unwrap().pane_id, "%2");
        // too late: only selects
        let late = t0 + DOUBLE_CLICK + Duration::from_millis(1);
        assert_eq!(
            app.on_mouse(Mouse::Click { col: 5, row: 3 }, late),
            Outcome::Continue
        );
        // quick second click on the same row enters
        let quick = late + Duration::from_millis(100);
        assert!(matches!(
            app.on_mouse(Mouse::Click { col: 5, row: 3 }, quick),
            Outcome::Switch(s) if s.pane_id == "%2"
        ));
        // two quick clicks on different rows do not
        let mut app = two();
        with_layout(&app);
        app.on_mouse(Mouse::Click { col: 5, row: 2 }, t0);
        let o = app.on_mouse(
            Mouse::Click { col: 5, row: 3 },
            t0 + Duration::from_millis(50),
        );
        assert_eq!(o, Outcome::Continue);
        assert_eq!(app.selected().unwrap().pane_id, "%2");
    }

    #[test]
    fn mouse_clicks_outside_rows_do_nothing() {
        let mut app = two();
        with_layout(&app);
        let now = std::time::Instant::now();
        for (col, row) in [(5, 6), (0, 3), (40, 3), (5, 0)] {
            // below the last session, left of / right of the list, above it
            assert_eq!(
                app.on_mouse(Mouse::Click { col, row }, now),
                Outcome::Continue
            );
            assert_eq!(app.selected().unwrap().pane_id, "%1");
        }
    }

    #[test]
    fn mouse_list_offset_shifts_the_row() {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(
            (1..=20).map(|n| s(&format!("%{n}"), "idle", n)).collect(),
        ));
        with_layout(&app);
        app.hits.borrow_mut().list_offset = 10;
        app.on_mouse(Mouse::Click { col: 5, row: 4 }, std::time::Instant::now());
        assert_eq!(app.selected_index(), Some(12));
    }

    #[test]
    fn mouse_wheel_moves_the_list_or_scrolls_the_preview() {
        let mut app = two();
        with_layout(&app);
        let now = std::time::Instant::now();
        app.on_mouse(Mouse::WheelDown { col: 5, row: 3 }, now);
        assert_eq!(app.selected().unwrap().pane_id, "%2");
        app.on_mouse(Mouse::WheelUp { col: 5, row: 3 }, now);
        assert_eq!(app.selected().unwrap().pane_id, "%1");
        // over the preview
        app.on_mouse(Mouse::WheelUp { col: 40, row: 3 }, now);
        assert_eq!((app.preview_scroll, app.selected_index()), (3, Some(0)));
        app.on_mouse(Mouse::WheelDown { col: 40, row: 3 }, now);
        assert_eq!(app.preview_scroll, 0);
        // elsewhere: nothing
        app.on_mouse(Mouse::WheelDown { col: 5, row: 0 }, now);
        assert_eq!(app.selected_index(), Some(0));
    }

    #[test]
    fn mouse_click_on_a_footer_hint_presses_its_key() {
        let mut app = two();
        with_layout(&app);
        let now = std::time::Instant::now();
        assert!(matches!(
            app.on_mouse(Mouse::Click { col: 3, row: 9 }, now),
            Outcome::Switch(_)
        ));
        app.on_mouse(Mouse::Click { col: 12, row: 9 }, now);
        assert_eq!(app.mode, Mode::Send);
        assert_eq!(
            app.on_mouse(Mouse::Click { col: 30, row: 9 }, now),
            Outcome::Continue
        );
    }

    fn remote(host: &str, pane: &str, state: &str, since: u64) -> Session {
        Session {
            host: host.into(),
            ..s(pane, state, since)
        }
    }

    #[test]
    fn hosts_merge_local_first_then_config_order() {
        let mut app = App::with_hosts(&["b".into(), "a".into()]);
        app.apply(DaemonEvent::Snapshot(vec![
            s("%1", "idle", 1),
            s("%2", "idle", 9),
        ]));
        // "a" answers first, but "b" comes first in the config
        app.set_host("a", Ok(vec![remote("", "%1", "waiting", 50)]));
        app.set_host(
            "b",
            Ok(vec![
                remote("", "%1", "idle", 5),
                remote("", "%7", "working", 6),
            ]),
        );
        let order: Vec<String> = app
            .visible()
            .iter()
            .map(|s| format!("{}{}", s.host, s.pane_id))
            .collect();
        assert_eq!(order, ["%2", "%1", "b%7", "b%1", "a%1"]);
        // identical pane ids on two hosts stay distinct
        let keys: std::collections::HashSet<String> =
            app.visible().iter().map(|s| s.key()).collect();
        assert_eq!(keys.len(), 5);
        // a local snapshot and local removal leave the remote sessions alone
        app.apply(DaemonEvent::Snapshot(vec![s("%1", "idle", 1)]));
        app.apply(DaemonEvent::Removed {
            pane_id: "%1".into(),
        });
        assert_eq!(app.visible().len(), 3);
        assert_eq!(app.local_total(), 0);
        // the host is part of the filter
        app.filter = "b".into();
        assert!(app.visible().iter().all(|s| s.host == "b"));
        app.filter = "local".into();
        assert!(app.visible().is_empty());
    }

    #[test]
    fn selection_stays_on_the_session_of_its_host() {
        let mut app = App::with_hosts(&["h".into()]);
        app.apply(DaemonEvent::Snapshot(vec![s("%1", "idle", 1)]));
        app.set_host("h", Ok(vec![remote("", "%1", "idle", 1)]));
        app.on_key(Key::Down);
        assert_eq!(app.selected().unwrap().host, "h");
        app.apply(DaemonEvent::Upsert(Box::new(s("%1", "waiting", 9))));
        assert_eq!(app.selected().unwrap().host, "h");
        assert!(matches!(app.on_key(Key::Enter), Outcome::Switch(x) if x.host == "h"));
        assert!(matches!(app.on_key(Key::AltEnter), Outcome::SwitchWindow(x) if x.host == "h"));
        app.on_key(Key::Tab);
        app.on_key(Key::Char('x'));
        assert!(matches!(app.on_key(Key::Enter), Outcome::Send { host, .. } if host == "h"));
    }

    #[test]
    fn a_failing_host_is_greyed_out_after_two_misses() {
        let mut app = App::with_hosts(&["h".into()]);
        // never answered: shown as unreachable at once
        app.set_host("h", Err("timed out after 6s".into()));
        assert_eq!(app.hosts[0].error.as_deref(), Some("timed out after 6s"));
        app.set_host("h", Ok(vec![remote("", "%1", "idle", 1)]));
        assert_eq!(app.hosts[0].error, None);
        assert_eq!(app.visible().len(), 1);
        // one lost answer keeps the rows, the second drops them
        app.set_host("h", Err("exit status 255".into()));
        assert_eq!(app.visible().len(), 1);
        assert_eq!(app.hosts[0].error, None);
        app.set_host("h", Err("exit status 255".into()));
        assert!(app.visible().is_empty());
        assert_eq!(app.hosts[0].error.as_deref(), Some("exit status 255"));
        // it comes back
        app.set_host("h", Ok(vec![remote("", "%1", "idle", 1)]));
        assert_eq!((app.visible().len(), app.hosts[0].error.clone()), (1, None));
        // unknown hosts are ignored
        app.set_host("zz", Ok(vec![remote("", "%9", "idle", 1)]));
        assert_eq!(app.visible().len(), 1);
    }
}
