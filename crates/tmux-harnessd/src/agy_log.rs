//! agy's usage limit from its own log (`~/.gemini/antigravity-cli/log`), the structured
//! source agy has for it (see `tmux_harness_core::agy_log`). The directory is watched; on a
//! change only the new bytes of the changed log are read. While agy is quiet, a look every
//! five minutes whether the directory is still the same one is all that runs.
//! A window also logs which conversation it shows; a new one is looked up at once.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, SystemTime};

use notify::{EventKind, RecursiveMode, Watcher};
use tmux_harness_core::agy_log::{limit_from_line, shown_conversation, year_of};
use tmux_harness_core::model::{AgentKind, LimitInfo};

use crate::hub::Hub;

/// Logs older than this hold no limit that still applies (agy's longest window is 5 hours).
const RECENT: Duration = Duration::from_secs(6 * 3600);
/// How often to look whether the directory is (still) there.
const CHECK: Duration = Duration::from_secs(300);

pub fn spawn(hub: Arc<Hub>) {
    let Ok(home) = std::env::var("HOME") else {
        return;
    };
    let dir = Path::new(&home).join(".gemini/antigravity-cli/log");
    let spawned = std::thread::Builder::new()
        .name("harness-agy-log".into())
        .spawn(move || keep_watching(&hub, &dir));
    if let Err(e) = spawned {
        tracing::warn!("cannot start the agy log watcher: {e}");
    }
}

/// Watches the directory whenever there is one: agy may be installed later, or
/// make it anew.
fn keep_watching(hub: &Hub, dir: &Path) {
    let mut offsets = HashMap::new();
    let mut said = String::new();
    loop {
        if dir.is_dir() {
            let run = std::panic::AssertUnwindSafe(|| run(hub, dir, &mut offsets, CHECK));
            let error = match std::panic::catch_unwind(run) {
                Ok(Ok(())) => String::new(),
                Ok(Err(e)) => e.to_string(),
                Err(_) => "panicked".into(),
            };
            // The same trouble is told once
            if !error.is_empty() && error != said {
                tracing::warn!("cannot watch agy's log: {error}");
            }
            said = error;
        }
        std::thread::sleep(CHECK);
    }
}

/// The directory's identity: another one under the same name is not watched.
fn identity(dir: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(dir).ok()?;
    Some((meta.dev(), meta.ino()))
}

/// Watches `dir` until it is gone or another one, which it looks for every `check`.
fn run(
    hub: &Hub,
    dir: &Path,
    offsets: &mut HashMap<PathBuf, u64>,
    check: Duration,
) -> notify::Result<()> {
    let watched = identity(dir);
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(event) = res
            && matches!(event.kind, EventKind::Modify(_) | EventKind::Create(_))
        {
            let _ = tx.send(event.paths);
        }
    })?;
    watcher.watch(dir, RecursiveMode::NonRecursive)?;
    // A limit hit before the daemon started still holds until it resets
    if let Ok(entries) = std::fs::read_dir(dir) {
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let recent = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| now.duration_since(t).unwrap_or_default() < RECENT);
            if recent {
                read_new(hub, &entry.path(), offsets);
            } else if let Ok(m) = entry.metadata() {
                offsets.insert(entry.path(), m.len());
            }
        }
    }
    loop {
        match rx.recv_timeout(check) {
            Ok(paths) => {
                for path in paths {
                    read_new(hub, &path, offsets);
                }
            }
            Err(RecvTimeoutError::Timeout) if identity(dir) == watched => {}
            Err(_) => return Ok(()),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_directory_made_anew_is_watched_again() {
        let dir = std::env::temp_dir().join(format!("harness-agy-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (done, ended) = std::sync::mpsc::channel();
        let watched = dir.clone();
        std::thread::spawn(move || {
            let check = Duration::from_millis(50);
            let result = run(&Hub::new(), &watched, &mut HashMap::new(), check);
            let _ = done.send(result.is_ok());
        });
        // As long as it is there, the watch goes on
        assert!(ended.recv_timeout(Duration::from_millis(500)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(ended.recv_timeout(Duration::from_secs(10)).unwrap());
    }
}
