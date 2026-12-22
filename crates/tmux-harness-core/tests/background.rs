//! "Run in background" against an isolated tmux server (`tmux -S`, never the user's own) and a
//! stand-in for Claude's foreground tool line, `fixtures/stubs/fake_claude_bg.sh` (run with
//! `bash`). `run_in_background` reaches tmux through `$TMUX`, so this file sets it once, to the
//! private server, before it starts any tmux command; the scenarios run in one test for that
//! reason.

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

use tmux_harness_core::model::AgentKind;
use tmux_harness_core::tmux::send_response;

struct Server {
    dir: PathBuf,
    sock: PathBuf,
    count: u32,
}

impl Server {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("thc-bg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("tmux.sock");
        // Safe here: nothing else runs yet in this test binary.
        unsafe {
            std::env::set_var("TMUX", format!("{},0,0", sock.display()));
        }
        std::fs::write(
            dir.join("fake_claude_bg.sh"),
            include_str!("fixtures/stubs/fake_claude_bg.sh"),
        )
        .unwrap();
        Self {
            dir,
            sock,
            count: 0,
        }
    }

    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .arg("-S")
            .arg(&self.sock)
            .args(["-f", "/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .output()
            .unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A pane running the stub in `mode`; returns its id and the log of Ctrl+B presses.
    fn stub(&mut self, mode: &str) -> (String, PathBuf) {
        self.count += 1;
        let log = self.dir.join(format!("log{}", self.count));
        let cmd = format!(
            "bash {} {} {mode}",
            self.dir.join("fake_claude_bg.sh").display(),
            log.display()
        );
        let pane = self
            .tmux(&[
                "new-session",
                "-d",
                "-x",
                "100",
                "-y",
                "30",
                "-s",
                &format!("s{}", self.count),
                "-P",
                "-F",
                "#{pane_id}",
                &cmd,
            ])
            .trim()
            .to_string();
        let end = Instant::now() + Duration::from_secs(10);
        while !self
            .tmux(&["capture-pane", "-p", "-t", &pane])
            .contains("run in background")
        {
            assert!(Instant::now() < end, "the stub drew nothing");
            std::thread::sleep(Duration::from_millis(50));
        }
        // The stub switches the terminal to raw mode before it draws, nothing to wait for
        (pane, log)
    }
}

fn presses(log: &PathBuf) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .count()
}

#[test]
fn background_presses_ctrl_b_once_or_twice() {
    let mut srv = Server::new();

    // One press is enough
    let (pane, log) = srv.stub("single");
    send_response(&pane, AgentKind::Claude, "background", None, None).unwrap();
    assert_eq!(presses(&log), 1);
    // Nothing runs in the foreground any more: refused, and no key is sent
    let e = send_response(&pane, AgentKind::Claude, "background", None, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("no command"), "{e}");
    assert_eq!(presses(&log), 1);

    // Inside tmux Claude asks to press again
    let (pane, log) = srv.stub("twice");
    if let Err(e) = send_response(&pane, AgentKind::Claude, "background", None, None) {
        let screen = srv.tmux(&["capture-pane", "-p", "-t", &pane]);
        panic!(
            "{e}, {} presses, screen:\n{}",
            presses(&log),
            screen.trim_end()
        );
    }
    assert_eq!(presses(&log), 2);

    // A command that stays in the foreground: two presses at most, then an error
    let (pane, log) = srv.stub("never");
    let e = send_response(&pane, AgentKind::Claude, "background", None, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("still in the foreground"), "{e}");
    assert_eq!(presses(&log), 2);

    // Codex and OpenCode have no such key
    let (pane, log) = srv.stub("single");
    let e = send_response(&pane, AgentKind::Codex, "background", None, None)
        .unwrap_err()
        .to_string();
    assert!(e.contains("only Claude and agy"), "{e}");
    assert_eq!(presses(&log), 0);

    srv.tmux(&["kill-server"]);
}
