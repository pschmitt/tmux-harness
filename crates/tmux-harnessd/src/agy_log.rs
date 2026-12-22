//! agy's usage limit from its own log (`~/.gemini/antigravity-cli/log`), the structured
//! source agy has for it (see `tmux_harness_core::agy_log`). The directory is watched; on a
//! change only the new bytes of the changed log are read. Nothing runs while agy is quiet.
//! A window also logs which conversation it shows; a new one is looked up at once.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use notify::{EventKind, RecursiveMode, Watcher};
use tmux_harness_core::agy_log::{limit_from_line, shown_conversation, year_of};
use tmux_harness_core::model::{AgentKind, LimitInfo};

use crate::hub::Hub;

/// Logs older than this hold no limit that still applies (agy's longest window is 5 hours).
const RECENT: Duration = Duration::from_secs(6 * 3600);

pub fn spawn(hub: Arc<Hub>) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let dir = Path::new(&home).join(".gemini/antigravity-cli/log");
    if !dir.is_dir() {
        // agy is not installed for this user
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("harness-agy-log".into())
        .spawn(move || run(&hub, &dir));
    if let Err(e) = spawned {
        tracing::warn!("cannot start the agy log watcher: {e}");
    }
}

fn run(hub: &Hub, dir: &Path) {
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let mut watcher =
        match notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(event) = res
                && matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
            {
                let _ = tx.send(event.paths);
            }
        }) {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!("cannot watch agy's log: {e}");
                return;
            }
        };
    if let Err(e) = watcher.watch(dir, RecursiveMode::NonRecursive) {
        tracing::warn!("cannot watch {}: {e}", dir.display());
        return;
    }
    let mut offsets: HashMap<PathBuf, u64> = HashMap::new();
    // A limit hit before the daemon started still holds until it resets
    if let Ok(entries) = std::fs::read_dir(dir) {
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let recent = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| now.duration_since(t).unwrap_or_default() < RECENT);
            if recent {
                read_new(hub, &entry.path(), &mut offsets);
            } else if let Ok(m) = entry.metadata() {
                offsets.insert(entry.path(), m.len());
            }
        }
    }
    while let Ok(paths) = rx.recv() {
        for path in paths {
            read_new(hub, &path, &mut offsets);
        }
    }
}

/// Reads the complete lines a log gained since the last read and applies a usage limit
/// among them.
fn read_new(hub: &Hub, path: &Path, offsets: &mut HashMap<PathBuf, u64>) {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    // `cli.log` is a link to the newest `cli-<start>.log`, which is read under its own name
    let Some(file) = year_of(name).filter(|_| name.ends_with(".log")) else {
        return;
    };
    let Ok(mut f) = std::fs::File::open(path) else {
        return;
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut start = offsets.get(path).copied().unwrap_or(0);
    if start > len {
        start = 0;
    }
    if start == len || f.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut buf = Vec::new();
    if (&mut f).take(len - start).read_to_end(&mut buf).is_err() {
        return;
    }
    // Only complete lines; the rest is read once agy finishes it
    let Some(end) = buf.iter().rposition(|&b| b == b'\n') else {
        return;
    };
    offsets.insert(path.to_path_buf(), start + end as u64 + 1);
    let text = String::from_utf8_lossy(&buf[..end]);
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if text.lines().any(|line| shown_conversation(line).is_some()) {
        hub.request_rescan();
    }
    let latest = text
        .lines()
        .filter_map(|line| limit_from_line(line, file))
        .next_back();
    if let Some(limit) = latest.filter(|l| l.resets_at > now) {
        hub.set_agent_limit(
            AgentKind::Agy,
            Some(LimitInfo {
                since: limit.since,
                detail: Some(limit.detail),
                auto_resume: None,
                resets_at: Some(limit.resets_at),
            }),
        );
    }
}
