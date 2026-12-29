//! Usage pace for `GET /v1/usage` and the `usage.updated` event.
//!
//! The built-in sources give the weekly percent and its reset; the pace is
//! computed from them when a response is built (it moves with the clock).
//! `[agents.usage]` entries of the config may take the pace and the weekly
//! percent from Home Assistant instead. Home Assistant is asked only while a
//! client wants usage: on a request, and every minute while an event-stream
//! client is connected, never in the background otherwise.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use tmux_harness_core::model::AgentUsage;
use tmux_harness_core::pace;

use crate::homeassistant::{self, HaError};
use crate::hub::HubEvent;
use crate::server::{AppState, UsageCache, raw_usage};

/// How often the watcher looks while an event-stream client is connected,
/// just over the cache time of an entity so each look asks again.
const WATCH_EVERY: Duration = Duration::from_secs(61);
/// How old the built-in numbers may get before the watcher refreshes them
/// (a request refreshes them after three minutes).
const WATCH_BUILTIN_MAX_AGE: Duration = Duration::from_secs(600);

pub fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The local UTC offset at `epoch`, in seconds (from `date`, so DST of the
/// day in question counts); `None` when it cannot be told.
pub fn local_offset(epoch: i64) -> Option<i64> {
    let out = tmux_harness_core::run::Tool::new("date", Duration::from_secs(5))
        .args([&format!("--date=@{epoch}"), "+%z"])
        .run()
        .ok()?;
    parse_utc_offset(String::from_utf8_lossy(&out.stdout).trim())
}

/// `+0100` or `-0530` as seconds.
pub fn parse_utc_offset(s: &str) -> Option<i64> {
    let sign = match s.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    if s.len() != 5 || !s[1..].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i64 = s[1..3].parse().ok()?;
    let m: i64 = s[3..5].parse().ok()?;
    Some(sign * (h * 3600 + m * 60))
}

/// `items` with the numbers of Claude's status line (see `claude::apply_statusline_usage`):
/// they come from the agent itself and win over the fetched ones.
pub fn with_statusline(hub: &crate::hub::Hub, mut items: Vec<AgentUsage>) -> Vec<AgentUsage> {
    let agents: HashMap<String, String> = hub
        .sessions()
        .into_iter()
        .filter(|s| s.agent == tmux_harness_core::model::AgentKind::Claude)
        .map(|s| {
            let id = s
                .look
                .agent_id
                .unwrap_or_else(|| s.agent.as_str().to_string());
            (s.pane_id, id)
        })
        .collect();
    crate::claude::apply_statusline_usage(
        &hub.claude,
        |pane| agents.get(pane).cloned(),
        &mut items,
        now_epoch(),
    );
    items
}

/// A reset time from a JSON value: an epoch (seconds or milliseconds) or a
/// text [`pace::parse_reset`] reads. A time of day without a date is no
/// weekly reset.
pub fn weekly_reset_from_json(v: &serde_json::Value, now: i64, offset: Option<i64>) -> Option<i64> {
    if let Some(n) = v.as_f64().filter(|n| n.is_finite() && *n > 1e9) {
        return Some(if n > 1e12 {
            (n / 1000.0) as i64
        } else {
            n as i64
        });
    }
    pace::parse_reset(v.as_str()?, now, offset)
        .filter(|r| r.has_date)
        .map(|r| r.epoch)
}

/// The end of the 5 h window as ISO 8601: some sources give a text for people, each in its own
/// form. It is at most 5 h ahead, or a little past where the source was not read since. A text
/// that is not understood stays.
fn five_hour_reset(text: &str, now: i64, offset: Option<i64>) -> String {
    let next = pace::parse_reset(text, now - 6 * 3600, offset);
    next.filter(|r| r.epoch - now < 6 * 3600)
        .map_or_else(|| text.to_string(), |r| pace::format_iso(r.epoch))
}

/// Fills `weekly_reset_at` and, without a pace yet, the built-in pace.
fn apply_builtin(item: &mut AgentUsage, now: i64) {
    item.weekly_reset_at = item
        .weekly_reset_epoch
        .filter(|r| *r >= now)
        .map(pace::format_iso);
    if item.pace.is_none()
        && let (Some(w), Some(r)) = (item.weekly_percent, item.weekly_reset_epoch)
        && let Some(p) = pace::pace(w, r, now, pace::WEEK_SECS)
    {
        item.pace = Some(p);
        item.pace_source = Some("builtin");
    }
}

/// `items` with the config's overrides, the weekly reset and the pace.
pub async fn enrich(cache: &Arc<Mutex<UsageCache>>, mut items: Vec<AgentUsage>) -> Vec<AgentUsage> {
    let config = lock(cache)
        .config
        .clone()
        .unwrap_or_else(tmux_harness_core::config::current);
    let endpoint = config
        .homeassistant()
        .endpoint()
        .map(|(url, token)| (url, token.to_path_buf()));
    let overrides: Vec<_> = config
        .entries()
        .iter()
        .filter(|e| e.usage.pace_entity().is_some() || e.usage.weekly_entity().is_some())
        .collect();

    if let Some((url, token)) = endpoint.as_ref().filter(|_| !overrides.is_empty()) {
        let mut wanted: Vec<String> = Vec::new();
        for e in &overrides {
            for id in [e.usage.pace_entity(), e.usage.weekly_entity()]
                .into_iter()
                .flatten()
            {
                if !wanted.iter().any(|w| w == id) {
                    wanted.push(id.to_string());
                }
            }
        }
        let todo = lock(cache).ha.plan(&wanted, Instant::now());
        if !todo.is_empty() {
            let results = ask_all(url.clone(), token.clone(), todo.clone()).await;
            let mut guard = lock(cache);
            let now = Instant::now();
            match results {
                Some(results) => {
                    for (id, result) in results {
                        guard.ha.record(&id, now, result);
                    }
                }
                None => todo.iter().for_each(|id| guard.ha.abandon(id)),
            }
        }
        let guard = lock(cache);
        let now = Instant::now();
        for e in &overrides {
            let value = |id: Option<&str>| id.and_then(|id| guard.ha.value(id, now));
            let (weekly, pace_v) = (value(e.usage.weekly_entity()), value(e.usage.pace_entity()));
            if weekly.is_none() && pace_v.is_none() {
                continue;
            }
            let at = match items.iter().position(|i| i.agent_id == e.id) {
                Some(at) => at,
                None => {
                    items.push(AgentUsage {
                        agent_id: e.id.clone(),
                        ..AgentUsage::default()
                    });
                    items.len() - 1
                }
            };
            let item = &mut items[at];
            if let Some(w) = weekly {
                item.weekly_percent = Some(pace::round1(w.clamp(0.0, 100.0)));
            }
            if let Some(p) = pace_v {
                item.pace = Some(pace::round1(p));
                item.pace_source = Some("homeassistant");
            }
        }
    }

    let now = now_epoch();
    // It takes a process, which only a text without a zone needs
    let mut texts = items.iter().filter_map(|i| i.reset.as_deref());
    let zoneless = texts.any(|t| pace::parse_reset(t, now, None).is_none());
    let offset = zoneless.then(|| local_offset(now)).flatten();
    for item in &mut items {
        apply_builtin(item, now);
        if let Some(text) = &mut item.reset {
            *text = five_hour_reset(text, now, offset);
        }
    }
    crate::resets::fill(&mut items);
    items.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    items
}

fn lock(cache: &Arc<Mutex<UsageCache>>) -> std::sync::MutexGuard<'_, UsageCache> {
    cache.lock().unwrap_or_else(|e| e.into_inner())
}

