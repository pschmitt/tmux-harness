//! `tmux-harness kitty-mark`: the kitty user variable written to a tty.

use std::process::Command;

fn mark(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_tmux-harness"))
        .arg("kitty-mark")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn sets_and_clears_the_variable() {
    let dir = std::env::temp_dir().join(format!("tmuxh-kmark-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tty = dir.join("tty");
    std::fs::write(&tty, b"").unwrap();
    let t = tty.to_str().unwrap();

    let out = mark(&["--tty", t, "--host", "build"]);
    assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty());
    assert_eq!(
        std::fs::read(&tty).unwrap(),
        b"\x1b]1337;SetUserVar=harness_host=YnVpbGQ=\x07"
    );

    std::fs::write(&tty, b"").unwrap();
    assert!(mark(&["--tty", t]).status.success());
    assert_eq!(
        std::fs::read(&tty).unwrap(),
        b"\x1b]1337;SetUserVar=harness_host\x07"
    );

    // A missing tty (a client already gone) is silent success, and nothing
    // is created.
    let gone = dir.join("gone");
    let out = mark(&["--tty", gone.to_str().unwrap(), "--host", "build"]);
    assert!(out.status.success() && out.stderr.is_empty());
    assert!(!gone.exists());
    let _ = std::fs::remove_dir_all(dir);
}
