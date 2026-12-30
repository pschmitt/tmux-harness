use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
    Opencode,
}

impl AgentKind {
    /// The kind named `name` (`claude`, `codex`, `agy`, `opencode`).
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            "opencode" => Some(Self::Opencode),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Opencode => "opencode",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuickOption {
    pub label: String,
    pub action: String,
    pub value: String,
}

/// How a client draws a session's agent: the agent entry of the config file
/// that the pane matched (or the built-in one). Every field is left out of
/// the JSON while it is not known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentLook {
    /// The id of the agent entry (the variant), for example `claude-work`;
    /// the kind's name when no entry matched.
    #[serde(default, rename = "agentId", skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// A Nerd Font glyph.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// `#rrggbb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: String,
    pub agent: AgentKind,
    pub tmux_session: String,
    /// The session's name, for display (it can change; the id targets tmux).
    /// Empty from older daemons.
    #[serde(default)]
    pub tmux_session_name: String,
    pub window_id: String,
    pub window_index: u32,
    pub window_name: String,
    pub pane_id: String,
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Unix seconds of the last state change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub transcript_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_snippet: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuickOption>,
    /// The approval or choice dialog open in the pane, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<Dialog>,
    /// The model the session answers with, as the agent names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Background commands, monitors and subagents: all running ones and
    /// the latest finished ones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<crate::activity::Task>,
    /// Claude artifacts the conversation created or updated, newest last;
    /// left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<crate::activity::Artifact>,
    /// The agent's variant, label, icon and colour from the config file.
    #[serde(flatten)]
    pub look: AgentLook,
    /// What the registry learns by watching the pane.
    #[serde(flatten)]
    pub live: Live,
    /// The panes the agent opened next to its own to show something live
    /// (see `docs/design.md`, "Panels"); left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<Panel>,
    /// The agent's process, when the registry found it itself.
    #[serde(skip)]
    pub process: Option<Process>,
}

/// The process an agent runs as in its pane. A pid alone can come back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Process {
    /// What tmux started in the pane: the agent, or the shell it runs in.
    pub pane_pid: u32,
    pub pid: u32,
    /// `starttime` of `/proc/PID/stat`.
    pub started: u64,
}

impl Process {
    /// When it started, in unix milliseconds.
    pub fn started_ms(&self) -> Option<u64> {
        static BOOT: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
        let boot = (*BOOT.get_or_init(crate::tmux::boot_time))?;
        Some(crate::tmux::ticks_ms(boot, self.started))
    }
}

impl SessionInfo {
    /// A session of which only this much is known.
    pub fn bare(agent: AgentKind, id: &str, pane_id: &str) -> Self {
        Self {
            id: id.to_string(),
            agent,
            tmux_session: String::new(),
            tmux_session_name: String::new(),
            window_id: String::new(),
            window_index: 0,
            window_name: String::new(),
            pane_id: pane_id.to_string(),
            cwd: String::new(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: String::new(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
            dialog: None,
            model: None,
            tasks: Vec::new(),
            artifacts: Vec::new(),
            look: AgentLook::default(),
            live: Live::default(),
            panels: Vec::new(),
            process: None,
        }
    }
}

/// What a panel shows (`@harness_panel_kind`; absent means a log).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelKind {
    /// A command's live output.
    #[default]
    Log,
    /// A unified diff, in `src`.
    Diff,
    /// An image file, in `src`.
    Image,
    /// A file, in `src` (`path` or `path:line`).
    File,
    /// Steps and their progress, in `progress`.
    Progress,
}

impl PanelKind {
    /// The kind a pane option names; unknown or empty names are a log.
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "diff" => Self::Diff,
            "image" => Self::Image,
            "file" => Self::File,
            "progress" => Self::Progress,
            _ => Self::Log,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Log => "log",
            Self::Diff => "diff",
            Self::Image => "image",
            Self::File => "file",
            Self::Progress => "progress",
        }
    }
}

/// A tmux pane tagged `@follow_owner` with an agent's pane: a view the agent
/// opened for the user, a log by default (see [`PanelKind`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Panel {
    pub pane_id: String,
    /// The pane's title without its `follow: ` prefix.
    pub title: String,
    /// False once the command ended (the pane stays through `remain-on-exit`).
    pub running: bool,
    /// The command's exit status once it ended; null while running.
    pub exit_status: Option<i32>,
    /// `@harness_panel_kind`.
    #[serde(default)]
    pub kind: PanelKind,
    /// `@harness_panel_src`: the file of a diff, image or file panel (`path`
    /// or `path:line`, absolute).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// `@harness_panel_progress`: the state of a progress panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<PanelProgress>,
}

