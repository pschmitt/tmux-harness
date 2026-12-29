//! What the daemon knows about Claude Code sessions from structured channels, per pane: hook
//! payloads, the transcript's `queue-operation` and `permission-mode` records, and the status-line
//! input that `tmux-harness statusline` forwards. The pane's screen is read only where these have
//! nothing (see "Screen reads" in `docs/design.md`).

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use tmux_harness_core::claude_facts::{HookFacts, StatusLine, TranscriptTail};
use tmux_harness_core::facts::{AgentFacts, TokenInfo};
use tmux_harness_core::mode::PermissionMode;
use tmux_harness_core::model::{AgentUsage, LimitInfo, Live};
use tmux_harness_core::pace;

/// Seconds after which Claude Code offers to move a running command to the background.
const SETTLES: u64 = 2;

/// Minimum interval between `session.updated` broadcasts driven solely by
/// changing context percentage or cost in Claude's status line. Model and
/// effort changes publish immediately.
const STATUS_DEBOUNCE: Duration = Duration::from_secs(5);

type StatusSummary = (Option<u32>, Option<u64>, Option<String>, Option<String>);

#[derive(Default)]
struct PaneFacts {
    hook: HookFacts,
    status: Option<StatusLine>,
    /// When the status line last arrived (Unix seconds).
    status_at: u64,
    /// Summary and time of the last status-line change that triggered a publish.
    published_summary: Option<StatusSummary>,
    published_at: Option<Instant>,
    tail: TranscriptTail,
    /// The newest permission mode any structured source gave.
    mode: Option<PermissionMode>,
    /// `permission-mode` records of the transcript already applied to `mode`.
    mode_records: u64,
}

