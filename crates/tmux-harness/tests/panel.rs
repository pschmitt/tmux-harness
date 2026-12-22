//! End-to-end test of a progress panel's view in a private tmux server.

use std::process::{Command, Stdio};
use std::time::Duration;

/// A private tmux server, killed on drop.
struct Server(String);

impl Server {
    fn tmux(&self, args: &[&str]) -> String {
        let out = Command::new("tmux")
            .args(["-L", &self.0, "-f", "/dev/null"])
            .args(args)
            .env_remove("TMUX")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(out.status.success(), "tmux {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = Command::new("tmux")
            .args(["-L", &self.0, "kill-server"])
            .env_remove("TMUX")
            .status();
    }
}

fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timed out: {what}");
}

#[test]
fn ctrl_c_closes_a_progress_panel() {
    let srv = Server(format!("tmuxh-progress-{}", std::process::id()));
    let agent = srv.tmux(&[
        "new-session",
        "-d",
        "-x",
        "80",
        "-y",
        "40",
        "-P",
        "-F",
        "#{pane_id}",
        "sleep 60",
    ]);
    let env = srv.tmux(&["display-message", "-p", "#{socket_path},#{pid},0"]);
    let progress = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_tmux-harness"))
            .args(["panel", "progress"])
            .args(args)
            .env("TMUX", &env)
            .env("TMUX_PANE", &agent)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let panes = || srv.tmux(&["list-panes", "-a", "-F", "#{pane_id}"]);

    // Once with a step running, once with every step done
    for done in [false, true] {
        let panel = progress(&["--title", "T", "--steps", "Build", "Test"]);
        if done {
            progress(&["done"]);
        }
        let counter = if done { "2/2" } else { "0/2" };
        wait_for("the view draws", || {
            srv.tmux(&["capture-pane", "-p", "-t", &panel])
                .contains(counter)
        });
        // Another key does nothing
        srv.tmux(&["send-keys", "-t", &panel, "x"]);
        std::thread::sleep(Duration::from_millis(300));
        assert!(panes().lines().any(|p| p == panel));

        srv.tmux(&["send-keys", "-t", &panel, "C-c"]);
        wait_for("the pane closes", || panes() == agent);
    }
}
