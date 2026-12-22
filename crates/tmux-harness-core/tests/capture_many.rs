//! Batched captures against an isolated tmux server: one process for several
//! panes, and a pane that closed meanwhile does not lose the others.
//!
//! This file holds a single test because it points `$TMUX` at its own server
//! for the whole process.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use tmux_harness_core::tmux::{
    capture_plain, capture_plain_many, capture_screens_many, plain_of_raw, tail_rows,
};

fn tmux(socket: &Path, args: &[&str]) -> String {
    let out = Command::new("tmux")
        .arg("-S")
        .arg(socket)
        .args(["-f", "/dev/null"])
        .args(args)
        .env_remove("TMUX")
        .output()
        .unwrap();
    assert!(out.status.success(), "tmux {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn wait_for(socket: &Path, pane: &str, needle: &str) {
    for _ in 0..100 {
        if tmux(socket, &["capture-pane", "-p", "-t", pane]).contains(needle) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{pane} never showed {needle}");
}

struct KillServer<'a> {
    tmux: &'a str,
    socket: &'a Path,
}

impl Drop for KillServer<'_> {
    fn drop(&mut self) {
        let _ = Command::new(self.tmux)
            .arg("-S")
            .arg(self.socket)
            .arg("kill-server")
            .env_remove("TMUX")
            .output();
    }
}

