//! `tmux-harness osc-tap`: the reader of a `pipe-pane -O` tap. It blocks on the pane's output, so
//! an idle pane costs nothing; only a changed OSC 7501 status is sent to the daemon, as an
//! `OscState` event on the hook endpoint.

use std::io::Read;
use std::path::PathBuf;

use serde_json::json;
use tmux_harness_core::osc7501::{OscParser, OscReport};

use crate::hook::{report, socket_path};

pub fn run(pane: &str, socket: Option<PathBuf>) {
    let socket = socket.or_else(|| {
        socket_path(
            None,
            std::env::var("XDG_RUNTIME_DIR").ok().as_deref(),
            std::env::var("TMUX").ok().as_deref(),
        )
    });
    let Some(socket) = socket else {
        return;
    };
    let mut parser = OscParser::default();
    let mut last: Option<OscReport> = None;
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        for r in parser.feed(&buf[..n]) {
            if last.as_ref() == Some(&r) {
                continue;
            }
            let event = json!({
                "hook_event_name": "OscState",
                "state": r.status.as_str(),
                "kind": r.kind,
                "message": r.message,
                "title": r.title,
            });
            last = Some(r);
            let _ = report(&socket, pane, &event);
        }
    }
}
