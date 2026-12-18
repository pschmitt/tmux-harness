//! Focusing the kitty window of another host. kitty (with
//! `allow_remote_control` enabled) accepts remote-control commands as escape
//! sequences that arrive through the terminal, also through ssh. The picker
//! writes one to its tmux client's tty: that bypasses tmux and reaches the
//! kitty the client runs in, and only that one. Nothing waits for a reply.

use std::io::Write;
use std::path::Path;

use tmux_harness_core::config::Enter;

/// The protocol version in the command; kitty rejects only a newer
/// major.minor than its own, and `focus-window` exists since 0.14.
const VERSION: [u32; 3] = [0, 14, 2];

/// Whether a client's terminal is kitty (`#{client_termname}` is
/// `xterm-kitty`; `#{client_termtype}` is the name and version it reports).
pub fn is_kitty(termname: &str, termtype: &str) -> bool {
    let has = |s: &str| s.to_ascii_lowercase().contains("kitty");
    has(termname) || has(termtype)
}

/// Whether to ask kitty to focus the host's window: only when asked for
/// (`enter = "kitty"`) and the picker's own client is kitty.
pub fn use_kitty(enter: Enter, client_is_kitty: bool) -> bool {
    enter == Enter::Kitty && client_is_kitty
}

/// Escapes the characters that are special in a (Python) regular expression.
fn regex_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if "\\.^$*+?{}[]|()".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// The kitty `cmdline:` regex that matches a window whose foreground process
/// is an ssh (or mosh, or `kitten ssh`) to one of `names`. A name matches as
/// a whole word, also as the start of a domain (`build` matches
/// `build.example.net`) and after a `user@`.
pub fn match_expression(names: &[String]) -> String {
    let mut alts: Vec<String> = Vec::new();
    for n in names.iter().filter(|n| !n.is_empty()) {
        let e = regex_escape(n);
        if !alts.contains(&e) {
            alts.push(e);
        }
    }
    format!(
        "cmdline:(^|[\\s/])(ssh|mosh|mosh-client|kitten\\s+ssh)\\s.*(?<![\\w.-])({})(?![\\w-])",
        alts.join("|")
    )
}

/// The names a terminal window may show a host under: its name, the host
/// part of the ssh destination, and the configured aliases.
pub fn host_names(name: &str, dest: &str, aliases: &[String]) -> Vec<String> {
    let dest = dest.rsplit('@').next().unwrap_or(dest);
    let mut v = vec![name.to_string(), dest.to_string()];
    v.extend(aliases.iter().cloned());
    v.dedup();
    v
}

/// The bytes of a `focus-window` command for kitty windows matching `expr`:
/// `ESC P @kitty-cmd JSON ESC \`.
pub fn focus_sequence(expr: &str) -> Vec<u8> {
    let json = serde_json::json!({
        "cmd": "focus-window",
        "version": VERSION,
        "no_response": true,
        "payload": { "match": expr },
    });
    let mut out = b"\x1bP@kitty-cmd".to_vec();
    out.extend(json.to_string().as_bytes());
    out.extend(b"\x1b\\");
    out
}

/// Writes `bytes` to the tty at `path`, which must exist.
pub fn write_to_tty(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    f.write_all(bytes)
        .and_then(|()| f.flush())
        .map_err(|e| format!("cannot write to {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_bytes() {
        assert_eq!(
            focus_sequence("cmdline:x"),
            b"\x1bP@kitty-cmd{\"cmd\":\"focus-window\",\"no_response\":true,\"payload\":{\"match\":\"cmdline:x\"},\"version\":[0,14,2]}\x1b\\"
                .to_vec()
        );
    }

    #[test]
    fn expression_escapes_and_lists_aliases() {
        let names = host_names(
            "build.1",
            "me@build.example.net",
            &["b1".into(), "b1".into()],
        );
        assert_eq!(names, ["build.1", "build.example.net", "b1"]);
        let e = match_expression(&names);
        assert!(e.starts_with("cmdline:"), "{e}");
        assert!(e.contains("(build\\.1|build\\.example\\.net|b1)"), "{e}");
        assert!(!e.contains("b1|b1"), "{e}");
        assert_eq!(
            match_expression(&["a+b".into(), "".into()]),
            "cmdline:(^|[\\s/])(ssh|mosh|mosh-client|kitten\\s+ssh)\\s.*(?<![\\w.-])(a\\+b)(?![\\w-])"
        );
        // dedup of non-adjacent names happens in the expression
        let e = match_expression(&["x".into(), "y".into(), "x".into()]);
        assert!(e.contains("(x|y)"), "{e}");
    }

    #[test]
    fn detects_kitty() {
        assert!(is_kitty("xterm-kitty", ""));
        assert!(is_kitty("xterm-256color", "kitty(0.51.1)"));
        assert!(!is_kitty("xterm-256color", "tmux"));
        assert!(!is_kitty("", ""));
    }

    #[test]
    fn decision_table() {
        for (enter, kitty, want) in [
            (Enter::Window, true, false),
            (Enter::Window, false, false),
            (Enter::Kitty, true, true),
            (Enter::Kitty, false, false),
        ] {
            assert_eq!(use_kitty(enter, kitty), want, "{enter:?} {kitty}");
        }
    }

    #[test]
    fn writes_to_an_existing_file_only() {
        let dir = std::env::temp_dir().join(format!("tmuxh-kitty-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tty = dir.join("tty");
        assert!(write_to_tty(&tty, b"x").is_err(), "no file, no creation");
        std::fs::write(&tty, b"").unwrap();
        write_to_tty(&tty, &focus_sequence("cmdline:x")).unwrap();
        assert_eq!(std::fs::read(&tty).unwrap(), focus_sequence("cmdline:x"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