/// The steps of a progress panel, as `@harness_panel_progress` holds them
/// (JSON, camelCase) and `panels[].progress` shows them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelProgress {
    pub steps: Vec<ProgressStep>,
    /// Index of the running step; null once all steps are done.
    pub current: Option<usize>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProgressStep {
    pub label: String,
    /// Unix seconds the step started; null while pending.
    #[serde(default)]
    pub started_at: Option<u64>,
    /// Unix seconds the step finished; null until then.
    #[serde(default)]
    pub ended_at: Option<u64>,
}

impl PanelProgress {
    pub fn new(labels: &[String], now: u64) -> Self {
        let mut p = Self {
            steps: labels
                .iter()
                .map(|l| ProgressStep {
                    label: l.clone(),
                    ..Default::default()
                })
                .collect(),
            current: None,
        };
        p.set(0, now);
        p
    }

    /// Steps that ended.
    pub fn finished(&self) -> usize {
        self.steps.iter().filter(|s| s.ended_at.is_some()).count()
    }

    /// Makes step `index` (0-based) the running one: the steps before it end
    /// (an unstarted one starts and ends now), the ones after it are pending
    /// again. An index past the end completes every step.
    pub fn set(&mut self, index: usize, now: u64) {
        for (i, s) in self.steps.iter_mut().enumerate() {
            if i < index {
                s.started_at.get_or_insert(now);
                s.ended_at.get_or_insert(now);
            } else if i == index {
                s.started_at.get_or_insert(now);
                s.ended_at = None;
            } else {
                s.started_at = None;
                s.ended_at = None;
            }
        }
        self.current = (index < self.steps.len()).then_some(index);
    }

    /// Ends the running step and starts the next.
    pub fn next(&mut self, now: u64) {
        let index = self.current.map_or(self.steps.len(), |c| c + 1);
        self.set(index, now);
    }

    /// Seconds left, estimated from the average duration of the finished
    /// steps; `None` while no step has finished (or all are).
    pub fn eta_secs(&self, now: u64) -> Option<u64> {
        let current = self.current?;
        let done: Vec<u64> = self
            .steps
            .iter()
            .filter_map(|s| Some(s.ended_at?.saturating_sub(s.started_at?)))
            .collect();
        if done.is_empty() {
            return None;
        }
        let avg = done.iter().sum::<u64>() / done.len() as u64;
        let elapsed = self.steps[current]
            .started_at
            .map_or(0, |t| now.saturating_sub(t));
        let rest = (self.steps.len() - current - 1) as u64;
        Some(avg.saturating_sub(elapsed) + avg * rest)
    }
}

/// What the daemon learns from the pane itself, left out while unknown.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    /// Whether the agent's hooks reach the daemon (Claude Code): `unknown`
    /// before any evidence, `active` once a hook of the session arrived,
    /// `missing` when the session runs turns without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<crate::canary::HooksStatus>,
    /// The permission mode: Claude Code's (hooks, status line), Codex's
    /// approval policy and sandbox (mapped, see `docs/design.md`, "Facts from
    /// structured channels") or OpenCode's `plan` agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<crate::mode::PermissionMode>,
    /// How many prompts wait in the agent's queue (Codex `thread/queue/*`,
    /// OpenCode's inbox); left out when none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue_size: Option<u32>,
    /// The reasoning effort (Codex `effort`, the OpenCode model variant).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// OpenCode's selected agent (`build`, `plan`, ...).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_name: Option<String>,
    /// Token counts and cost of the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<crate::facts::TokenInfo>,
    /// A usage limit Claude reported (`StopFailure` with `rate_limit`) that no later turn has
    /// ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_hit: Option<LimitInfo>,
    /// The user pinned the conversation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    /// Its place in the order the user gave the conversations, smallest first; without one it is
    /// sorted by time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<i64>,
    /// The title is a name the user gave, not the agent's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub renamed: bool,
    /// What the conversation is about, as its agent said (`tmux-harness topic`). It is the
    /// title too, unless the user named the conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic: Option<String>,
    /// The tool call that runs right now, while the agent works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Step>,
    /// How the last answer ends, once the turn is over and when `last_snippet` does not say all
    /// of it already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_words: Option<String>,
    /// It is being moved to another host, and takes nothing meanwhile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving: Option<Moving>,
    /// It was started aside (`quick`), and closes by itself some time after it is finished.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quick: bool,
}

