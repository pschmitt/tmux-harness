//! Facts the agents' structured channels report about a session, in one
//! agent-neutral shape, and the pure parsers that read them.
//!
//! The Codex app-server and OpenCode's server tell the daemon what a screen
//! would otherwise have to: how many prompts wait in the queue, the
//! permission mode (Codex: approval policy and sandbox; OpenCode: the
//! selected agent), the model and effort, token counts, rate limits and the
//! background commands. Each source folds its events into an [`AgentFacts`]
//! per pane; the daemon's hub applies it to the session (see
//! [`AgentFacts::apply`]), so the wire stays the same whichever agent the
//! fact came from.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::activity::{Task, TaskKind};
use crate::mode::PermissionMode;
use crate::model::{AgentUsage, LimitInfo, Live, SessionInfo};
use crate::pace;

/// Token counts of a session, as the agent reports them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenInfo {
    /// Tokens used by the whole session (Codex: input and output, cached
    /// input included; OpenCode: input, output, reasoning and cache).
    /// Left out (0) when the agent does not say (Claude's status line carries none).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total: u64,
    /// What the last model call put into the context window (Codex only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u64>,
    /// The size of the model's context window, when the agent says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u64>,
    /// The share of the context window in use, 0 to 100: what the agent says (Claude's status
    /// line), else `context` over `window`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_percent: Option<u32>,
    /// What the session cost so far in US dollars (Claude's status line, OpenCode's server;
    /// Codex reports none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

impl TokenInfo {
    /// The share of the window in use: the agent's own figure, else computed.
    pub fn percent(&self) -> Option<u32> {
        self.context_percent.or_else(|| {
            let (c, w) = (self.context?, self.window.filter(|w| *w > 0)?);
            Some((c as f64 * 100.0 / w as f64).round().min(100.0) as u32)
        })
    }
}

/// What one pane's structured source knows. `None` and empty mean "the source
/// does not say", never "off": the session keeps what the transcript or the
/// screen told.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AgentFacts {
    /// Prompts waiting in the agent's queue; `Some(0)` once the source
    /// confirmed that there are none.
    pub queue: Option<u32>,
    /// What they say, oldest first (see [`queue_texts`]).
    pub queued: Vec<String>,
    /// The ids of `queued`, in its order, where the agent can send one of them by itself;
    /// `None` for one that goes into the running turn anyway.
    pub queued_ids: Vec<Option<String>>,
    /// The same where one can be taken back out of the queue to edit it; `None` for one with more
    /// than text, which would be lost.
    pub take_ids: Vec<Option<String>>,
    pub permission_mode: Option<PermissionMode>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// OpenCode's selected agent.
    pub agent_name: Option<String>,
    pub tokens: Option<TokenInfo>,
    /// Background commands the agent holds (Codex background terminals,
    /// OpenCode shells).
    pub tasks: Vec<Task>,
    /// A foreground command can be moved to the background (OpenCode).
    pub can_background: bool,
    /// Conversation title reported by a structured source (e.g. Codex
    /// app-server `thread/name/updated`).
    pub title: Option<String>,
}

impl AgentFacts {
    /// Whether the source said anything yet.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Lays the `live` facts over `live`: the one place a source's mode, queue, effort, agent
    /// and token numbers reach the wire, for every agent.
    pub fn apply_live(&self, live: &mut Live) {
        if self.permission_mode.is_some() {
            live.permission_mode = self.permission_mode;
        }
        if let Some(queue) = self.queue {
            live.queue_size = (queue > 0).then_some(queue);
        }
        if self.effort.is_some() {
            live.effort = self.effort.clone();
        }
        if self.agent_name.is_some() {
            live.agent_name = self.agent_name.clone();
        }
        if let Some(tokens) = &self.tokens {
            let mut t = tokens.clone();
            t.context_percent = t.percent();
            live.tokens = Some(t);
        }
    }