type Asked = Vec<(String, Result<Option<f64>, HaError>)>;

/// Asks Home Assistant for `entities`, in parallel, off the async threads.
async fn ask_all(url: String, token: PathBuf, entities: Vec<String>) -> Option<Asked> {
    tokio::task::spawn_blocking(move || {
        std::thread::scope(|s| {
            let jobs: Vec<_> = entities
                .iter()
                .map(|id| {
                    let (url, token) = (&url, &token);
                    s.spawn(move || (id.clone(), homeassistant::fetch_state(url, token, id)))
                })
                .collect();
            jobs.into_iter()
                .zip(&entities)
                .map(|(j, id)| {
                    j.join()
                        .unwrap_or_else(|_| (id.clone(), Err(HaError::Transport)))
                })
                .collect()
        })
    })
    .await
    .ok()
}

/// What changes the event: whole percentages, so a pace that drifts by a
/// tenth does not send anything.
fn change_key(items: &[AgentUsage]) -> String {
    let rows: Vec<_> = items
        .iter()
        .map(|i| {
            (
                &i.agent_id,
                i.primary_percent,
                i.secondary_percent,
                i.weekly_percent.map(|w| w.round() as i64),
                &i.weekly_reset_at,
                i.pace.map(|p| p.round() as i64),
                i.pace_source,
                &i.resets,
            )
        })
        .collect();
    serde_json::to_string(&rows).unwrap_or_default()
}