/// The step a move to another host is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MovePhase {
    /// Until the agent has finished its turn; it can still be answered.
    Waiting,
    Copying,
    /// The project, on the other host.
    Cloning,
    Starting,
    /// The agent on the other host asks something before it goes on.
    Asking,
    Closing,
}

/// How far the move of a conversation to another host is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Moving {
    /// The other host, as the user calls it.
    pub to: String,
    pub phase: MovePhase,
    /// Packed up and sent so far, uncompressed.
    #[serde(default)]
    pub bytes: u64,
    /// Of so many; known once the copy begins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Bytes a second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<u64>,
    /// The session over there, once there is one: where to answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arrived: Option<String>,
}

impl Moving {
    pub fn new(to: &str, phase: MovePhase) -> Self {
        Self {
            to: to.to_string(),
            phase,
            bytes: 0,
            total: None,
            rate: None,
            arrived: None,
        }
    }
}

/// A running tool call, with the name and summary its chat item has.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step {
    pub name: String,
    pub summary: String,
    /// Unix milliseconds, when the agent records it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
}

/// A usage limit Claude hit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LimitInfo {
    /// Unix seconds the hook reported it.
    pub since: u64,
    /// Claude's own words (`error_details`), when it sent some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// `stale` or `disabled` when a `quota_auto_resume_*` notification said Claude will not
    /// resume by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_resume: Option<String>,
    /// When the window resets (Unix seconds), from the status line's `rate_limits`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<u64>,
}

/// An approval or choice dialog read from the pane: Claude's "Do you want to
/// proceed?" with its numbered options. Answered with the response action
/// `option:N`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dialog {
    /// Names this very request. A client sends it back as `dialogId` with the
    /// answer, which is refused (409) when another dialog is open by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// What the dialog is about ("Bash command", "Edit file"), when it has a heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub question: String,
    /// The command or diff the question is about, one entry per line.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detail: Vec<String>,
    pub options: Vec<DialogOption>,
    /// Which known dialog this is, when the screen rules know it:
    /// `trust-folder`, `resume-choice`, `effort-change`, `usage-limit` or
    /// `usage-limit-wait`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// False for a chooser whose options carry no digit: the daemon moves the
    /// cursor to the option (`option:N` counts from 1) and presses Enter.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub numbered: bool,
    /// The questions of an `AskUserQuestion` request, all of them, so a client
    /// can show them at once and answer with `{"action":"answers"}`. The flat
    /// fields above describe the first question (older clients).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<DialogQuestion>,
    /// What the agent warns about: Claude could not read the command safely,
    /// or could not rule something out. Only the screen says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

fn is_true(b: &bool) -> bool {
    *b
}

impl Dialog {
    /// The key of the option that trusts the folder, when that is what is
    /// asked. By its words: some have it first, some have "No" under the cursor.
    pub fn trusting(&self) -> Option<&str> {
        if self.kind.as_deref() != Some("trust-folder") {
            return None;
        }
        let trusts = |label: &str| {
            let label = label.to_lowercase();
            label.starts_with("yes") || label.starts_with("trust and")
        };
        let mut found = self.options.iter().filter(|o| trusts(&o.label));
        let one = found.next()?;
        found.next().is_none().then_some(one.key.as_str())
    }

    /// Names a dialog that has no id of its own (one read from the screen) by
    /// its content. The cursor's position is not part of it.
    pub fn with_content_id(mut self) -> Self {
        use std::hash::{Hash, Hasher};
        if self.id.is_none() {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            // The title and the first lines may be cut off by a shorter capture
            let tail = self.detail.len().saturating_sub(8);
            (&self.question, &self.detail[tail..]).hash(&mut h);
            for o in &self.options {
                (&o.key, &o.label).hash(&mut h);
            }
            self.id = Some(format!("screen-{:016x}", h.finish()));
        }
        self
    }
}

impl Default for Dialog {
    fn default() -> Self {
        Self {
            id: None,
            title: None,
            question: String::new(),
            detail: Vec::new(),
            options: Vec::new(),
            kind: None,
            numbered: true,
            questions: Vec::new(),
            warning: None,
        }
    }
}