    /// Lays the facts over `session`: what the source reports wins over what
    /// the transcript summary or the pane scan derived.
    pub fn apply(&self, session: &mut SessionInfo) {
        if let Some(model) = &self.model {
            session.model = Some(model.clone());
        }
        if let Some(title) = &self.title {
            session.title = Some(title.clone());
        }
        self.apply_live(&mut session.live);
        for task in &self.tasks {
            if !session.tasks.iter().any(|t| t.id == task.id) {
                session.tasks.push(task.clone());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Codex: settings

/// The settings of a Codex thread that the daemon shows, read from whichever
/// message carries them: the app-server's `ThreadSettings`
/// (`thread/settings/updated`), the `thread/resume` response, a rollout's
/// `turn_context` or the `thread_settings_applied` event (both snake_case,
/// the rollout's sandbox types kebab-case). Names are normalised (lower case,
/// no `-` or `_`) so every spelling compares equal.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexSettings {
    pub model: Option<String>,
    pub effort: Option<String>,
    /// `never`, `onrequest`, `untrusted`, `onfailure` or `granular`.
    pub approval: Option<String>,
    /// `dangerfullaccess`, `readonly`, `workspacewrite` or `externalsandbox`.
    pub sandbox: Option<String>,
    /// `plan` or `default`.
    pub collaboration: Option<String>,
}

fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn first<'a>(v: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| v.get(k)).filter(|x| !x.is_null())
}

fn text_of(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_string)
}

impl CodexSettings {
    pub fn from_value(v: &Value) -> Self {
        let approval = first(v, &["approvalPolicy", "approval_policy"]).and_then(|a| {
            match a {
                Value::String(s) => Some(norm(s)),
                // `{"granular": {...}}`
                Value::Object(_) => Some("granular".to_string()),
                _ => None,
            }
        });
        let sandbox = first(v, &["sandboxPolicy", "sandbox", "sandbox_policy"])
            .and_then(|s| s.get("type").or(Some(s)).and_then(Value::as_str).map(norm))
            .or_else(|| {
                // The rollout names no sandbox when permissions are off
                (v.pointer("/permission_profile/type")
                    .and_then(Value::as_str)
                    == Some("disabled")
                    || v.pointer("/permissionProfile/type").and_then(Value::as_str)
                        == Some("disabled"))
                .then(|| "dangerfullaccess".to_string())
            });
        Self {
            model: first(v, &["model"]).and_then(text_of),
            effort: first(v, &["effort", "reasoningEffort", "reasoning_effort"]).and_then(text_of),
            approval,
            sandbox,
            collaboration: first(v, &["collaborationMode", "collaboration_mode"])
                .and_then(|c| c.get("mode"))
                .and_then(Value::as_str)
                .map(norm),
        }
    }

    /// Takes over what `other` says.
    pub fn merge(&mut self, other: Self) {
        fn set<T>(slot: &mut Option<T>, new: Option<T>) {
            if new.is_some() {
                *slot = new;
            }
        }
        set(&mut self.model, other.model);
        set(&mut self.effort, other.effort);
        set(&mut self.approval, other.approval);
        set(&mut self.sandbox, other.sandbox);
        set(&mut self.collaboration, other.collaboration);
    }