#[test]
fn several_panes_in_one_call() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("t.sock");
    let shell = |word: &str| format!("echo {word}; sleep 600");
    let a = tmux(
        &socket,
        &[
            "new-session",
            "-d",
            "-x",
            "80",
            "-y",
            "10",
            "-P",
            "-F",
            "#{pane_id}",
            &shell("alpha"),
        ],
    );
    let b = tmux(
        &socket,
        &[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            &shell("bravo"),
        ],
    );
    let c = tmux(
        &socket,
        &[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            &shell("charlie"),
        ],
    );
    for (pane, word) in [(&a, "alpha"), (&b, "bravo"), (&c, "charlie")] {
        wait_for(&socket, pane, word);
    }
    // A `tmux` in front of the real one that counts its invocations
    let log = dir.path().join("spawns");
    let bin = dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let real = String::from_utf8(
        Command::new("sh")
            .args(["-c", "command -v tmux"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let _cleanup = KillServer {
        tmux: real.trim(),
        socket: &socket,
    };
    let shim = bin.join("tmux");
    let hang_all = dir.path().join("hang-all");
    let hang_single = dir.path().join("hang-single");
    let flood = dir.path().join("flood");
    let stub = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/stubs/fake_tmux.sh"
    );
    std::fs::write(
        &shim,
        format!(
            r#"#!/bin/sh
printf 'x\n' >> "{log}"
if [ -f "{hang_all}" ]; then TMUX_STUB_MODE=hang exec "{stub}" "$@"; fi
if [ -f "{flood}" ]; then TMUX_STUB_MODE=flood exec "{stub}" "$@"; fi
if [ -f "{hang_single}" ]; then
  count=0
  for arg do
    if [ "$arg" = capture-pane ]; then count=$((count + 1)); fi
  done
  if [ "$count" -eq 1 ]; then TMUX_STUB_MODE=hang exec "{stub}" "$@"; fi
fi
exec "{real}" "$@"
"#,
            log = log.display(),
            hang_all = hang_all.display(),
            hang_single = hang_single.display(),
            flood = flood.display(),
            real = real.trim()
        ),
    )
    .unwrap();
    Command::new("chmod").arg("+x").arg(&shim).status().unwrap();
    let spawns = || std::fs::read_to_string(&log).map_or(0, |s| s.lines().count());
    // SAFETY: the only test of this process, and nothing else reads the
    // environment concurrently.
    unsafe {
        std::env::set_var("TMUX", format!("{},0,0", socket.display()));
        std::env::set_var(
            "PATH",
            format!(
                "{}:{}",
                bin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        );
    }

    let ask = |panes: &[&String]| -> Vec<(String, u32)> {
        panes.iter().map(|p| ((*p).clone(), 20)).collect()
    };
    let got = capture_plain_many(&ask(&[&a, &b, &c]));
    assert_eq!(spawns(), 1, "three panes, one tmux process");
    assert_eq!(got.len(), 3);
    assert!(got[&a].contains("alpha") && !got[&a].contains("bravo"));
    assert!(got[&b].contains("bravo"));
    assert!(got[&c].contains("charlie"));
    assert_eq!(
        got[&a],
        capture_plain(&a, 20).unwrap(),
        "same text as a single capture"
    );

    // SGR captures: one process, the cursor with them, and the plain text
    // derived from them is the plain capture
    let d = tmux(
        &socket,
        &[
            "new-window",
            "-d",
            "-P",
            "-F",
            "#{pane_id}",
            "printf '\\033[1;31mred\\033[0m plain\\n\\033[44mblue bg   \\033[0m\\nend  \\n'; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do echo row$i; done; sleep 600",
        ],
    );
    wait_for(&socket, &d, "row15");
    let before = spawns();
    let screens = capture_screens_many(&ask(&[&a, &d, &c]));
    assert_eq!(spawns() - before, 1, "three panes, one tmux process");
    assert_eq!(screens.len(), 3);
    for pane in [&a, &c, &d] {
        assert_eq!(
            plain_of_raw(&screens[pane].raw),
            capture_plain(pane, 20).unwrap(),
            "SGR stripped = plain capture of {pane}"
        );
    }
    assert!(screens[&d].raw.contains("\x1b["), "carries the SGR");
    let cursor = screens[&d].cursor.expect("cursor");
    assert_eq!(cursor.pane_height, 10);
    // A shorter capture is the tail of a longer one
    let long = capture_screens_many(&[(d.clone(), 60), (a.clone(), 60)]);
    let short_raw = tmux(&socket, &["capture-pane", "-e", "-p", "-t", &d, "-S", "-4"]);
    assert_eq!(
        tail_rows(&long[&d].raw, 4, Some(cursor.pane_height)).trim_end(),
        short_raw.trim_end()
    );

    // A pane gone in the middle: do not recapture the successful first pane.
    let gone = "%999".to_string();
    let before = spawns();
    let got = capture_plain_many(&ask(&[&a, &gone, &c]));
    assert!(got[&a].contains("alpha"));
    assert!(got[&c].contains("charlie"));
    assert!(!got.contains_key(&gone));
    assert_eq!(spawns() - before, 3, "batch, missing pane, remaining pane");
    let before = spawns();
    let got = capture_screens_many(&ask(&[&a, &gone, &c]));
    assert!(got[&a].raw.contains("alpha"));
    assert!(got[&c].raw.contains("charlie"));
    assert!(!got.contains_key(&gone));
    assert_eq!(
        spawns() - before,
        3,
        "SGR batch also retains completed captures"
    );

    // If even one per-pane retry hangs, keep the good capture and stop.
    std::fs::write(&hang_single, "").unwrap();
    let before = spawns();
    let start = Instant::now();
    let got = capture_plain_many(&ask(&[&a, &gone, &c]));
    assert_eq!(got.len(), 1);
    assert!(got[&a].contains("alpha"));
    assert_eq!(spawns() - before, 2);
    assert!(start.elapsed() < Duration::from_secs(8));
    std::fs::remove_file(hang_single).unwrap();

    // If the entire server is hung, never fan the batch out into single calls.
    std::fs::write(&hang_all, "").unwrap();
    let before = spawns();
    let start = Instant::now();
    assert!(capture_plain_many(&ask(&[&a, &b, &c])).is_empty());
    assert_eq!(spawns() - before, 1);
    assert!(start.elapsed() < Duration::from_secs(8));
    let before = spawns();
    let start = Instant::now();
    assert!(capture_screens_many(&ask(&[&a, &b, &c])).is_empty());
    assert_eq!(spawns() - before, 1);
    assert!(start.elapsed() < Duration::from_secs(8));
    std::fs::remove_file(hang_all).unwrap();

    // An output cap is also a reason not to amplify the request.
    std::fs::write(&flood, "").unwrap();
    let before = spawns();
    assert!(capture_plain_many(&ask(&[&a, &b, &c])).is_empty());
    assert_eq!(spawns() - before, 1);
}