/// One question of an `AskUserQuestion` request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogQuestion {
    /// The short chip heading ("Color").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub header: Option<String>,
    pub question: String,
    /// Several options may be chosen.
    pub multi_select: bool,
    pub options: Vec<QuestionOption>,
}

/// An option of a [`DialogQuestion`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionOption {
    /// What an answer names the option by: its number from 1, as text.
    pub key: String,
    /// The label without Claude's "(Recommended)" suffix.
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Claude marked the option with "(Recommended)".
    #[serde(default, skip_serializing_if = "is_false")]
    pub recommended: bool,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogOption {
    /// The digit that selects the option.
    pub key: String,
    pub label: String,
    /// The option the cursor is on.
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageRef {
    pub id: String,
    pub url: String,
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ChatItem {
    User {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        text: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageRef>,
        /// The `[Image #N]` chips of `text` and the images they stand for.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        chips: Vec<ImageChip>,
    },
    Assistant {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        markdown: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageRef>,
    },
    Thinking {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        text: String,
    },
    ToolCall {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        name: String,
        summary: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        input: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        status: ToolStatus,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageRef>,
        #[serde(default, rename = "inputTruncated", skip_serializing_if = "is_false")]
        input_truncated: bool,
        #[serde(default, rename = "outputTruncated", skip_serializing_if = "is_false")]
        output_truncated: bool,
    },
    Diff {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        path: String,
        diff: String,
        status: ToolStatus,
        #[serde(default, rename = "diffTruncated", skip_serializing_if = "is_false")]
        diff_truncated: bool,
        /// Lines, of the whole change: `diff` may be cut.
        #[serde(default, skip_serializing_if = "is_zero")]
        added: usize,
        #[serde(default, skip_serializing_if = "is_zero")]
        removed: usize,
    },
    System {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        text: String,
        /// For a background task's notice: `ok`, `stopped` or `failed`, so the app can colour it;
        /// `compacted` marks the notice of a conversation compaction (a divider in the app).
        /// `peer`: a message from another session, `Message from NAME: TEXT`; `notice`: something the
        /// agent's program tells the user.
        /// For an agent's API or provider error: `error` (final) or `retrying` (the agent tries
        /// again), with `text` the error text as the agent recorded it.
        #[serde(skip_serializing_if = "Option::is_none")]
        status: Option<String>,
        /// Of an error: the agent's own classification, as a snake_case word (Claude's `error`
        /// field such as `server_error` or `rate_limit`, Codex's `codexErrorInfo` such as
        /// `usage_limit_exceeded`, OpenCode's error `type` such as `provider.internal`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<String>,
        /// Of an error: the HTTP status of the provider's answer, when the agent recorded one.
        #[serde(
            default,
            rename = "httpStatus",
            skip_serializing_if = "Option::is_none"
        )]
        http_status: Option<u16>,
    },
    /// A shell command the user ran themselves (Claude Code's `!` prompts):
    /// the command, and its output once it arrives.
    Shell {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        timestamp: Option<String>,
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        status: ToolStatus,
        #[serde(default, rename = "outputTruncated", skip_serializing_if = "is_false")]
        output_truncated: bool,
    },
}