/// Held by an event-stream connection; while one exists, a watcher sends
/// `usage.updated` when the usage changes.
pub struct ClientGuard(Arc<Mutex<UsageCache>>);

pub fn client_connected(state: &AppState) -> ClientGuard {
    let start = {
        let mut c = lock(&state.usage_cache);
        c.event_clients += 1;
        !std::mem::replace(&mut c.watcher_running, true)
    };
    if start {
        let state = state.clone();
        tokio::spawn(crate::supervise::until_done("usage", move || {
            watch(state.clone())
        }));
    }
    ClientGuard(state.usage_cache.clone())
}

impl Drop for ClientGuard {
    fn drop(&mut self) {
        let mut c = lock(&self.0);
        c.event_clients = c.event_clients.saturating_sub(1);
    }
}

/// Tells every client the usage as it is now, after something here changed it.
pub async fn publish(state: &AppState) {
    let raw = with_statusline(
        &state.hub,
        raw_usage(&state.usage_cache, WATCH_BUILTIN_MAX_AGE),
    );
    let usage = enrich(&state.usage_cache, raw).await;
    state.hub.publish(HubEvent::UsageUpdated { usage });
}

async fn watch(state: AppState) {
    let mut last: Option<String> = None;
    loop {
        {
            let mut c = lock(&state.usage_cache);
            if c.event_clients == 0 {
                c.watcher_running = false;
                return;
            }
        }
        let raw = with_statusline(
            &state.hub,
            raw_usage(&state.usage_cache, WATCH_BUILTIN_MAX_AGE),
        );
        let items = enrich(&state.usage_cache, raw).await;
        let key = change_key(&items);
        if last.as_ref() != Some(&key) {
            last = Some(key);
            state.hub.publish(HubEvent::UsageUpdated { usage: items });
        }
        tokio::time::sleep(WATCH_EVERY).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_offsets() {
        assert_eq!(parse_utc_offset("+0100"), Some(3600));
        assert_eq!(parse_utc_offset("-0530"), Some(-19_800));
        assert_eq!(parse_utc_offset("+00:00"), None);
        assert_eq!(parse_utc_offset(""), None);
    }

    #[test]
    fn the_five_hour_reset_has_one_form() {
        let now = 1_797_681_600; // 2026-12-19T12:00:00Z
        let at = |text: &str| five_hour_reset(text, now, Some(3600));
        assert_eq!(at("4:30 PM"), "2026-12-19T15:30:00Z");
        assert_eq!(at("Dec 19 at 1:00PM"), "2026-12-19T12:00:00Z");
        // Read before it ended
        assert_eq!(at("12:10 PM"), "2026-12-19T11:10:00Z");
        assert_eq!(at("2026-12-19T14:00:00Z"), "2026-12-19T14:00:00Z");
        assert_eq!(at("soon"), "soon");
        assert_eq!(five_hour_reset("4:30 PM", now, None), "4:30 PM");
    }

    #[test]
    fn weekly_reset_from_json_values() {
        let now = 1_797_681_600; // 2026-12-19T12:00:00Z
        let at = |v: serde_json::Value| weekly_reset_from_json(&v, now, Some(0));
        assert_eq!(
            at(serde_json::json!("2026-12-21T08:00:00Z")),
            Some(1_797_840_000)
        );
        assert_eq!(at(serde_json::json!(1_797_840_000)), Some(1_797_840_000));
        assert_eq!(
            at(serde_json::json!(1_797_840_000_000_i64)),
            Some(1_797_840_000)
        );
        assert_eq!(
            at(serde_json::json!("Dec 21 at 8:00AM")),
            Some(1_797_840_000)
        );
        // The 5 h window's time of day is not a weekly reset
        assert_eq!(at(serde_json::json!("7:53 PM")), None);
        assert_eq!(at(serde_json::json!(null)), None);
    }

    fn item(weekly: Option<f64>, reset: Option<i64>) -> AgentUsage {
        AgentUsage {
            agent_id: "claude".into(),
            weekly_percent: weekly,
            weekly_reset_epoch: reset,
            ..AgentUsage::default()
        }
    }

    #[test]
    fn builtin_pace_needs_percent_and_reset() {
        let now = 1_797_681_600;
        let half = now + pace::WEEK_SECS / 2;
        let mut a = item(Some(60.0), Some(half));
        apply_builtin(&mut a, now);
        assert_eq!(a.pace, Some(10.0));
        assert_eq!(a.pace_source, Some("builtin"));
        assert_eq!(a.weekly_reset_at.as_deref(), Some("2026-12-23T00:00:00Z"));
        for mut b in [
            item(None, Some(half)),
            item(Some(60.0), None),
            item(Some(60.0), Some(now - 5)),
        ] {
            apply_builtin(&mut b, now);
            assert_eq!((b.pace, b.pace_source), (None, None));
        }
        // An existing (Home Assistant) pace stays
        let mut c = item(Some(60.0), Some(half));
        c.pace = Some(3.0);
        c.pace_source = Some("homeassistant");
        apply_builtin(&mut c, now);
        assert_eq!((c.pace, c.pace_source), (Some(3.0), Some("homeassistant")));
    }

    #[test]
    fn change_key_ignores_tenths() {
        let now = 1_797_681_600;
        let mut a = item(Some(60.0), Some(now + 1000));
        a.pace = Some(10.1);
        let mut b = a.clone();
        b.pace = Some(10.4);
        assert_eq!(change_key(&[a.clone()]), change_key(&[b]));
        a.pace = Some(11.2);
        let mut c = a.clone();
        c.pace = Some(10.4);
        assert_ne!(change_key(&[a]), change_key(&[c]));
    }

    // --- Home Assistant overrides, against a local fake server

    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tmux_harness_core::config::AgentConfig;

    /// Serves `/api/states/<entity>` from `states` and counts the requests.
    fn fake_ha(states: &'static [(&'static str, &'static str)]) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { return };
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                h.fetch_add(1, Ordering::SeqCst);
                let body = states
                    .iter()
                    .find(|(id, _)| req.contains(&format!("/api/states/{id} ")))
                    .map(|(_, state)| format!(r#"{{"state":"{state}"}}"#))
                    .unwrap_or_default();
                let status = if body.is_empty() {
                    "404 Not Found"
                } else {
                    "200 OK"
                };
                let reply = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(reply.as_bytes());
            }
        });
        (url, hits)
    }

    fn cache_with(url: &str, dir: &std::path::Path) -> Arc<Mutex<UsageCache>> {
        let token = dir.join("token");
        std::fs::write(&token, "tok\n").unwrap();
        let config = AgentConfig::from_toml(&format!(
            r#"
[homeassistant]
url = "{url}"
token-file = "{}"

[[agents]]
id = "claude-work"
[agents.usage]
pace = {{ homeassistant = "sensor.example_pace" }}
weekly = {{ homeassistant = "sensor.example_weekly" }}
"#,
            token.display()
        ))
        .unwrap();
        let cache = Arc::new(Mutex::new(UsageCache::default()));
        cache.lock().unwrap().config = Some(Arc::new(config));
        cache
    }

    const STATES: &[(&str, &str)] = &[
        ("sensor.example_pace", "12.34"),
        ("sensor.example_weekly", "61"),
    ];

    #[tokio::test]
    async fn home_assistant_overrides_a_new_entry_and_is_asked_once_a_minute() {
        let dir = tempfile::tempdir().unwrap();
        let (url, hits) = fake_ha(STATES);
        let cache = cache_with(&url, dir.path());

        // Nothing asks Home Assistant until somebody wants usage
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        let first = enrich(&cache, Vec::new()).await;
        let work = first.iter().find(|i| i.agent_id == "claude-work").unwrap();
        assert_eq!(work.pace, Some(12.3));
        assert_eq!(work.pace_source, Some("homeassistant"));
        assert_eq!(work.weekly_percent, Some(61.0));
        assert_eq!(hits.load(Ordering::SeqCst), 2, "one request per entity");

        // A second request within a minute is answered from the cache
        let second = enrich(&cache, Vec::new()).await;
        assert_eq!(second[0].pace, Some(12.3));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn home_assistant_pace_beats_builtin_and_unavailable_falls_back() {
        let dir = tempfile::tempdir().unwrap();
        let (url, _) = fake_ha(&[
            ("sensor.example_pace", "unavailable"),
            ("sensor.example_weekly", "unavailable"),
        ]);
        let cache = cache_with(&url, dir.path());
        let now = now_epoch();
        let builtin = AgentUsage {
            agent_id: "claude-work".into(),
            weekly_percent: Some(60.0),
            weekly_reset_epoch: Some(now + pace::WEEK_SECS / 2),
            ..AgentUsage::default()
        };
        let out = enrich(&cache, vec![builtin]).await;
        // Unavailable: the built-in numbers stand
        assert_eq!(out[0].pace_source, Some("builtin"));
        assert_eq!(out[0].weekly_percent, Some(60.0));
        let p = out[0].pace.unwrap();
        assert!((p - 10.0).abs() < 0.1, "{p}");

        let (url, _) = fake_ha(STATES);
        let cache = cache_with(&url, dir.path());
        let builtin = AgentUsage {
            agent_id: "claude-work".into(),
            weekly_percent: Some(60.0),
            weekly_reset_epoch: Some(now + pace::WEEK_SECS / 2),
            ..AgentUsage::default()
        };
        let out = enrich(&cache, vec![builtin]).await;
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].pace, out[0].pace_source),
            (Some(12.3), Some("homeassistant"))
        );
        assert_eq!(out[0].weekly_percent, Some(61.0));
    }

    #[tokio::test]
    async fn no_config_no_requests_and_an_error_backs_off() {
        let dir = tempfile::tempdir().unwrap();
        // The entity is missing: 404, then no retry for a while
        let (url, hits) = fake_ha(&[]);
        let cache = cache_with(&url, dir.path());
        assert!(enrich(&cache, Vec::new()).await.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        enrich(&cache, Vec::new()).await;
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        // Without a [homeassistant] table nothing is asked
        let cache = Arc::new(Mutex::new(UsageCache::default()));
        cache.lock().unwrap().config = Some(Arc::new(AgentConfig::default()));
        enrich(&cache, Vec::new()).await;
    }

    #[tokio::test]
    async fn the_watcher_runs_only_with_a_client_and_sends_once() {
        use crate::followers::{Followers, PaneWatchers};
        use crate::hub::Hub;
        use crate::images::ImageStore;

        let dir = tempfile::tempdir().unwrap();
        let (url, hits) = fake_ha(STATES);
        let images = ImageStore::new(dir.path().join("images"));
        let hub = Arc::new(Hub::new());
        let state = AppState {
            host: "test".into(),
            images: images.clone(),
            usage_cache: cache_with(&url, dir.path()),
            followers: Followers::new(images.clone()),
            panes: PaneWatchers::new(images, hub.clone()),
            hub: hub.clone(),
        };
        let mut events = hub.subscribe();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(hits.load(Ordering::SeqCst), 0, "no client, no request");

        let guard = client_connected(&state);
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .unwrap()
            .unwrap();
        let HubEvent::UsageUpdated { usage } = event else {
            panic!("{event:?}")
        };
        assert_eq!(usage[0].pace, Some(12.3));
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        let json = serde_json::to_value(HubEvent::UsageUpdated { usage }).unwrap();
        assert_eq!(json["type"], "usage.updated");
        assert_eq!(json["usage"][0]["paceSource"], "homeassistant");
        // The watcher stops when the last client leaves
        drop(guard);
        assert_eq!(state.usage_cache.lock().unwrap().event_clients, 0);
    }
}