#[derive(Default)]
pub struct ClaudeFacts {
    panes: Mutex<HashMap<String, PaneFacts>>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl ClaudeFacts {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, PaneFacts>> {
        self.panes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Folds a hook payload of `pane`; true when a fact changed.
    pub fn on_hook(&self, pane: &str, event: &Value) -> bool {
        let mut panes = self.lock();
        let p = panes.entry(pane.to_string()).or_default();
        let mut changed = p.hook.apply(event, now());
        if p.hook.permission_mode.is_some() && p.mode != p.hook.permission_mode {
            p.mode = p.hook.permission_mode;
            changed = true;
        }
        changed
    }

    /// Takes the status-line JSON of `pane`; true when something clients see
    /// changed and should trigger a `session.updated`. Model/effort changes
    /// return true immediately; cost/context-only changes are debounced to
    /// [`STATUS_DEBOUNCE`] while still storing the latest values for other
    /// updates and `/v1/usage`.
    pub fn on_statusline(&self, pane: &str, v: &Value) -> bool {
        self.on_statusline_at(pane, v, Instant::now())
    }

    fn on_statusline_at(&self, pane: &str, v: &Value, at: Instant) -> bool {
        let status = StatusLine::parse(v);
        let next = summary(&status);
        let mut panes = self.lock();
        let p = panes.entry(pane.to_string()).or_default();
        p.status_at = now();
        p.status = Some(status);
        let Some(prev) = p.published_summary.as_ref() else {
            p.published_summary = Some(next);
            p.published_at = Some(at);
            return true;
        };
        if *prev == next {
            return false;
        }
        let immediate = prev.2 != next.2 || prev.3 != next.3;
        let due = p
            .published_at
            .is_none_or(|t| at.saturating_duration_since(t) >= STATUS_DEBOUNCE);
        if immediate || due {
            p.published_summary = Some(next);
            p.published_at = Some(at);
            true
        } else {
            false
        }
    }

    /// Reads what was appended to the transcript of `pane`; true when the queue or the mode
    /// changed.
    pub fn poll_transcript(&self, pane: &str, path: &str) -> bool {
        let mut panes = self.lock();
        let p = panes.entry(pane.to_string()).or_default();
        let mut changed = p.tail.poll(path);
        let facts = p.tail.facts().clone();
        if facts.mode_records != p.mode_records {
            p.mode_records = facts.mode_records;
            if facts.permission_mode.is_some() && p.mode != facts.permission_mode {
                p.mode = facts.permission_mode;
                changed = true;
            }
        }
        changed
    }

    /// The prompts waiting in Claude's queue, from the transcript; `None` when the transcript cannot
    /// be read (the screen's hint is the fallback then).
    pub fn queued(&self, pane: &str, path: &str) -> Option<Vec<String>> {
        if path.is_empty() || !std::path::Path::new(path).exists() {
            return None;
        }
        self.poll_transcript(pane, path);
        Some(self.lock().get(pane)?.tail.facts().prompts())
    }

    /// How many prompts in Claude's queue `is` holds for.
    pub fn count_queued(&self, pane: &str, path: &str, is: impl Fn(&str) -> bool) -> usize {
        if path.is_empty() {
            return 0;
        }
        self.poll_transcript(pane, path);
        let panes = self.lock();
        panes
            .get(pane)
            .map_or(0, |p| p.tail.facts().count_queued(is))
    }

    /// How many prompts were ever taken back out of the queue (a mark for
    /// [`ClaudeFacts::popped_since`]).
    pub fn pops(&self, pane: &str, path: &str) -> u64 {
        self.poll_transcript(pane, path);
        self.lock().get(pane).map_or(0, |p| p.tail.facts().pops)
    }

    /// The prompts taken back since `mark`, whole.
    pub fn popped_since(&self, pane: &str, path: &str, mark: u64) -> Vec<String> {
        self.poll_transcript(pane, path);
        let panes = self.lock();
        panes
            .get(pane)
            .map_or_else(Vec::new, |p| p.tail.facts().popped_since(mark))
    }

    /// The count of `permission-mode` transcript records seen (a marker for
    /// [`ClaudeFacts::mode_record_since`]).
    pub fn mode_records(&self, pane: &str) -> u64 {
        self.lock().get(pane).map_or(0, |p| p.mode_records)
    }

    /// The mode of a `permission-mode` record that arrived after `mark`.
    pub fn mode_record_since(&self, pane: &str, path: &str, mark: u64) -> Option<PermissionMode> {
        self.poll_transcript(pane, path);
        let panes = self.lock();
        let p = panes.get(pane)?;
        (p.mode_records > mark)
            .then(|| p.tail.facts().permission_mode)
            .flatten()
    }

    /// The permission mode: the newest of the hooks' and the transcript's.
    pub fn permission_mode(&self, pane: &str) -> Option<PermissionMode> {
        self.lock().get(pane)?.mode
    }

    /// The commands and subagents that run in the foreground (`tool_use_id`s); `None` without
    /// tool hooks.
    pub fn foreground(&self, pane: &str) -> Option<Vec<String>> {
        let panes = self.lock();
        let calls = panes.get(pane)?.hook.foreground()?;
        Some(calls.keys().cloned().collect())
    }

    /// Whether one of them can be moved to the background by now: Claude takes Ctrl+B for it
    /// once it ran for [`SETTLES`]. `None` without tool hooks.
    pub fn can_background(&self, pane: &str) -> Option<bool> {
        let panes = self.lock();
        let calls = panes.get(pane)?.hook.foreground()?;
        let now = now();
        Some(calls.values().any(|since| since + SETTLES <= now))
    }

    /// The model the status line or a model switch named; the transcript's is the fallback.
    pub fn model(&self, pane: &str) -> Option<String> {
        let panes = self.lock();
        let p = panes.get(pane)?;
        p.status
            .as_ref()
            .and_then(|s| s.model_id.clone())
            .or_else(|| p.hook.model.clone())
    }

    /// What the hooks and the status line say, in the agent-neutral shape Codex and OpenCode
    /// use too (`AgentFacts`): mode, effort, context share and cost.
    pub fn agent_facts(&self, pane: &str) -> AgentFacts {
        let panes = self.lock();
        let Some(p) = panes.get(pane) else {
            return AgentFacts::default();
        };
        let mut facts = AgentFacts {
            permission_mode: p.mode,
            ..AgentFacts::default()
        };
        // The payloads of the hooks, for a session whose status line does not go through us
        facts.effort = p.hook.effort.clone();
        if let Some(size) = p.hook.context_size {
            facts.tokens = Some(TokenInfo {
                window: Some(size),
                ..TokenInfo::default()
            });
        }
        if let Some(s) = &p.status {
            facts.effort = s.effort.clone().or(facts.effort);
            if s.context_percent.is_some() || s.cost_usd.is_some() || s.context_size.is_some() {
                facts.tokens = Some(TokenInfo {
                    window: s.context_size.or(p.hook.context_size),
                    context_percent: s
                        .context_percent
                        .map(|c| c.round().clamp(0.0, 100.0) as u32),
                    cost: s.cost_usd.filter(|c| c.is_finite()),
                    ..TokenInfo::default()
                });
            }
        }
        facts
    }

    /// Fills what the structured sources know into `live` (the permission mode only when one
    /// is known: the screen's reading stays otherwise).
    pub fn fill_live(&self, pane: &str, live: &mut Live) {
        self.agent_facts(pane).apply_live(live);
        let panes = self.lock();
        let Some(p) = panes.get(pane) else {
            return;
        };
        live.limit_hit = p.hook.limit.as_ref().map(|l| LimitInfo {
            since: l.since,
            detail: l.detail.clone(),
            auto_resume: l.auto_resume.clone(),
            resets_at: p.status.as_ref().and_then(limit_reset),
        });
    }

    /// Forgets the panes that are gone.
    pub fn retain(&self, live: &HashSet<String>) {
        self.lock().retain(|pane, _| live.contains(pane));
    }

    /// The status line's rate limits, newest first: `(pane, status, arrived)`.
    fn statuses(&self) -> Vec<(String, StatusLine, u64)> {
        let mut all: Vec<_> = self
            .lock()
            .iter()
            .filter_map(|(pane, p)| Some((pane.clone(), p.status.clone()?, p.status_at)))
            .collect();
        all.sort_by_key(|x| std::cmp::Reverse(x.2));
        all
    }
}

/// What of a status line clients see (a change of it is worth a `session.updated`).
fn summary(s: &StatusLine) -> (Option<u32>, Option<u64>, Option<String>, Option<String>) {
    (
        s.context_percent.map(|c| c.round() as u32),
        s.cost_usd.map(|c| (c * 100.0).round() as u64),
        s.effort.clone(),
        s.model_id.clone(),
    )
}

/// When the window that is full resets (the 5 hours' else).
fn limit_reset(s: &StatusLine) -> Option<u64> {
    [s.five_hour, s.seven_day]
        .into_iter()
        .flatten()
        .find(|w| w.used_percentage >= 100.0)
        .or(s.five_hour)
        .and_then(|w| w.resets_at)
        .and_then(|r| u64::try_from(r).ok())
}

/// Puts the numbers of Claude's status line into the usage `items`: they come from the agent
/// itself, so they win over the fetched built-in numbers (a configured Home Assistant override
/// still wins over both, in `usage_pace::enrich`). `agents` maps a pane to its agent entry's id.
pub fn apply_statusline_usage(
    facts: &ClaudeFacts,
    agent_of: impl Fn(&str) -> Option<String>,
    items: &mut Vec<AgentUsage>,
    now: i64,
) {
    let mut done: HashSet<String> = HashSet::new();
    for (pane, status, _) in facts.statuses() {
        let Some(id) = agent_of(&pane) else { continue };
        // The newest status line of an agent entry wins
        if status.five_hour.is_none() && status.seven_day.is_none() || !done.insert(id.clone()) {
            continue;
        }
        let live = |w: Option<tmux_harness_core::claude_facts::LimitWindow>| {
            w.filter(|w| w.resets_at.is_none_or(|r| r > now))
        };
        let (five, seven) = (live(status.five_hour), live(status.seven_day));
        let idx = match items.iter().position(|i| i.agent_id == id) {
            Some(i) => i,
            None => {
                items.push(AgentUsage {
                    agent_id: id.clone(),
                    ..AgentUsage::default()
                });
                items.len() - 1
            }
        };
        let item = &mut items[idx];
        let pct = |w: tmux_harness_core::claude_facts::LimitWindow| {
            w.used_percentage.round().clamp(0.0, 100.0) as u32
        };
        if let Some(w) = five {
            item.primary_percent = Some(pct(w));
            item.reset = w.resets_at.map(pace::format_iso);
        }
        if let Some(w) = seven {
            item.secondary_percent = Some(pct(w));
            item.weekly_percent = Some(pace::round1(w.used_percentage.clamp(0.0, 100.0)));
            item.weekly_reset_epoch = w.resets_at;
            // The pace follows the new numbers
            item.pace = None;
            item.pace_source = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn hook_mode_and_transcript_mode_newest_wins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        std::fs::write(&path, "").unwrap();
        let p = path.to_str().unwrap();
        let facts = ClaudeFacts::default();
        facts.on_hook(
            "%1",
            &json!({"hook_event_name": "Stop", "permission_mode": "default"}),
        );
        assert_eq!(facts.permission_mode("%1"), Some(PermissionMode::Default));
        facts.poll_transcript("%1", p);
        let mark = facts.mode_records("%1");
        // Shift-Tab: Claude records the new mode
        std::fs::write(
            &path,
            "{\"type\":\"permission-mode\",\"permissionMode\":\"plan\"}\n",
        )
        .unwrap();
        assert_eq!(
            facts.mode_record_since("%1", p, mark),
            Some(PermissionMode::Plan)
        );
        assert_eq!(facts.permission_mode("%1"), Some(PermissionMode::Plan));
        // The next hook payload carries the mode again
        facts.on_hook(
            "%1",
            &json!({"hook_event_name": "Stop", "permission_mode": "plan"}),
        );
        assert_eq!(facts.permission_mode("%1"), Some(PermissionMode::Plan));
        let mut live = Live::default();
        facts.fill_live("%1", &mut live);
        assert_eq!(live.permission_mode, Some(PermissionMode::Plan));
    }

    #[test]
    fn the_queue_comes_from_the_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.jsonl");
        let op = |o: &str| format!("{{\"type\":\"queue-operation\",\"operation\":\"{o}\"}}\n");
        std::fs::write(&path, format!("{}{}", op("enqueue"), op("enqueue"))).unwrap();
        let p = path.to_str().unwrap();
        let facts = ClaudeFacts::default();
        assert_eq!(facts.queued("%1", p), Some(vec![String::new(); 2]));
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(&op("dequeue"));
        std::fs::write(&path, text).unwrap();
        assert_eq!(facts.queued("%1", p), Some(vec![String::new()]));
        // No transcript: unknown, the screen decides
        assert_eq!(facts.queued("%2", "/nonexistent/t.jsonl"), None);
        assert_eq!(facts.queued("%2", ""), None);
    }

    #[test]
    fn the_status_line_fills_live_and_the_model() {
        let facts = ClaudeFacts::default();
        let v = json!({"model": {"id": "claude-x-1"}, "cost": {"total_cost_usd": 1.234},
            "context_window": {"used_percentage": 41.6}, "effort": {"level": "high"},
            "rate_limits": {"five_hour": {"used_percentage": 100.0, "resets_at": 2000}}});
        assert!(facts.on_statusline("%1", &v));
        // The same input again: nothing to tell
        assert!(!facts.on_statusline("%1", &v));
        facts.on_hook(
            "%1",
            &json!({"hook_event_name": "StopFailure", "error": "rate_limit"}),
        );
        let mut live = Live::default();
        facts.fill_live("%1", &mut live);
        let t = live.tokens.clone().unwrap();
        assert_eq!((t.context_percent, t.cost), (Some(42), Some(1.234)));
        assert_eq!(live.effort.as_deref(), Some("high"));
        assert_eq!(live.limit_hit.unwrap().resets_at, Some(2000));
        assert_eq!(facts.model("%1").as_deref(), Some("claude-x-1"));
        // A model switch hook is the model while no status line says otherwise
        facts.on_hook(
            "%2",
            &json!({"hook_event_name": "PostModelSwitch", "to_model": "m2"}),
        );
        assert_eq!(facts.model("%2").as_deref(), Some("m2"));
    }

    #[test]
    fn status_line_limits_replace_the_fetched_usage() {
        let facts = ClaudeFacts::default();
        facts.on_statusline(
            "%1",
            &json!({"rate_limits": {
                "five_hour": {"used_percentage": 23.5, "resets_at": 5000},
                "seven_day": {"used_percentage": 41.2, "resets_at": 90000}}}),
        );
        let mut items = vec![AgentUsage {
            agent_id: "claude-work".into(),
            primary_percent: Some(1),
            pace: Some(9.0),
            pace_source: Some("builtin"),
            ..AgentUsage::default()
        }];
        apply_statusline_usage(
            &facts,
            |pane| (pane == "%1").then(|| "claude-work".to_string()),
            &mut items,
            1000,
        );
        let item = &items[0];
        assert_eq!(item.primary_percent, Some(24));
        assert_eq!(item.secondary_percent, Some(41));
        assert_eq!(item.weekly_percent, Some(41.2));
        assert_eq!(item.weekly_reset_epoch, Some(90000));
        assert_eq!(item.pace, None, "recomputed from the new numbers");
        // A window past its reset is stale and ignored
        let mut items = Vec::new();
        apply_statusline_usage(&facts, |_| Some("claude".into()), &mut items, 6000);
        assert_eq!(items[0].primary_percent, None);
        assert_eq!(items[0].weekly_percent, Some(41.2));
    }

    #[test]
    fn status_line_debounces_cost_only_updates_but_publishes_model_immediately() {
        let facts = ClaudeFacts::default();
        let t0 = Instant::now();
        let make = |cost: f64, model: &str| {
            json!({
                "model": {"id": model},
                "cost": {"total_cost_usd": cost},
                "context_window": {"used_percentage": 10.0},
            })
        };
        assert!(facts.on_statusline_at("%1", &make(1.00, "m1"), t0));
        // Rapid cost-only change within STATUS_DEBOUNCE is suppressed, though stored
        assert!(!facts.on_statusline_at("%1", &make(1.50, "m1"), t0 + Duration::from_secs(1)));
        let mut live = Live::default();
        facts.fill_live("%1", &mut live);
        assert_eq!(live.tokens.unwrap().cost, Some(1.50));
        // Model change publishes immediately even within STATUS_DEBOUNCE
        assert!(facts.on_statusline_at("%1", &make(1.50, "m2"), t0 + Duration::from_secs(2)));
        // Cost change after STATUS_DEBOUNCE publishes again
        assert!(facts.on_statusline_at(
            "%1",
            &make(2.00, "m2"),
            t0 + Duration::from_secs(2) + STATUS_DEBOUNCE
        ));
    }
}
