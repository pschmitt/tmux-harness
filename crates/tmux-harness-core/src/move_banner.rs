//! What a tmux window shows while its conversation moves to another host: a
//! line above the agent's pane, and from the copy on no input for it.
//!
//! What was there before is noted in tmux's own options, so that it is put
//! back also by a daemon that has just started. See "While it moves" in
//! `docs/design.md`.

use crate::run::{Tmux, TmuxError};

/// On the pane: what the line says, the move's state, and that we took the input.
const TEXT: &str = "@tmux_harness_moving";
const STATE: &str = "@tmux_harness_move";
const LOCK: &str = "@tmux_harness_move_lock";
/// On the window: its own values before (`=VALUE`, or `-` for none), and the
/// format the other panes of the window go on with.
const STATUS_WAS: &str = "@tmux_harness_border_status_was";
const FORMAT_WAS: &str = "@tmux_harness_border_format_was";
const FORMAT: &str = "@tmux_harness_border_format";
const BANNER: &str = "#{?#{@tmux_harness_moving},#[fg=black#,bg=yellow] #{@tmux_harness_moving} #[default],#{E:@tmux_harness_border_format}}";

/// A pane that is marked as moving.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark {
    pub pane: String,
    pub window: String,
    pub state: String,
}

fn ask(args: &[&str]) -> Result<String, TmuxError> {
    let out = Tmux::write(args.iter().copied()).run()?;
    Ok(out.stdout.trim_end_matches('\n').to_string())
}

/// Several commands as one.
fn run(commands: &[Vec<&str>]) -> Result<(), TmuxError> {
    // tmux takes a `;` at the end of a word for the end of the command
    let escaped: Vec<Vec<String>> = commands
        .iter()
        .map(|c| c.iter().map(|w| literal(w)).collect())
        .collect();
    let mut args: Vec<&str> = Vec::new();
    for command in &escaped {
        if !args.is_empty() {
            args.push(";");
        }
        args.extend(command.iter().map(String::as_str));
    }
    ask(&args).map(drop)
}

fn literal(word: &str) -> String {
    match word.strip_suffix(';') {
        Some(rest) => format!("{rest}\\;"),
        None => word.to_string(),
    }
}

/// Shows `text` above the pane, notes `state` there, and takes its input or
/// gives it back. Doing it again changes nothing but the text.
pub fn show(pane: &str, text: &str, state: &str, lock: bool) -> Result<(), TmuxError> {
    let now = ask(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{window_id}\t#{@tmux_harness_border_status_was}\t#{@tmux_harness_move_lock}\t#{pane_input_off}",
    ])?;
    let fields: Vec<&str> = now.split('\t').collect();
    let [window, prepared, locked, off] = fields[..] else {
        return Err(TmuxError::Failed("tmux answered something else".into()));
    };
    // Neither a colour of its own nor another line
    let text = text.replace(['#', '\n', '\t'], " ");
    let mut commands = vec![
        vec!["set-option", "-p", "-t", pane, STATE, state],
        vec!["set-option", "-p", "-t", pane, TEXT, &text],
    ];
    let (status, format, shown, on);
    if prepared.is_empty() {
        let own = |name| ask(&["show-options", "-wqv", "-t", window, name]);
        let any = |name| ask(&["show-options", "-wqvA", "-t", window, name]);
        let was = |value: String| {
            if value.is_empty() {
                "-".to_string()
            } else {
                format!("={value}")
            }
        };
        status = was(own("pane-border-status")?);
        format = was(own("pane-border-format")?);
        shown = any("pane-border-format")?;
        on = any("pane-border-status")?;
        commands.push(vec!["set-option", "-w", "-t", window, FORMAT, &shown]);
        commands.push(vec!["set-option", "-w", "-t", window, FORMAT_WAS, &format]);
        commands.push(vec!["set-option", "-w", "-t", window, STATUS_WAS, &status]);
        commands.push(vec![
            "set-option",
            "-w",
            "-t",
            window,
            "pane-border-format",
            BANNER,
        ]);
        if !matches!(on.as_str(), "top" | "bottom") {
            commands.push(vec![
                "set-option",
                "-w",
                "-t",
                window,
                "pane-border-status",
                "top",
            ]);
        }
    }
    if lock && locked.is_empty() && off != "1" {
        // Noted first: whatever happens then, it is given back
        commands.push(vec!["set-option", "-p", "-t", pane, LOCK, "1"]);
        commands.push(vec!["select-pane", "-d", "-t", pane]);
    } else if !lock && !locked.is_empty() {
        commands.push(vec!["select-pane", "-e", "-t", pane]);
        commands.push(vec!["set-option", "-pu", "-t", pane, LOCK]);
    }
    run(&commands)
}

/// Puts everything back as it was. The pane may be gone, or in another window.
pub fn hide(pane: &str, window: &str) {
    let locked = ask(&["show-options", "-pqv", "-t", pane, LOCK]);
    if locked.is_ok_and(|v| !v.is_empty()) {
        // By itself: the options must not keep it from happening
        let _ = ask(&["select-pane", "-e", "-t", pane]);
    }
    let _ = run(&[
        vec!["set-option", "-pu", "-t", pane, LOCK],
        vec!["set-option", "-pu", "-t", pane, TEXT],
        vec!["set-option", "-pu", "-t", pane, STATE],
    ]);
    restore_window(window);
}

/// The border as it was, once no pane of the window moves any more.
fn restore_window(window: &str) {
    let format = format!("#{{{STATE}}}");
    let Ok(panes) = ask(&["list-panes", "-t", window, "-F", &format]) else {
        return;
    };
    if panes.lines().any(|state| !state.is_empty()) {
        return;
    }
    let mut commands = Vec::new();
    let noted = [
        ("pane-border-status", STATUS_WAS),
        ("pane-border-format", FORMAT_WAS),
    ]
    .map(|(name, note)| {
        let was = ask(&["show-options", "-wqv", "-t", window, note]);
        (name, was.unwrap_or_default())
    });
    if noted.iter().all(|(_, was)| was.is_empty()) {
        return;
    }
    for (name, was) in &noted {
        match was.strip_prefix('=') {
            Some(value) => commands.push(vec!["set-option", "-w", "-t", window, name, value]),
            None => commands.push(vec!["set-option", "-wu", "-t", window, name]),
        }
    }
    for note in [FORMAT, FORMAT_WAS, STATUS_WAS] {
        commands.push(vec!["set-option", "-wu", "-t", window, note]);
    }
    let _ = run(&commands);
}

/// The panes that are marked as moving. Also puts back the border of windows
/// whose moving pane is gone.
pub fn marks() -> Vec<Mark> {
    let format = format!("#{{pane_id}}\t#{{window_id}}\t#{{{STATE}}}\t#{{{STATUS_WAS}}}");
    let Ok(all) = ask(&["list-panes", "-a", "-F", &format]) else {
        return Vec::new();
    };
    let rows: Vec<Vec<&str>> = all.lines().map(|l| l.split('\t').collect()).collect();
    let mut marks = Vec::new();
    for row in &rows {
        let [pane, window, state, was] = row[..] else {
            continue;
        };
        if !state.is_empty() {
            marks.push(Mark {
                pane: pane.into(),
                window: window.into(),
                state: state.into(),
            });
        } else if !was.is_empty() {
            restore_window(window);
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_semicolon_at_the_end_is_no_end() {
        assert_eq!(literal("a;b;"), "a;b\\;");
        assert_eq!(literal("a;b"), "a;b");
    }
}
