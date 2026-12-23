//! `tmux-harness status`: how the daemon is doing.

use std::fmt::Write;

use serde_json::Value;

/// `90061` seconds as `1d 1h`: the two largest units.
fn span(seconds: u64) -> String {
    let units = [("d", 86400), ("h", 3600), ("m", 60), ("s", 1)];
    let mut left = seconds;
    let mut parts = Vec::new();
    for (name, size) in units {
        if left / size > 0 || (size == 1 && parts.is_empty()) {
            parts.push(format!("{}{name}", left / size));
        }
        left %= size;
    }
    parts.truncate(2);
    parts.join(" ")
}

fn number(v: &Value) -> u64 {
    v.as_u64().unwrap_or(0)
}

/// Whether all is well, and the lines to print.
pub fn render(s: &Value) -> (bool, String) {
    let ok = s["ok"].as_bool().unwrap_or(false);
    let mut out = String::new();
    let mut line = |name: &str, text: String| {
        let _ = writeln!(out, "{name:<10} {text}");
    };
    let text = |v: &Value| v.as_str().unwrap_or("?").to_string();
    line("state", if ok { "ok" } else { "NOT OK" }.into());
    let revision = s["revision"].as_str().map(|r| format!(" ({r})"));
    line(
        "daemon",
        format!(
            "{}{} on {}, pid {}, up {}",
            text(&s["version"]),
            revision.unwrap_or_default(),
            text(&s["host"]),
            number(&s["pid"]),
            span(number(&s["uptimeSeconds"]))
        ),
    );
    let registry = match s["registryAgeSeconds"].as_u64() {
        Some(age) => format!("last pass {} ago", span(age)),
        None => "no pass yet".into(),
    };
    line("registry", registry);
    let tmux = match s["tmux"].as_str() {
        Some("ok") => "answers".into(),
        Some("none") => "no server".into(),
        Some("stale") => format!(
            "NO ANSWER for {}, the sessions are the last known ones",
            span(number(&s["staleSeconds"]))
        ),
        _ => "not asked yet".into(),
    };
    line("tmux", tmux);
    for (name, agent) in s["agents"].as_object().into_iter().flatten() {
        let sessions = number(&agent["sessions"]);
        let mut text = format!("{sessions} session{}", if sessions == 1 { "" } else { "s" });
        if let Some(connected) = agent["connected"].as_u64() {
            let _ = write!(text, ", {connected} through its server");
        }
        line(name, text);
    }
    for told in s["states"].as_array().into_iter().flatten() {
        let ago = told["secondsAgo"].as_u64();
        let ago = ago.map_or(String::new(), |n| format!(", {} ago", span(n)));
        line(
            &format!("  {}", text(&told["pane"])),
            format!(
                "{} {}, says {}{ago}",
                text(&told["agent"]),
                text(&told["state"]),
                text(&told["source"])
            ),
        );
    }
    let mut resources = vec![format!("{} event clients", number(&s["eventClients"]))];
    if let Some(bytes) = s["memoryBytes"].as_u64() {
        resources.push(format!("{} MiB", bytes / (1024 * 1024)));
    }
    for (field, name) in [("threads", "threads"), ("openFiles", "open files")] {
        if let Some(n) = s[field].as_u64() {
            resources.push(format!("{n} {name}"));
        }
    }
    line("uses", resources.join(", "));
    for name in s["failedWorkers"].as_array().into_iter().flatten() {
        line("FAILED", format!("{} does not run", text(name)));
    }
    for (name, n) in s["workerRestarts"].as_object().into_iter().flatten() {
        line("restarted", format!("{name}, {} times", number(n)));
    }
    for (name, f) in s["passFailures"].as_object().into_iter().flatten() {
        let (total, row) = (number(&f["total"]), number(&f["consecutive"]));
        line("failures", format!("{name}: {total}, {row} in a row now"));
    }
    for l in s["logged"].as_array().into_iter().flatten() {
        let (level, at) = (text(&l["level"]).to_lowercase(), text(&l["at"]));
        line(
            "logged",
            format!("{} times {level} at {at}", number(&l["count"])),
        );
    }
    if let Some(methods) = s["unknownCodexMethods"].as_array() {
        let names: Vec<String> = methods.iter().map(text).collect();
        line(
            "codex",
            format!("newer than this daemon: {}", names.join(", ")),
        );
    }
    (ok, out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn spans() {
        let of: Vec<String> = [0, 59, 61, 3600, 90061].into_iter().map(span).collect();
        assert_eq!(of, ["0s", "59s", "1m 1s", "1h", "1d 1h"]);
    }

    #[test]
    fn says_what_is_wrong_and_only_that() {
        let mut status = json!({
            "ok": true, "version": "0.1.0", "revision": "abc1234", "host": "h", "pid": 7,
            "uptimeSeconds": 61, "registryAgeSeconds": 1, "tmux": "ok", "eventClients": 2,
            "memoryBytes": 30 * 1024 * 1024, "threads": 9, "openFiles": 40,
            "agents": {"claude": {"sessions": 1}, "codex": {"sessions": 2, "connected": 1}},
            "states": [
                {"pane": "%1", "agent": "claude", "state": "working", "source": "hook", "secondsAgo": 61},
                {"pane": "%2", "agent": "codex", "state": "idle", "source": "restored"},
            ],
        });
        let (ok, text) = render(&status);
        assert!(ok);
        assert_eq!(
            text,
            "state      ok\n\
             daemon     0.1.0 (abc1234) on h, pid 7, up 1m 1s\n\
             registry   last pass 1s ago\n\
             tmux       answers\n\
             claude     1 session\n\
             codex      2 sessions, 1 through its server\n\
             \x20 %1       claude working, says hook, 1m 1s ago\n\
             \x20 %2       codex idle, says restored\n\
             uses       2 event clients, 30 MiB, 9 threads, 40 open files\n"
        );
        status["ok"] = false.into();
        status["tmux"] = "stale".into();
        status["staleSeconds"] = 12.into();
        status["failedWorkers"] = json!(["codex"]);
        status["workerRestarts"] = json!({"codex": 3});
        status["logged"] = json!([{"at": "src/a.rs:7", "level": "WARN", "count": 9}]);
        status["passFailures"] = json!({"agy": {"total": 4, "consecutive": 0}});
        let (ok, text) = render(&status);
        assert!(!ok);
        for part in [
            "NOT OK",
            "NO ANSWER for 12s",
            "codex does not run",
            "codex, 3 times",
            "9 times warn at src/a.rs:7",
            "agy: 4, 0 in a row now",
        ] {
            assert!(text.contains(part), "{part} in {text}");
        }
    }
}
