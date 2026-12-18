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

/// The kitty user variable that names the host whose tmux a window shows.
/// `tmux-harness kitty-mark` sets it from that host's tmux hooks.
pub const USER_VAR: &str = "harness_host";

/// The kitty match for the window whose `harness_host` user variable is
/// exactly `host` (kitty takes the key and the value as regexes).
pub fn match_expression(host: &str) -> String {
    format!("var:^{USER_VAR}$=^{}$", regex_escape(host))
}

/// The escape sequence that sets (`Some`) or clears (`None`) the
/// `harness_host` user variable of the kitty window it is written to:
/// `OSC 1337 ; SetUserVar=harness_host=BASE64 BEL`. Terminals without user
/// variables ignore it.
pub fn user_var_sequence(host: Option<&str>) -> Vec<u8> {
    match host {
        Some(h) => format!(
            "\x1b]1337;SetUserVar={USER_VAR}={}\x07",
            base64(h.as_bytes())
        ),
        None => format!("\x1b]1337;SetUserVar={USER_VAR}\x07"),
    }
    .into_bytes()
}

/// Standard base64 with padding.
fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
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
            focus_sequence("var:x"),
            b"\x1bP@kitty-cmd{\"cmd\":\"focus-window\",\"no_response\":true,\"payload\":{\"match\":\"var:x\"},\"version\":[0,14,2]}\x1b\\"
                .to_vec()
        );
    }

    #[test]
    fn matches_the_user_variable_exactly() {
        assert_eq!(
            match_expression("build.1+x"),
            "var:^harness_host$=^build\\.1\\+x$"
        );
    }

    #[test]
    fn sets_and_clears_the_user_variable() {
        assert_eq!(
            user_var_sequence(Some("rofl-wiit-01")),
            b"\x1b]1337;SetUserVar=harness_host=cm9mbC13aWl0LTAx\x07"
        );
        assert_eq!(
            user_var_sequence(None),
            b"\x1b]1337;SetUserVar=harness_host\x07"
        );
    }

    #[test]
    fn base64_pads() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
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
        write_to_tty(&tty, &focus_sequence("var:x")).unwrap();
        assert_eq!(std::fs::read(&tty).unwrap(), focus_sequence("var:x"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