/// Truncate `s` to at most `max_chars` characters, appending `"…"` if shortened.
/// Returns `true` if `s` was truncated.
fn truncate_preview(s: &mut String, max_chars: usize) -> bool {
    if s.chars().count() <= max_chars {
        return false;
    }
    if max_chars == 0 {
        s.clear();
        return true;
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    *s = out;
    true
}

impl ChatItem {
    pub fn id(&self) -> &str {
        match self {
            Self::User { id, .. }
            | Self::Assistant { id, .. }
            | Self::Thinking { id, .. }
            | Self::ToolCall { id, .. }
            | Self::Diff { id, .. }
            | Self::System { id, .. }
            | Self::Shell { id, .. } => id,
        }
    }

    /// Shrink large tool/diff/shell bodies to at most `max_chars` characters
    /// (with `0` clearing the body to `None` / empty) and mark the corresponding
    /// `*_truncated` flag so the client knows it can fetch the full item via
    /// `GET /v1/sessions/{id}/items/{itemId}`.
    pub fn compact(&mut self, max_chars: usize) {
        match self {
            Self::ToolCall {
                input,
                output,
                input_truncated,
                output_truncated,
                ..
            } => {
                if let Some(s) = input {
                    if max_chars == 0 {
                        if !s.is_empty() {
                            *input = None;
                            *input_truncated = true;
                        }
                    } else if truncate_preview(s, max_chars) {
                        *input_truncated = true;
                    }
                }
                if let Some(s) = output {
                    if max_chars == 0 {
                        if !s.is_empty() {
                            *output = None;
                            *output_truncated = true;
                        }
                    } else if truncate_preview(s, max_chars) {
                        *output_truncated = true;
                    }
                }
            }
            Self::Diff {
                diff,
                diff_truncated,
                ..
            } => {
                if truncate_preview(diff, max_chars) {
                    *diff_truncated = true;
                }
            }
            Self::Shell {
                output,
                output_truncated,
                ..
            } => {
                if let Some(s) = output {
                    if max_chars == 0 {
                        if !s.is_empty() {
                            *output = None;
                            *output_truncated = true;
                        }
                    } else if truncate_preview(s, max_chars) {
                        *output_truncated = true;
                    }
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    Running,
    Ok,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PassFailures {
    pub total: u64,
    pub consecutive: u64,
}

/// Goes up only when an older client would misread an answer or do harm. What it
/// can ignore (a field, an endpoint, an event) is a capability at most: see
/// "Versions" in `docs/design.md`.
pub const PROTOCOL: u32 = 1;
/// What a client may ask before it relies on it. A name is never reused.
pub const CAPABILITIES: &[&str] = &[
    "operations",
    "status",
    "history",
    "etag",
    "compact-items",
    "item-deltas",
    "session-deltas",
    "ws-deflate",
    "branch",
    "label",
    "topic",
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub ok: bool,
    pub protocol: u32,
    pub capabilities: &'static [&'static str],
    /// Seconds since the registry last completed work; absent during startup.
    pub registry_age_seconds: Option<u64>,
    /// How tmux answered last: `ok`, `none` (no server) or `stale` (no answer;
    /// the sessions are the last known ones). Absent during startup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmux: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_workers: Vec<&'static str>,
    /// How often each background worker was started again after it ended.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub worker_restarts: std::collections::BTreeMap<&'static str, u64>,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub pass_failures: std::collections::BTreeMap<&'static str, PassFailures>,
    pub host: String,
    pub version: &'static str,
    /// The source revision of the build, when it knows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<&'static str>,
    /// Methods the Codex app-server sent that this daemon does not know: it is behind Codex.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unknown_codex_methods: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionsResponse {
    pub host: String,
    pub sessions: Vec<SessionInfo>,
}

/// An `[Image #N]` chip of a prompt and the image it stands for, when the daemon knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageChip {
    /// The chip as it reads in the text, for instance `[Image #7]`.
    pub marker: String,
    /// The id of the image (`/v1/images/{id}`); `None` for an image only the agent holds.
    pub image: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingAttachment {
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagesResponse {
    pub session: SessionInfo,
    pub items: Vec<ChatItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<usize>,
    pub total: usize,
    pub byte_offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_attachments: Vec<PendingAttachment>,
    /// The `[Image #N]` chips of `pending_prompt`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_chips: Vec<ImageChip>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub images: Vec<String>,
    #[serde(default = "default_true")]
    pub submit: bool,
    #[serde(default)]
    pub clear_first: bool,
    /// The draft the client showed and replaces (see `SendOptions::replaces`).
    #[serde(default)]
    pub replaces: Option<String>,
    /// Erase whatever draft is in the composer (see `SendOptions::force`).
    #[serde(default)]
    pub force: bool,
    /// Refuse with `not_ready` while the agent still starts (see `SendOptions::when_ready`).
    #[serde(default)]
    pub when_ready: bool,
    /// Into the turn that runs, not after it (see "Sending now" in `docs/design.md`).
    #[serde(default)]
    pub now: bool,
    /// The client's id of this prompt: with the same id it is sent only once.
    #[serde(default)]
    pub operation_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondRequest {
    pub action: String,
    #[serde(default)]
    pub text: Option<String>,
    /// For `action: "answers"`: the answer to each question.
    #[serde(default)]
    pub answers: Option<Vec<QuestionAnswer>>,
    /// The `id` of the dialog the user saw. Without it (older clients) the
    /// answer goes to whatever dialog is open.
    #[serde(default, rename = "dialogId")]
    pub dialog_id: Option<String>,
}

/// The answer to one question of an `AskUserQuestion` request: the chosen
/// option keys (several for a multi-select question) or free text ("Other",
/// which may carry image paths).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuestionAnswer {
    /// The question's index in the dialog's `questions`.
    pub question: usize,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub text: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateSessionRequest {
    pub agent: AgentKind,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub tmux_session: Option<String>,
    #[serde(default)]
    pub window_name: Option<String>,
    /// The id of a configured agent (`GET /v1/agents`): it supplies the
    /// command when `command` is empty and the look of the new session.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// The model to start with (`--model`); the agent's default when empty.
    #[serde(default)]
    pub model: Option<String>,
    /// The client's own id of this start: a repeated one starts nothing (see
    /// "Sending twice" in `docs/design.md`).
    #[serde(default)]
    pub operation_id: Option<String>,
    /// Start it aside: in a scratch folder and the tmux session of the quick chats, whatever
    /// `cwd`, `tmux_session` and `window_name` say.
    #[serde(default)]
    pub quick: bool,
    /// What the agent is asked first. It gets this when it starts, so nothing waits for it.
    #[serde(default)]
    pub prompt: Option<String>,
}

impl CreateSessionRequest {
    /// With everything left to the defaults.
    pub fn of(agent: AgentKind) -> Self {
        Self {
            agent,
            command: None,
            cwd: None,
            tmux_session: None,
            window_name: None,
            agent_id: None,
            model: None,
            operation_id: None,
            quick: false,
            prompt: None,
        }
    }
}

/// `POST /v1/windows/new`: a window with the user's shell.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CreateWindowRequest {
    pub cwd: Option<String>,
    /// A pane of the tmux session that gets the window, e.g. the one a
    /// terminal shows; without it, `tmux_session` or tmux's own choice.
    pub pane: Option<String>,
    pub tmux_session: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowInfo {
    pub tmux_session: String,
    pub window_id: String,
    pub pane_id: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadResponse {
    pub id: String,
    pub path: String,
    pub url: String,
    pub mime_type: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirEntryInfo {
    pub name: String,
    pub path: String,
    pub is_git_repo: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DirsResponse {
    pub current: String,
    pub display_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    pub entries: Vec<DirEntryInfo>,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secondary_percent: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reset: Option<String>,
    /// Weekly usage in percent, when the source says which window is the
    /// weekly one (`secondaryPercent` is not always the week's).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_percent: Option<f64>,
    /// When the weekly window resets, ISO 8601 UTC, when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weekly_reset_at: Option<String>,
    /// Weekly usage minus the share of the week that has passed, in
    /// percentage points; `null` when it cannot be told reliably.
    pub pace: Option<f64>,
    /// Where `pace` comes from: `builtin` or `homeassistant`; `null` with no
    /// pace.
    pub pace_source: Option<&'static str>,
    /// The weekly reset as epoch seconds: the input of `pace`, not sent.
    #[serde(skip)]
    pub weekly_reset_epoch: Option<i64>,
    /// The saved resets of its limits, when the agent's server tells of any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets: Option<crate::resets::Resets>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageResponse {
    pub usage: Vec<AgentUsage>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(look: AgentLook) -> SessionInfo {
        SessionInfo {
            id: "claude:s".into(),
            agent: AgentKind::Claude,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%1".into(),
            cwd: "/x".into(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: String::new(),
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
        }
    }

    #[test]
    fn the_look_is_flat_and_only_serialized_when_known() {
        let json = serde_json::to_value(session(AgentLook::default())).unwrap();
        for key in ["agentId", "label", "icon", "color"] {
            assert!(json.get(key).is_none(), "{key} serialized while unknown");
        }

        let look = AgentLook {
            agent_id: Some("claude-work".into()),
            label: Some("Claude Work".into()),
            icon: None,
            color: Some("#af87ff".into()),
        };
        let json = serde_json::to_value(session(look.clone())).unwrap();
        assert_eq!(json["agentId"], "claude-work");
        assert_eq!(json["label"], "Claude Work");
        assert_eq!(json["color"], "#af87ff");
        assert!(json.get("icon").is_none());
        assert_eq!(json["agent"], "claude");

        // and back, also from the JSON of an older daemon without the fields
        let back: SessionInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back.look, look);
        let old = r#"{"id":"i","agent":"codex","tmuxSession":"m","windowId":"@1","windowIndex":2,"windowName":"w","paneId":"%1","cwd":"/x","transcriptPath":""}"#;
        let old: SessionInfo = serde_json::from_str(old).unwrap();
        assert_eq!(old.look, AgentLook::default());
    }

    #[test]
    fn panels_are_camel_case_and_left_out_when_empty() {
        let mut s = session(AgentLook::default());
        assert!(serde_json::to_value(&s).unwrap().get("panels").is_none());
        s.panels = vec![
            Panel {
                pane_id: "%31".into(),
                title: "gradle tests+build".into(),
                running: true,
                exit_status: None,
                kind: PanelKind::Log,
                src: None,
                progress: None,
            },
            Panel {
                pane_id: "%32".into(),
                title: "x".into(),
                running: false,
                exit_status: Some(1),
                kind: PanelKind::Diff,
                src: Some("/s/x.diff".into()),
                progress: None,
            },
        ];
        let json = serde_json::to_value(&s).unwrap();
        assert_eq!(
            json["panels"],
            serde_json::json!([
                {"paneId":"%31","title":"gradle tests+build","running":true,"exitStatus":null,"kind":"log"},
                {"paneId":"%32","title":"x","running":false,"exitStatus":1,"kind":"diff","src":"/s/x.diff"}
            ])
        );
        let back: SessionInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back.panels, s.panels);
    }

    #[test]
    fn progress_steps_and_time_left() {
        let labels: Vec<String> = ["a", "b", "c", "d"].map(String::from).to_vec();
        let mut p = PanelProgress::new(&labels, 100);
        assert_eq!(p.current, Some(0));
        assert_eq!(p.eta_secs(100), None);
        p.next(110);
        assert_eq!((p.finished(), p.current), (1, Some(1)));
        // Average 10 s per finished step: 2 steps after the running one (4 s in)
        assert_eq!(p.eta_secs(114), Some(6 + 20));
        p.set(3, 120);
        assert_eq!(p.finished(), 3);
        p.next(125);
        assert_eq!((p.finished(), p.current), (4, None));
        // Going back makes later steps pending again
        p.set(1, 130);
        assert_eq!((p.finished(), p.current), (1, Some(1)));
        assert_eq!(p.steps[2].started_at, None);
    }

    #[test]
    fn compact_truncates_tool_diff_and_shell_bodies_and_marks_flags() {
        let mut tool = ChatItem::ToolCall {
            id: "t1".into(),
            timestamp: None,
            name: "Bash".into(),
            summary: "ls".into(),
            input: Some("short".into()),
            output: Some("a".repeat(500)),
            status: ToolStatus::Ok,
            images: Vec::new(),
            input_truncated: false,
            output_truncated: false,
        };
        // Untruncated flags are omitted from JSON
        let raw = serde_json::to_value(&tool).unwrap();
        assert!(raw.get("inputTruncated").is_none());
        assert!(raw.get("outputTruncated").is_none());

        tool.compact(10);
        let compact = serde_json::to_value(&tool).unwrap();
        assert_eq!(compact["input"], "short");
        assert!(compact.get("inputTruncated").is_none());
        assert_eq!(compact["output"], format!("{}…", "a".repeat(10)));
        assert_eq!(compact["outputTruncated"], true);

        // max_chars = 0 drops the body and marks truncated
        tool.compact(0);
        let zero = serde_json::to_value(&tool).unwrap();
        assert!(zero.get("input").is_none());
        assert_eq!(zero["inputTruncated"], true);
        assert!(zero.get("output").is_none());
        assert_eq!(zero["outputTruncated"], true);

        let mut diff = ChatItem::Diff {
            id: "d1".into(),
            timestamp: None,
            path: "a.rs".into(),
            diff: "+".repeat(300),
            status: ToolStatus::Ok,
            diff_truncated: false,
            added: 1,
            removed: 0,
        };
        diff.compact(20);
        let dj = serde_json::to_value(&diff).unwrap();
        assert_eq!(dj["diff"], format!("{}…", "+".repeat(20)));
        assert_eq!(dj["diffTruncated"], true);

        let mut shell = ChatItem::Shell {
            id: "sh1".into(),
            timestamp: None,
            command: "echo hi".into(),
            output: Some("x".repeat(100)),
            status: ToolStatus::Ok,
            output_truncated: false,
        };
        shell.compact(15);
        let sj = serde_json::to_value(&shell).unwrap();
        assert_eq!(sj["output"], format!("{}…", "x".repeat(15)));
        assert_eq!(sj["outputTruncated"], true);
    }
}