    /// Codex has no Shift-Tab mode; the mode is what the approval policy and
    /// the sandbox amount to, in the words of Claude's modes that the app
    /// shows:
    ///
    /// | Codex | mode |
    /// | --- | --- |
    /// | collaboration mode `plan` | `plan` |
    /// | no sandbox, never asks | `bypassPermissions` |
    /// | read-only sandbox, or asks for everything (`untrusted`), or no sandbox but asks | `default` |
    /// | workspace-write sandbox | `acceptEdits` |
    ///
    /// `None` when the sandbox is not known (a partial update, an older
    /// server).
    pub fn permission_mode(&self) -> Option<PermissionMode> {
        if self.collaboration.as_deref() == Some("plan") {
            return Some(PermissionMode::Plan);
        }
        let approval = self.approval.as_deref();
        match self.sandbox.as_deref()? {
            "dangerfullaccess" if approval == Some("never") => {
                Some(PermissionMode::BypassPermissions)
            }
            "dangerfullaccess" | "readonly" => Some(PermissionMode::Default),
            "workspacewrite" if approval == Some("untrusted") => Some(PermissionMode::Default),
            "workspacewrite" => Some(PermissionMode::AcceptEdits),
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

// ---------------------------------------------------------------------------
// Codex: tokens, rate limits, queue and background terminals

/// The token counts of a `ThreadTokenUsage` (`thread/tokenUsage/updated`:
/// `total`, `last`, `modelContextWindow`) or of a rollout's `token_count`
/// `info` (`total_token_usage`, `last_token_usage`, `model_context_window`).
pub fn codex_tokens(v: &Value) -> Option<TokenInfo> {
    let total = first(v, &["total", "total_token_usage"])?;
    let count = |o: &Value| first(o, &["totalTokens", "total_tokens"]).and_then(Value::as_u64);
    Some(TokenInfo {
        total: count(total)?,
        context: first(v, &["last", "last_token_usage"]).and_then(count),
        window: first(v, &["modelContextWindow", "model_context_window"])
            .and_then(Value::as_u64)
            .filter(|w| *w > 0),
        context_percent: None,
        cost: None,
    })
}

/// Merges a sparse `account/rateLimits/updated` snapshot into the last
/// complete one: a window that the update carries replaces the old, the rest
/// stays. Only the `codex` bucket counts (per-model limits have other ids).
/// Returns false when the update is for another bucket.
pub fn merge_rate_limits(base: &mut Value, update: &Value) -> bool {
    let id = update.get("limitId").and_then(Value::as_str);
    if id.is_some_and(|id| id != "codex") {
        return false;
    }
    if !base.is_object() {
        *base = Value::Object(Default::default());
    }
    let (Some(base_map), Some(update_map)) = (base.as_object_mut(), update.as_object()) else {
        return false;
    };
    for (k, v) in update_map {
        if !v.is_null() {
            base_map.insert(k.clone(), v.clone());
        }
    }
    true
}

/// One window of a rate-limit snapshot: percent used, length in minutes,
/// reset as epoch seconds.
fn window(w: Option<&Value>) -> Option<(f64, Option<i64>, Option<i64>)> {
    let w = w?;
    let used = first(w, &["usedPercent", "used_percent"])?.as_f64()?;
    let minutes = first(w, &["windowDurationMins", "window_minutes"]).and_then(Value::as_i64);
    let resets = first(w, &["resetsAt", "resets_at"])
        .and_then(Value::as_i64)
        // Milliseconds are not expected, but are not a date in year 50000 either
        .map(|r| if r > 100_000_000_000 { r / 1000 } else { r });
    Some((used, minutes, resets))
}

/// `3:41 PM`, local time; `None` without the zone offset.
fn clock(epoch: i64, offset: Option<i64>) -> Option<String> {
    let secs = (epoch + offset?).rem_euclid(86_400);
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    let (h12, ampm) = match h {
        0 => (12, "AM"),
        1..=11 => (h, "AM"),
        12 => (12, "PM"),
        _ => (h - 12, "PM"),
    };
    Some(format!("{h12}:{m:02} {ampm}"))
}

/// The usage meters of a Codex rate-limit snapshot (`RateLimitSnapshot`, or a
/// rollout's `rate_limits`): the first window is the 5 h one, and the window
/// of 10080 minutes (the second one when the length is not given) is the
/// week. `offset` is the local UTC offset, for the clock time of the reset.
pub fn codex_usage(snapshot: &Value, offset: Option<i64>) -> Option<AgentUsage> {
    let primary = window(snapshot.get("primary"));
    let secondary = window(snapshot.get("secondary"));
    if primary.is_none() && secondary.is_none() {
        return None;
    }
    let week = pace::WEEK_SECS / 60;
    let weekly = match (primary, secondary) {
        (Some(p), _) if p.1 == Some(week) => Some(p),
        (_, Some(s)) if s.1.is_none_or(|m| m == week) => Some(s),
        _ => None,
    };
    let percent = |w: Option<(f64, Option<i64>, Option<i64>)>| {
        w.map(|w| w.0.round().clamp(0.0, 100.0) as u32)
    };
    Some(AgentUsage {
        agent_id: "codex".into(),
        primary_percent: percent(primary),
        secondary_percent: percent(secondary),
        reset: primary.and_then(|p| p.2).and_then(|r| clock(r, offset)),
        weekly_percent: weekly.map(|w| pace::round1(w.0.clamp(0.0, 100.0))),
        weekly_reset_epoch: weekly.and_then(|w| w.2),
        ..AgentUsage::default()
    })
}

/// The usage limit a Codex rate-limit snapshot says is reached: a window at 100 % (the fuller
/// one, the 5 h window first). `since` is `now`, the moment the snapshot said so; the reset is
/// the window's. `None` while both windows have room.
pub fn codex_limit(snapshot: &Value, now: u64) -> Option<LimitInfo> {
    let full = ["primary", "secondary"]
        .into_iter()
        .filter_map(|k| window(snapshot.get(k)))
        .find(|w| w.0 >= 100.0)?;
    Some(LimitInfo {
        since: now,
        detail: None,
        auto_resume: None,
        resets_at: full.2.and_then(|r| u64::try_from(r).ok()),
    })
}

/// The number of queued prompts of a `thread/queue/list` result.
pub fn codex_queue_len(result: &Value) -> u32 {
    result
        .get("data")
        .and_then(Value::as_array)
        .map_or(0, |a| a.len() as u32)
}

/// The texts of the queued prompts of a `thread/queue/list` result; one without text (an
/// image alone) is empty.
pub fn codex_queue_texts(result: &Value) -> Vec<String> {
    let text = |submission: &Value| {
        let parts = submission.get("input").and_then(Value::as_array);
        let texts = parts.into_iter().flatten();
        let texts = texts.filter_map(|i| i.get("text").and_then(Value::as_str));
        texts.collect::<Vec<_>>().join("\n")
    };
    let data = result.get("data").and_then(Value::as_array);
    queue_texts(data.into_iter().flatten().map(text))
}

/// The ids of a `thread/queue/list` result and what each holds, in its order.
pub fn codex_queue_items(result: &Value) -> Vec<(String, Value)> {
    let data = result.get("data").and_then(Value::as_array);
    data.into_iter()
        .flatten()
        .filter_map(|s| Some((s.get("id")?.as_str()?.to_string(), s.get("input")?.clone())))
        .collect()
}

/// The text of a queued submission; an image in a file as its path, which is how a prompt names
/// one. `None` for one that holds something else.
pub fn codex_input_text(input: &Value) -> Option<String> {
    let parts: Option<Vec<&str>> = input
        .as_array()?
        .iter()
        .map(|part| match part.get("type")?.as_str()? {
            "text" => part.get("text")?.as_str(),
            "localImage" => part.get("path")?.as_str(),
            _ => None,
        })
        .collect();
    parts.filter(|p| !p.is_empty()).map(|p| p.join("\n"))
}

/// How many queued prompts clients get.
pub const PROMPTS: usize = 20;

/// Queued prompts as clients get them: the first ones, none longer than a screen or two.
pub fn queue_texts(prompts: impl Iterator<Item = String>) -> Vec<String> {
    const LENGTH: usize = 4000;
    prompts
        .take(PROMPTS)
        .map(|p| match p.char_indices().nth(LENGTH) {
            Some((end, _)) => format!("{}\u{2026}", &p[..end]),
            None => p,
        })
        .collect()
}

/// A line of at most `max` characters.
fn clip(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut.push('\u{2026}');
    cut
}

/// The running background terminals of a `thread/backgroundTerminals/list`
/// result as tasks. `seen` remembers when a terminal first showed (the
/// protocol gives no start time) and forgets the ones that are gone.
pub fn codex_terminals(result: &Value, seen: &mut HashMap<String, u64>, now_ms: u64) -> Vec<Task> {
    let list = result.get("data").and_then(Value::as_array);
    let mut tasks = Vec::new();
    for t in list.into_iter().flatten() {
        let Some(id) = t.get("processId").and_then(Value::as_str) else {
            continue;
        };
        let started_at = *seen.entry(id.to_string()).or_insert(now_ms);
        let command = t.get("command").and_then(Value::as_str);
        tasks.push(Task::running(
            id,
            TaskKind::Shell,
            clip(command.unwrap_or_default(), 120),
            started_at,
        ));
    }
    seen.retain(|id, _| tasks.iter().any(|t| t.id == *id));
    tasks
}

// ---------------------------------------------------------------------------
// OpenCode

/// The tokens of a `TokenUsage.Info` (`input`, `output`, `reasoning`,
/// `cache.read`, `cache.write`) and the cost of `session.usage.updated`:
/// the session's totals, not one model call.
pub fn opencode_tokens(tokens: &Value, cost: Option<f64>) -> Option<TokenInfo> {
    let n = |p: &str| tokens.pointer(p).and_then(Value::as_u64);
    let total = n("/input")?
        + n("/output")?
        + n("/reasoning").unwrap_or(0)
        + n("/cache/read").unwrap_or(0)
        + n("/cache/write").unwrap_or(0);
    Some(TokenInfo {
        total,
        context: None,
        window: None,
        context_percent: None,
        cost: cost.filter(|c| c.is_finite()),
    })
}

/// The OpenCode Go allowance of `GET /api/experimental/usage/limits`
/// (`UsageLimits.Info`: `go.rolling`, `go.weekly`, `go.monthly`, each with
/// `percent`, `limited` and `resetsAt` in milliseconds). `None` when the
/// workspace has no Go allowance (only budgets) or is not signed in.
pub fn opencode_usage(info: &Value) -> Option<AgentUsage> {
    let go = info.get("go").filter(|g| g.is_object())?;
    let meter = |name: &str| {
        let m = go.get(name)?;
        Some((
            m.get("percent")?.as_f64()?,
            m.get("resetsAt")
                .and_then(Value::as_i64)
                .map(|ms| ms / 1000),
        ))
    };
    let (rolling, weekly) = (meter("rolling"), meter("weekly"));
    if rolling.is_none() && weekly.is_none() {
        return None;
    }
    let percent = |m: Option<(f64, Option<i64>)>| m.map(|m| m.0.round().clamp(0.0, 100.0) as u32);
    Some(AgentUsage {
        agent_id: "opencode".into(),
        primary_percent: percent(rolling),
        secondary_percent: percent(weekly),
        weekly_percent: weekly.map(|m| pace::round1(m.0.clamp(0.0, 100.0))),
        weekly_reset_epoch: weekly.and_then(|m| m.1),
        ..AgentUsage::default()
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_full_codex_window_is_a_limit_hit() {
        let full = json!({"primary": {"usedPercent": 40, "windowDurationMins": 300, "resetsAt": 10},
            "secondary": {"usedPercent": 100, "windowDurationMins": 10080, "resetsAt": 99}});
        let l = codex_limit(&full, 5).unwrap();
        assert_eq!((l.since, l.resets_at), (5, Some(99)));
        let room = json!({"primary": {"usedPercent": 99.4, "resetsAt": 10}});
        assert_eq!(codex_limit(&room, 5), None);
    }

    #[test]
    fn app_server_settings_become_a_permission_mode() {
        let s = CodexSettings::from_value(&json!({
            "model": "gpt-test", "effort": "high", "approvalPolicy": "on-request",
            "sandboxPolicy": {"type": "workspaceWrite", "networkAccess": false},
            "collaborationMode": {"mode": "default", "settings": {"model": "gpt-test"}},
            "cwd": "/home/user/p", "modelProvider": "openai"
        }));
        assert_eq!(s.model.as_deref(), Some("gpt-test"));
        assert_eq!(s.effort.as_deref(), Some("high"));
        assert_eq!(s.permission_mode(), Some(PermissionMode::AcceptEdits));

        let plan = CodexSettings::from_value(&json!({
            "approvalPolicy": "on-request", "sandboxPolicy": {"type": "readOnly"},
            "collaborationMode": {"mode": "plan", "settings": {}}
        }));
        assert_eq!(plan.permission_mode(), Some(PermissionMode::Plan));

        let full = CodexSettings::from_value(&json!({
            "approvalPolicy": "never", "sandboxPolicy": {"type": "dangerFullAccess"}
        }));
        assert_eq!(
            full.permission_mode(),
            Some(PermissionMode::BypassPermissions)
        );

        let ro = CodexSettings::from_value(&json!({
            "approvalPolicy": "on-request", "sandboxPolicy": {"type": "readOnly"}
        }));
        assert_eq!(ro.permission_mode(), Some(PermissionMode::Default));

        let untrusted = CodexSettings::from_value(&json!({
            "approvalPolicy": "untrusted", "sandboxPolicy": {"type": "workspaceWrite"}
        }));
        assert_eq!(untrusted.permission_mode(), Some(PermissionMode::Default));

        // No sandbox known: no mode, except the plan
        let partial = CodexSettings::from_value(&json!({"approvalPolicy": "never"}));
        assert_eq!(partial.permission_mode(), None);
        let granular = CodexSettings::from_value(&json!({
            "approvalPolicy": {"granular": {"rules": true, "sandbox_approval": true,
                "mcp_elicitations": true}},
            "sandboxPolicy": {"type": "workspaceWrite"}
        }));
        assert_eq!(
            granular.permission_mode(),
            Some(PermissionMode::AcceptEdits)
        );
    }

    #[test]
    fn rollout_records_read_like_the_app_server() {
        // turn_context of a rollout: snake_case, kebab-case sandbox type
        let turn = CodexSettings::from_value(&json!({
            "turn_id": "t", "cwd": "/home/user/p", "approval_policy": "never",
            "permission_profile": {"type": "disabled"}, "model": "gpt-test", "effort": "high",
            "sandbox_policy": {"type": "danger-full-access"}
        }));
        assert_eq!(turn.sandbox.as_deref(), Some("dangerfullaccess"));
        assert_eq!(
            turn.permission_mode(),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(turn.effort.as_deref(), Some("high"));

        // thread_settings_applied has the permission profile, not the sandbox
        let applied = CodexSettings::from_value(&json!({
            "model": "gpt-test", "approval_policy": "never",
            "permission_profile": {"type": "disabled"}, "reasoning_effort": "low",
            "collaboration_mode": {"mode": "default", "settings": {"model": "gpt-test"}}
        }));
        assert_eq!(
            applied.permission_mode(),
            Some(PermissionMode::BypassPermissions)
        );
        assert_eq!(applied.effort.as_deref(), Some("low"));

        // A resume response names the sandbox `sandbox`
        let resume = CodexSettings::from_value(&json!({
            "approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite"},
            "reasoningEffort": null, "model": "gpt-test"
        }));
        assert_eq!(resume.permission_mode(), Some(PermissionMode::AcceptEdits));
        assert_eq!(resume.effort, None);
    }

    #[test]
    fn a_later_update_replaces_only_what_it_says() {
        let mut s = CodexSettings::from_value(&json!({
            "approvalPolicy": "on-request", "sandboxPolicy": {"type": "workspaceWrite"},
            "model": "a"
        }));
        s.merge(CodexSettings::from_value(
            &json!({"model": "b", "effort": "low"}),
        ));
        assert_eq!(s.model.as_deref(), Some("b"));
        assert_eq!(s.permission_mode(), Some(PermissionMode::AcceptEdits));
        s.merge(CodexSettings::from_value(&json!({
            "collaborationMode": {"mode": "plan", "settings": {}}
        })));
        assert_eq!(s.permission_mode(), Some(PermissionMode::Plan));
    }

    #[test]
    fn token_counts_of_both_spellings() {
        let app = codex_tokens(&json!({
            "total": {"inputTokens": 100, "cachedInputTokens": 10, "outputTokens": 5,
                "reasoningOutputTokens": 1, "totalTokens": 105},
            "last": {"inputTokens": 40, "cachedInputTokens": 0, "outputTokens": 2,
                "reasoningOutputTokens": 0, "totalTokens": 42},
            "modelContextWindow": 258400
        }))
        .unwrap();
        assert_eq!(
            (app.total, app.context, app.window),
            (105, Some(42), Some(258400))
        );
        let rollout = codex_tokens(&json!({
            "total_token_usage": {"total_tokens": 7}, "last_token_usage": {"total_tokens": 7},
            "model_context_window": null
        }))
        .unwrap();
        assert_eq!(
            (rollout.total, rollout.context, rollout.window),
            (7, Some(7), None)
        );
        assert!(codex_tokens(&json!({"last": {"totalTokens": 1}})).is_none());
    }

    #[test]
    fn rate_limits_give_the_five_hour_and_the_weekly_meter() {
        let snap = json!({
            "limitId": "codex", "planType": "plus",
            "primary": {"usedPercent": 18, "windowDurationMins": 300, "resetsAt": 1_797_773_194},
            "secondary": {"usedPercent": 5, "windowDurationMins": 10080, "resetsAt": 1_798_322_663},
            "credits": {"hasCredits": false}
        });
        let u = codex_usage(&snap, Some(3600)).unwrap();
        assert_eq!(u.agent_id, "codex");
        assert_eq!(
            (u.primary_percent, u.secondary_percent),
            (Some(18), Some(5))
        );
        assert_eq!(u.weekly_percent, Some(5.0));
        assert_eq!(u.weekly_reset_epoch, Some(1_798_322_663));
        // 1797773194 is 13:26:34 UTC, so 14:26 at UTC+1
        assert_eq!(u.reset.as_deref(), Some("2:26 PM"));
        assert_eq!(codex_usage(&snap, None).unwrap().reset, None);

        // The rollout's spelling, and a plan whose only window is the week
        let weekly_only = codex_usage(
            &json!({"primary": {"used_percent": 61.4, "window_minutes": 10080, "resets_at": 1_798_322_663}}),
            None,
        )
        .unwrap();
        assert_eq!(weekly_only.weekly_percent, Some(61.4));
        assert_eq!(weekly_only.primary_percent, Some(61));
        // Without window lengths the second window is the week, as for codexbar
        let unnamed = codex_usage(
            &json!({"primary": {"usedPercent": 1}, "secondary": {"usedPercent": 2, "resetsAt": 1_798_322_663}}),
            None,
        )
        .unwrap();
        assert_eq!(unnamed.weekly_percent, Some(2.0));
        assert!(codex_usage(&json!({"primary": null, "secondary": null}), None).is_none());
        // A 5 h second window is no week
        let odd = codex_usage(
            &json!({"primary": {"usedPercent": 1, "windowDurationMins": 60},
                    "secondary": {"usedPercent": 2, "windowDurationMins": 300}}),
            None,
        )
        .unwrap();
        assert_eq!(odd.weekly_percent, None);
    }

    #[test]
    fn a_sparse_rate_limit_update_keeps_the_other_window() {
        let mut base = json!({"limitId": "codex",
            "primary": {"usedPercent": 10, "windowDurationMins": 300, "resetsAt": 1},
            "secondary": {"usedPercent": 20, "windowDurationMins": 10080, "resetsAt": 2}});
        assert!(merge_rate_limits(
            &mut base,
            &json!({"limitId": "codex", "primary": {"usedPercent": 12, "windowDurationMins": 300, "resetsAt": 1},
                    "secondary": null})
        ));
        assert_eq!(base["primary"]["usedPercent"], 12);
        assert_eq!(base["secondary"]["usedPercent"], 20);
        // Another bucket does not touch it
        assert!(!merge_rate_limits(
            &mut base,
            &json!({"limitId": "codex_other", "primary": {"usedPercent": 99}})
        ));
        assert_eq!(base["primary"]["usedPercent"], 12);
    }

    #[test]
    fn background_terminals_become_tasks_with_a_stable_start() {
        let mut seen = HashMap::new();
        let list = json!({"data": [
            {"processId": "p1", "itemId": "i1", "command": "npm   run\n dev", "cwd": "/home/user/p",
             "osPid": 41, "cpuPercent": 1.5, "rssKb": 2000},
            {"itemId": "no-process-id", "command": "x", "cwd": "/"}
        ], "nextCursor": null});
        let tasks = codex_terminals(&list, &mut seen, 1000);
        assert_eq!(tasks.len(), 1);
        assert_eq!(
            (
                tasks[0].id.as_str(),
                tasks[0].label.as_str(),
                tasks[0].started_at
            ),
            ("p1", "npm run dev", 1000)
        );
        assert_eq!(tasks[0].kind, TaskKind::Shell);
        // Listed again later: same start; gone: forgotten
        assert_eq!(codex_terminals(&list, &mut seen, 9000)[0].started_at, 1000);
        assert!(codex_terminals(&json!({"data": []}), &mut seen, 9500).is_empty());
        assert!(seen.is_empty());
    }

    #[test]
    fn the_queue_counts_the_listed_submissions() {
        assert_eq!(
            codex_queue_len(&json!({"data": [{"id": "a"}, {"id": "b"}], "nextCursor": null})),
            2
        );
        assert_eq!(codex_queue_len(&json!({"data": []})), 0);
        assert_eq!(codex_queue_len(&json!({})), 0);
        let two = json!({"data": [
            {"id": "a", "input": [{"type": "text", "text": "first"}, {"type": "localImage", "path": "/x.png"}]},
            {"id": "b", "input": [{"type": "localImage", "path": "/x.png"}]}]});
        assert_eq!(codex_queue_texts(&two), ["first", ""]);
        let long = queue_texts(std::iter::once("\u{e4}".repeat(5000)));
        assert_eq!(long[0].chars().count(), 4001);
    }

    #[test]
    fn opencode_tokens_and_limits() {
        let t = opencode_tokens(
            &json!({"input": 211, "output": 7, "reasoning": 409, "cache": {"read": 256, "write": 0}}),
            Some(0.5),
        )
        .unwrap();
        assert_eq!((t.total, t.cost), (883, Some(0.5)));
        assert!(opencode_tokens(&json!({"output": 1}), None).is_none());

        let info = json!({
            "workspace": {"id": "w", "usageURL": "https://example.com/u"},
            "go": {"rolling": {"percent": 12.4, "limited": false, "resetsAt": 1_797_773_194_000_i64},
                   "weekly": {"percent": 40, "limited": false, "resetsAt": 1_798_322_663_000_i64},
                   "monthly": {"percent": 3, "limited": false, "resetsAt": 1_800_000_000_000_i64}},
            "budgets": []
        });
        let u = opencode_usage(&info).unwrap();
        assert_eq!(u.agent_id, "opencode");
        assert_eq!(
            (u.primary_percent, u.secondary_percent),
            (Some(12), Some(40))
        );
        assert_eq!(u.weekly_percent, Some(40.0));
        assert_eq!(u.weekly_reset_epoch, Some(1_798_322_663));
        // Budgets only, or not signed in
        assert!(opencode_usage(&json!({"workspace": {}, "go": null, "budgets": []})).is_none());
        assert!(opencode_usage(&Value::Null).is_none());
    }

    #[test]
    fn facts_lay_over_the_session() {
        let mut s = SessionInfo {
            id: "codex:x".into(),
            agent: crate::model::AgentKind::Codex,
            tmux_session: "$1".into(),
            tmux_session_name: "$1".into(),
            window_id: "@1".into(),
            window_index: 0,
            window_name: "w".into(),
            pane_id: "%1".into(),
            cwd: "/tmp".into(),
            state: None,
            since: None,
            prompt: None,
            transcript_path: String::new(),
            title: None,
            last_snippet: None,
            options: Vec::new(),
            dialog: None,
            model: Some("from-transcript".into()),
            tasks: Vec::new(),
            artifacts: Vec::new(),
            look: Default::default(),
            live: Default::default(),
            panels: Vec::new(),
            process: None,
        };
        let facts = AgentFacts {
            queue: Some(2),
            permission_mode: Some(PermissionMode::Plan),
            model: Some("from-server".into()),
            effort: Some("high".into()),
            ..Default::default()
        };
        facts.apply(&mut s);
        facts.apply(&mut s);
        assert_eq!(s.model.as_deref(), Some("from-server"));
        assert_eq!(s.live.queue_size, Some(2));
        assert_eq!(s.live.permission_mode, Some(PermissionMode::Plan));
        let wire = serde_json::to_value(&s).unwrap();
        assert_eq!(wire["queueSize"], 2);
        assert_eq!(wire["effort"], "high");
        assert_eq!(wire["permissionMode"], "plan");
        // Confirmed empty queue: left out; facts that say nothing change nothing
        AgentFacts {
            queue: Some(0),
            ..Default::default()
        }
        .apply(&mut s);
        AgentFacts::default().apply(&mut s);
        assert_eq!(s.live.queue_size, None);
        assert_eq!(s.model.as_deref(), Some("from-server"));
        assert!(serde_json::to_value(&s).unwrap().get("queueSize").is_none());
    }

    #[test]
    fn the_text_of_a_queued_submission() {
        let text = |v| codex_input_text(&v);
        assert_eq!(
            text(
                json!([{"type": "localImage", "path": "/t/a.png"}, {"type": "text", "text": "what is it"}])
            ),
            Some("/t/a.png\nwhat is it".into())
        );
        assert_eq!(
            text(json!([{"type": "image", "url": "data:x"}, {"type": "text", "text": "x"}])),
            None
        );
        assert_eq!(text(json!([])), None);
    }
}
