//! `tmux-harness panel ...`: the panels of an agent, panes the Chat View shows
//! as live views (see `docs/design.md`, "Panels"). Every subcommand but the
//! progress view runs inside the agent's pane (`$TMUX_PANE`) and acts only on
//! that agent's own panels; no daemon is involved, the daemon finds a pane by
//! its `@follow_owner` option and reads what it shows from the pane options
//! `@harness_panel_kind`, `@harness_panel_src` and `@harness_panel_progress`.
//!
//! An agent has at most one panel per kind (`log`, `diff`, `image`, `file`,
//! `progress`); opening one again reuses its pane.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::{Args, Subcommand};
use tmux_harness_core::model::PanelProgress;

use crate::pick::tmux::Tmux;

/// Tells the command that it runs in a panel. One that would take the whole screen can print
/// a stream there instead: tmux keeps no history of the former, so the page and the app
/// could only show the few rows of the pane.
const IN_PANEL: &str = "TMUX_HARNESS_PANEL=1";

#[derive(Subcommand)]
pub enum Action {
    /// Run a command in this agent's log panel: a pane split below the agent's,
    /// without taking the focus, tagged so that the Chat View shows it. The
    /// agent's existing log panel is reused (respawned) instead of stacking
    /// splits. Prints the pane id.
    Open {
        /// The panel's title (default: the command).
        #[arg(long)]
        title: Option<String>,
        /// The command and its arguments.
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Close this agent's log panel, or the panel of another `--kind`
    /// (`all`: every panel of the agent).
    Close {
        #[arg(long, default_value = "log")]
        kind: String,
    },
    /// Show `git diff` (of the agent's working directory) in a diff panel.
    Diff {
        /// The panel's title (default: `git diff`).
        #[arg(long)]
        title: Option<String>,
        /// Arguments for `git diff`, after `--`: `-- --staged`, `-- main...`.
        #[arg(last = true)]
        git_args: Vec<String>,
    },
    /// Show an image in an image panel.
    Image {
        path: String,
        #[arg(long)]
        title: Option<String>,
    },
    /// Show a file in a file panel, `PATH` or `PATH:LINE` (the line is shown
    /// highlighted).
    File {
        target: String,
        #[arg(long)]
        title: Option<String>,
    },
    /// A progress panel: `--title T --steps A B C` creates it, `next`, `set N`
    /// and `done` move it on.
    Progress(ProgressArgs),
    /// The view a progress panel's pane runs (not for direct use).
    #[command(hide = true)]
    ProgressView,
}

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct ProgressArgs {
    /// The panel's title.
    #[arg(long)]
    title: Option<String>,
    /// The steps, in order; the first one starts running.
    #[arg(long, num_args = 1.., value_name = "STEP")]
    steps: Vec<String>,
    #[command(subcommand)]
    cmd: Option<ProgressCmd>,
}

#[derive(Subcommand)]
pub enum ProgressCmd {
    /// End the running step and start the next one.
    Next,
    /// Make step N (1-based) the running one: the steps before it are done,
    /// the ones after it pending.
    Set {
        n: usize,
        /// Rename the step.
        #[arg(long)]
        label: Option<String>,
    },
    /// All steps are done.
    Done,
}

pub fn run(action: Action) -> i32 {
    let tmux = Tmux::default();
    let result = match action {
        Action::ProgressView => progress_view(&tmux),
        action => match std::env::var("TMUX_PANE") {
            Ok(owner) if !owner.is_empty() => {
                let dir = tmux_harness_core::resume::state_dir().join("panels");
                run_owned(&tmux, &owner, &dir, action)
            }
            _ => Err("not inside a tmux pane ($TMUX_PANE is not set)".to_string()),
        },
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tmux-harness: {e}");
            1
        }
    }
}

fn run_owned(tmux: &Tmux, owner: &str, dir: &Path, action: Action) -> Result<(), String> {
    match action {
        Action::Open { title, command } => {
            open(tmux, owner, title.as_deref(), &command).map(|p| println!("{p}"))
        }
        Action::Close { kind } => close(tmux, owner, &kind),
        Action::Diff { title, git_args } => {
            diff(tmux, owner, dir, title.as_deref(), &git_args).map(|p| println!("{p}"))
        }
        Action::Image { path, title } => {
            image(tmux, owner, &path, title.as_deref()).map(|p| println!("{p}"))
        }
        Action::File { target, title } => {
            file(tmux, owner, &target, title.as_deref()).map(|p| println!("{p}"))
        }
        Action::Progress(args) => progress(tmux, owner, args),
        Action::ProgressView => unreachable!("handled by run"),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// An existing panel of an agent.
struct Found {
    pane: String,
    kind: String,
}

/// The panels of the agent pane `owner`. A panel without a kind is a log.
fn panels_of(tmux: &Tmux, owner: &str) -> Result<Vec<Found>, String> {
    // `|` between the fields: tmux prints tabs as `_` without a UTF-8 locale
    let listing = tmux.run(&[
        "list-panes",
        "-a",
        "-F",
        "#{pane_id}|#{@follow_owner}|#{@harness_panel_kind}",
    ])?;
    Ok(listing
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(3, '|');
            let (pane, o, kind) = (f.next()?, f.next()?, f.next()?);
            (o == owner).then(|| Found {
                pane: pane.to_string(),
                kind: if kind.is_empty() { "log" } else { kind }.to_string(),
            })
        })
        .collect())
}

fn find_panel(tmux: &Tmux, owner: &str, kind: &str) -> Result<Option<Found>, String> {
    Ok(panels_of(tmux, owner)?.into_iter().find(|p| p.kind == kind))
}

/// What a panel runs and shows.
struct Spec<'a> {
    kind: &'a str,
    title: &'a str,
    command: &'a [String],
    src: Option<&'a str>,
    progress: Option<&'a str>,
}

/// Opens or reuses the panel of `kind` of `owner`; returns its pane id. A
/// first panel splits below the agent's pane, a further one beside the
/// agent's other panel, so the agent's own pane keeps its size.
fn ensure(tmux: &Tmux, owner: &str, spec: &Spec) -> Result<String, String> {
    if spec.command.is_empty() {
        return Err("no command".into());
    }
    let cmd: Vec<&str> = spec.command.iter().map(String::as_str).collect();
    let panels = panels_of(tmux, owner)?;
    let existing = panels.iter().find(|p| p.kind == spec.kind);
    let pane = match existing {
        Some(p) => {
            // The options first: a command that ends at once must still leave its pane
            tmux.run(&["set-option", "-p", "-t", &p.pane, "remain-on-exit", "on"])?;
            set_options(tmux, &p.pane, owner, spec)?;
            let mut args = vec!["respawn-pane", "-k", "-e", IN_PANEL, "-t", &p.pane, "--"];
            args.extend(&cmd);
            tmux.run(&args)?;
            p.pane.clone()
        }
        None => {
            let (flag, size, target) = match panels.first() {
                Some(other) => ("-h", "50%", other.pane.as_str()),
                None => ("-v", "35%", owner),
            };
            // The pane starts with a placeholder that stays alive, so the options are set
            // before the command runs: one that ends at once (a missing pager, `true`)
            // would otherwise take its pane with it before `remain-on-exit` is on
            let pane = tmux
                .run(&[
                    "split-window",
                    flag,
                    "-d",
                    "-l",
                    size,
                    "-t",
                    target,
                    "-P",
                    "-F",
                    "#{pane_id}",
                    "--",
                    "sleep",
                    "86400",
                ])?
                .trim()
                .to_string();
            tmux.run(&["set-option", "-p", "-t", &pane, "remain-on-exit", "on"])?;
            set_options(tmux, &pane, owner, spec)?;
            let mut args = vec!["respawn-pane", "-k", "-e", IN_PANEL, "-t", &pane, "--"];
            args.extend(&cmd);
            tmux.run(&args)?;
            pane
        }
    };
    tmux.run(&[
        "select-pane",
        "-t",
        &pane,
        "-T",
        &format!("follow: {}", spec.title),
    ])?;
    if spec.progress.is_some() {
        signal(tmux, &pane);
    }
    Ok(pane)
}

fn set_options(tmux: &Tmux, pane: &str, owner: &str, spec: &Spec) -> Result<(), String> {
    tmux.run(&["set-option", "-p", "-t", pane, "@follow_owner", owner])?;
    let set = |name: &str, value: Option<&str>| match value {
        Some(v) => tmux.run(&["set-option", "-p", "-t", pane, name, v]),
        None => tmux.run(&["set-option", "-p", "-u", "-t", pane, name]),
    };
    // No kind is a log
    set(
        "@harness_panel_kind",
        (spec.kind != "log").then_some(spec.kind),
    )?;
    set("@harness_panel_src", spec.src)?;
    set("@harness_panel_progress", spec.progress)?;
    Ok(())
}

/// Wakes the progress view of `pane`.
fn signal(tmux: &Tmux, pane: &str) {
    let _ = tmux.run(&["wait-for", "-S", &channel(pane)]);
}

fn channel(pane: &str) -> String {
    format!("tmux-harness-progress-{}", pane.trim_start_matches('%'))
}

/// Opens or reuses the log panel of `owner`; returns its pane id.
fn open(
    tmux: &Tmux,
    owner: &str,
    title: Option<&str>,
    command: &[String],
) -> Result<String, String> {
    let title = title.map_or_else(|| command.join(" "), str::to_string);
    ensure(
        tmux,
        owner,
        &Spec {
            kind: "log",
            title: &title,
            command,
            src: None,
            progress: None,
        },
    )
}

/// Kills the panel of `kind` of `owner` (`all`: every panel); no panel is not
/// an error.
fn close(tmux: &Tmux, owner: &str, kind: &str) -> Result<(), String> {
    for p in panels_of(tmux, owner)? {
        if kind == "all" || p.kind == kind {
            tmux.run(&["kill-pane", "-t", &p.pane])?;
        }
    }
    Ok(())
}

fn sh(script: &str, args: &[&str]) -> Vec<String> {
    ["sh", "-c", script, "sh"]
        .into_iter()
        .chain(args.iter().copied())
        .map(String::from)
        .collect()
}

/// The agent's working directory.
fn cwd_of(tmux: &Tmux, owner: &str) -> Result<PathBuf, String> {
    let out = tmux.run(&["display-message", "-p", "-t", owner, "#{pane_current_path}"])?;
    Ok(PathBuf::from(out.trim()))
}

/// `path` made absolute against `base`, and checked to be a file.
fn existing_file(base: &Path, path: &str) -> Result<String, String> {
    let p = Path::new(path);
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    if !abs.is_file() {
        return Err(format!("not a file: {}", abs.display()));
    }
    Ok(abs.to_string_lossy().into_owned())
}

/// The diff of the agent's working directory in a pager. Two files are
/// written (`.diff`, plain, which the Chat View reads from `src`, and `.ansi`,
/// coloured, which the pane pages), each run under a new name so that a new
/// diff changes `src`; the owner's files of earlier runs are removed.
fn diff(
    tmux: &Tmux,
    owner: &str,
    dir: &Path,
    title: Option<&str>,
    git_args: &[String],
) -> Result<String, String> {
    let cwd = cwd_of(tmux, owner)?;
    let git = |color: &str| -> Result<Vec<u8>, String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(&cwd)
            .args(["diff", color])
            .args(git_args)
            .output()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git diff: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(out.stdout)
    };
    let plain = git("--color=never")?;
    let colored = git("--color=always")?;
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let prefix = format!("{}-", owner.trim_start_matches('%'));
    if let Ok(entries) = std::fs::read_dir(dir) {
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let stem = dir.join(format!("{prefix}{}", now()));
    let diff_file = stem.with_extension("diff");
    let ansi_file = stem.with_extension("ansi");
    std::fs::write(&diff_file, plain).map_err(|e| e.to_string())?;
    std::fs::write(&ansi_file, colored).map_err(|e| e.to_string())?;
    let (diff_s, ansi_s) = (
        diff_file.to_string_lossy().into_owned(),
        ansi_file.to_string_lossy().into_owned(),
    );
    let command = sh(
        r#"if [ -s "$1" ]; then if command -v less >/dev/null; then exec less -R "$1"; else exec cat "$1"; fi; else echo "(no changes)"; exec tail -f /dev/null; fi"#,
        &[&ansi_s],
    );
    ensure(
        tmux,
        owner,
        &Spec {
            kind: "diff",
            title: title.unwrap_or("git diff"),
            command: &command,
            src: Some(&diff_s),
            progress: None,
        },
    )
}

fn image(tmux: &Tmux, owner: &str, path: &str, title: Option<&str>) -> Result<String, String> {
    let src = existing_file(&cwd_of(tmux, owner)?, path)?;
    let command = sh(
        r#"f="$1"; if command -v timg >/dev/null; then timg "$f"; elif command -v chafa >/dev/null; then chafa "$f"; else printf '%s\n' "$f"; fi; exec tail -f /dev/null"#,
        &[&src],
    );
    let name = Path::new(&src)
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    ensure(
        tmux,
        owner,
        &Spec {
            kind: "image",
            title: title.unwrap_or(&name),
            command: &command,
            src: Some(&src),
            progress: None,
        },
    )
}

/// `PATH` or `PATH:LINE`.
fn split_line(target: &str) -> (&str, Option<u32>) {
    match target.rsplit_once(':') {
        Some((path, n)) if !path.is_empty() => match n.parse::<u32>() {
            Ok(line) if line > 0 => (path, Some(line)),
            _ => (target, None),
        },
        _ => (target, None),
    }
}

fn file(tmux: &Tmux, owner: &str, target: &str, title: Option<&str>) -> Result<String, String> {
    // A file whose name ends in `:digits` wins over a line number
    let cwd = cwd_of(tmux, owner)?;
    let (path, line) = match existing_file(&cwd, target) {
        Ok(abs) => (abs, None),
        Err(e) => {
            let (p, line) = split_line(target);
            match line {
                Some(_) => (existing_file(&cwd, p)?, line),
                None => return Err(e),
            }
        }
    };
    let src = match line {
        Some(n) => format!("{path}:{n}"),
        None => path.clone(),
    };
    let n = line.map(|n| n.to_string()).unwrap_or_default();
    let command = sh(
        r#"f="$1"; n="$2"; if command -v bat >/dev/null; then exec bat --paging=always --color=always ${n:+--highlight-line "$n"} --pager "less -R ${n:++$n}" "$f"; else exec less ${n:++$n} "$f"; fi"#,
        &[&path, &n],
    );
    let name = Path::new(&path)
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    ensure(
        tmux,
        owner,
        &Spec {
            kind: "file",
            title: title.unwrap_or(&name),
            command: &command,
            src: Some(&src),
            progress: None,
        },
    )
}

/// What a progress panel's pane runs.
#[cfg(not(test))]
fn view_command() -> Result<Vec<String>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(vec![
        exe.to_string_lossy().into_owned(),
        "panel".into(),
        "progress-view".into(),
    ])
}

/// In a test this program is the test runner: it would take the arguments as
/// filters and run the panel tests again, which open such a pane again.
#[cfg(test)]
fn view_command() -> Result<Vec<String>, String> {
    Ok(vec!["sleep".into(), "60".into()])
}

fn progress(tmux: &Tmux, owner: &str, args: ProgressArgs) -> Result<(), String> {
    let Some(cmd) = args.cmd else {
        if args.steps.is_empty() {
            return Err("give the steps: panel progress --title T --steps A B C".into());
        }
        let state = PanelProgress::new(&args.steps, now());
        let json = serde_json::to_string(&state).map_err(|e| e.to_string())?;
        let command = view_command()?;
        let pane = ensure(
            tmux,
            owner,
            &Spec {
                kind: "progress",
                title: args.title.as_deref().unwrap_or("Progress"),
                command: &command,
                src: None,
                progress: Some(&json),
            },
        )?;
        println!("{pane}");
        return Ok(());
    };
    let panel = find_panel(tmux, owner, "progress")?
        .ok_or("no progress panel: start one with `panel progress --title T --steps A B C`")?;
    let mut state = read_progress(tmux, &panel.pane).ok_or("the progress panel has no state")?;
    let t = now();
    match cmd {
        ProgressCmd::Next => state.next(t),
        ProgressCmd::Done => state.set(state.steps.len(), t),
        ProgressCmd::Set { n, label } => {
            if n == 0 || n > state.steps.len() {
                return Err(format!("step {n} of {}", state.steps.len()));
            }
            if let Some(label) = label {
                state.steps[n - 1].label = label;
            }
            state.set(n - 1, t);
        }
    }
    let json = serde_json::to_string(&state).map_err(|e| e.to_string())?;
    tmux.run(&[
        "set-option",
        "-p",
        "-t",
        &panel.pane,
        "@harness_panel_progress",
        &json,
    ])?;
    signal(tmux, &panel.pane);
    Ok(())
}

fn read_progress(tmux: &Tmux, pane: &str) -> Option<PanelProgress> {
    let out = tmux
        .run(&[
            "show-options",
            "-pqv",
            "-t",
            pane,
            "@harness_panel_progress",
        ])
        .ok()?;
    serde_json::from_str(out.trim()).ok()
}

fn duration(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {:02}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// How a progress panel is drawn: the pane width, whether to use colour
/// (`NO_COLOR` off) and the spinner frame.
#[derive(Clone, Copy)]
struct Look {
    width: usize,
    color: bool,
    frame: usize,
}

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
/// The spinner and the redraw while a step runs: 8 frames per second.
const FRAME: Duration = Duration::from_millis(125);
const RESET: &str = "\x1b[0m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const GREEN: &str = "\x1b[32m";
const ACCENT: &str = "\x1b[96m";

/// Wraps `text` in the style `code`, or leaves it alone without colour.
fn paint(look: &Look, code: &str, text: &str) -> String {
    if look.color && !text.is_empty() {
        format!("{code}{text}{RESET}")
    } else {
        text.to_string()
    }
}

/// Cuts `text` to `max` characters, ending in `…` when it was longer.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// The text a progress panel shows. With colour: a bold title, a dim line
/// (`step 3/5 · ~5m 14s left`), a bar of the finished steps and a row per
/// step (`✓` done, a spinner running, `○` pending) with its time right-aligned.
/// Without (`NO_COLOR`): the plain text (`[x] label  10s`).
fn render_progress(title: &str, p: &PanelProgress, now: u64, look: &Look) -> String {
    if look.color {
        render_fancy(title, p, now, look)
    } else {
        render_plain(title, p, now)
    }
}

fn render_fancy(title: &str, p: &PanelProgress, now: u64, look: &Look) -> String {
    let total = p.steps.len();
    let done = p.finished();
    // One column for everything, inside a two-space margin on each side: the
    // bar's counter and the steps' times end at its right edge
    let cw = look.width.saturating_sub(2 * MARGIN.len()).clamp(24, 76);
    let mut lines = vec![paint(look, BOLD, &clip(title, cw))];
    let sub = match p.current {
        Some(c) => {
            let mut sub = format!("step {}/{total}", c + 1);
            if let Some(eta) = p.eta_secs(now).filter(|e| *e >= MIN_ETA) {
                sub += &format!(" · ~{} left", duration(eta));
            }
            sub
        }
        None => {
            let start = p.steps.iter().filter_map(|s| s.started_at).min();
            let end = p.steps.iter().filter_map(|s| s.ended_at).max();
            match (start, end) {
                (Some(s), Some(e)) => format!("done · {}", duration(e.saturating_sub(s))),
                _ => "done".to_string(),
            }
        }
    };
    lines.push(paint(look, DIM, &sub));
    lines.push(String::new());
    // The bar: filled `━` in the accent (green once done), the rest dim `─`
    let counter = format!("{done}/{total}");
    let bar = cw.saturating_sub(counter.len() + 1).max(8);
    let fill = (bar * done).checked_div(total).unwrap_or(0);
    let tint = if p.current.is_none() { GREEN } else { ACCENT };
    lines.push(format!(
        "{}{} {}",
        paint(look, tint, &"━".repeat(fill)),
        paint(look, DIM, &"─".repeat(bar - fill)),
        paint(look, BOLD, &counter)
    ));
    lines.push(String::new());
    for (i, s) in p.steps.iter().enumerate() {
        let (glyph, time) = match (s.started_at, s.ended_at) {
            (_, Some(e)) => (
                paint(look, GREEN, "✓"),
                duration(e - s.started_at.unwrap_or(e)),
            ),
            (Some(st), None) => (
                paint(look, ACCENT, SPINNER[look.frame % SPINNER.len()]),
                duration(now.saturating_sub(st)),
            ),
            _ => (paint(look, DIM, "○"), String::new()),
        };
        let time_w = time.chars().count();
        // "G label  time": the glyph, a space, the label, a gap, the time
        let room = cw.saturating_sub(2 + if time_w > 0 { time_w + 2 } else { 0 });
        let label = clip(&s.label, room.max(1));
        // No time, no padding: nothing trails a pending step
        let pad = if time_w == 0 {
            0
        } else {
            cw.saturating_sub(2 + label.chars().count() + time_w)
        };
        let label = if p.current == Some(i) {
            paint(look, BOLD, &label)
        } else if s.ended_at.is_some() {
            label
        } else {
            paint(look, DIM, &label)
        };
        lines.push(format!(
            "{glyph} {label}{}{}",
            " ".repeat(pad),
            paint(look, DIM, &time)
        ));
    }
    lines
        .iter()
        .map(|l| {
            if l.is_empty() {
                String::new()
            } else {
                format!("{MARGIN}{l}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// The left margin of every line of the coloured view (and its width on the
/// right).
const MARGIN: &str = "  ";
/// Below this many seconds the time left is not worth showing (`~0s left`).
const MIN_ETA: u64 = 5;

/// The text a progress panel shows without colour: title, a bar of the
/// finished steps (`3/4`, no percentage), the running step, the time left and
/// every step.
fn render_plain(title: &str, p: &PanelProgress, now: u64) -> String {
    use std::fmt::Write;
    let total = p.steps.len();
    let done = p.finished();
    let width = 24;
    let fill = (width * done).checked_div(total).unwrap_or(0);
    let mut out = format!(
        "{title}\n[{}{}] {done}/{total}\n",
        "#".repeat(fill),
        "-".repeat(width - fill)
    );
    match p.current {
        Some(c) => {
            let _ = write!(out, "Step {} of {total}: {}", c + 1, p.steps[c].label);
            if let Some(eta) = p.eta_secs(now).filter(|e| *e >= MIN_ETA) {
                let _ = write!(out, "  (about {} left)", duration(eta));
            }
            out.push('\n');
        }
        None => out.push_str("Done\n"),
    }
    out.push('\n');
    for s in &p.steps {
        let (mark, time) = match (s.started_at, s.ended_at) {
            (_, Some(e)) => (
                "x",
                format!("  {}", duration(e - s.started_at.unwrap_or(e))),
            ),
            (Some(st), None) => (">", format!("  {}", duration(now.saturating_sub(st)))),
            _ => (" ", String::new()),
        };
        let _ = writeln!(out, "[{mark}] {}{time}", s.label);
    }
    out
}

/// The pane width: the terminal's, else `$COLUMNS`, else 80.
fn pane_width() -> usize {
    ratatui::crossterm::terminal::size()
        .ok()
        .map(|(c, _)| usize::from(c))
        .or_else(|| std::env::var("COLUMNS").ok()?.parse().ok())
        .filter(|&c| c > 0)
        .unwrap_or(80)
}

/// What the view's threads tell its loop.
enum Msg {
    /// The title and state read after a wake-up.
    State(String, Option<PanelProgress>),
    /// The pane was resized.
    Resize,
}

/// One frame: the cursor hidden and homed, every line cleared to its end
/// (no full clear, so nothing flickers), the rest of the screen cleared.
fn frame_bytes(text: &str) -> String {
    let body: String = text.lines().map(|l| format!("{l}\x1b[K\r\n")).collect();
    format!("\x1b[?25l\x1b[H{body}\x1b[J")
}

fn is_ctrl_c(key: &ratatui::crossterm::event::KeyEvent) -> bool {
    use ratatui::crossterm::event::{KeyCode, KeyModifiers};
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

/// The program of a progress panel's pane: draws the state in
/// `@harness_panel_progress` of its own pane and redraws when
/// `tmux wait-for` says the state changed or the pane was resized (no
/// polling). While a step runs it also redraws from the state it has: every
/// 125 ms (8 fps) for the spinner and the elapsed times, or every 5 s without
/// colour (`NO_COLOR`), where nothing animates. With nothing running it blocks
/// and does not wake up. Ctrl-C closes the pane.
fn progress_view(tmux: &Tmux) -> Result<(), String> {
    use std::io::Write;
    let pane = std::env::var("TMUX_PANE").map_err(|_| "$TMUX_PANE is not set")?;
    let color = std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty());
    let (tx, rx) = mpsc::channel::<Msg>();
    let reader = tmux.clone();
    let chan = channel(&pane);
    let own = pane.clone();
    let resizes = tx.clone();
    std::thread::spawn(move || {
        loop {
            let title = reader
                .run(&["display-message", "-p", "-t", &own, "#{pane_title}"])
                .unwrap_or_default();
            let title = title
                .trim()
                .strip_prefix("follow: ")
                .unwrap_or(title.trim());
            let state = read_progress(&reader, &own);
            if tx.send(Msg::State(title.to_string(), state)).is_err() {
                return;
            }
            // Blocks until the next `wait-for -S`; a signal sent meanwhile is kept
            if reader.run(&["wait-for", &chan]).is_err() {
                std::thread::sleep(Duration::from_secs(5));
            }
        }
    });
    // Raw mode: Ctrl-C arrives as a key instead of killing the view, which would
    // leave a dead pane behind (`remain-on-exit`), and typed keys do not echo
    // into the drawing
    let _ = ratatui::crossterm::terminal::enable_raw_mode();
    let closer = tmux.clone();
    let own = pane.clone();
    // Blocks until a key or a resize (SIGWINCH); no polling
    std::thread::spawn(move || {
        use ratatui::crossterm::event::{Event, read};
        while let Ok(event) = read() {
            match event {
                Event::Resize(..) if resizes.send(Msg::Resize).is_err() => return,
                Event::Key(key) if is_ctrl_c(&key) => {
                    let _ = closer.run(&["kill-pane", "-t", &own]);
                }
                _ => {}
            }
        }
    });
    let (mut title, mut state) = (String::new(), None);
    let mut frame = 0;
    let mut out = std::io::stdout();
    loop {
        let running = state
            .as_ref()
            .is_some_and(|s: &PanelProgress| s.current.is_some());
        let tick = if color { FRAME } else { Duration::from_secs(5) };
        let msg = if running {
            match rx.recv_timeout(tick) {
                Ok(m) => Some(m),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    frame += 1;
                    None
                }
                Err(_) => break,
            }
        } else {
            match rx.recv() {
                Ok(m) => Some(m),
                Err(_) => break,
            }
        };
        if let Some(Msg::State(t, s)) = msg {
            (title, state) = (t, s);
        }
        let look = Look {
            width: pane_width(),
            color,
            frame,
        };
        let text = match &state {
            Some(s) => render_progress(&title, s, now(), &look),
            None => format!("{title}\n(waiting for the steps)\n"),
        };
        let _ = out.write_all(frame_bytes(&text).as_bytes());
        let _ = out.flush();
    }
    // Give the terminal back
    let _ = ratatui::crossterm::terminal::disable_raw_mode();
    let _ = write!(out, "\x1b[?25h");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// A private tmux server, killed on drop.
    struct Server(String);

    impl Server {
        fn start() -> (Self, String) {
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!("tmuxh-panel-{}-{n}", std::process::id());
            let out = Command::new("tmux")
                .args([
                    "-L",
                    &name,
                    "-f",
                    "/dev/null",
                    "new-session",
                    "-d",
                    "-s",
                    "one",
                ])
                .args(["-x", "80", "-y", "24", "-P", "-F", "#{pane_id}", "sleep 60"])
                .env_remove("TMUX")
                .env("SHELL", "/bin/sh")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            assert!(out.status.success());
            let pane = String::from_utf8_lossy(&out.stdout).trim().to_string();
            (Self(name), pane)
        }

        fn tmux(&self) -> Tmux {
            Tmux {
                socket_name: Some(self.0.clone()),
            }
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

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn opens_reuses_and_closes_the_agents_panel() {
        let (srv, agent) = Server::start();
        let t = srv.tmux();
        assert!(find_panel(&t, &agent, "log").unwrap().is_none());

        let panel = open(&t, &agent, Some("tests"), &argv(&["sleep", "60"])).unwrap();
        assert_ne!(panel, agent);
        assert_eq!(find_panel(&t, &agent, "log").unwrap().unwrap().pane, panel);
        let info = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                &panel,
                "#{pane_title}|#{@follow_owner}|#{pane_dead}",
            ])
            .unwrap();
        assert_eq!(info.trim(), format!("follow: tests|{agent}|0"));
        let panes = t.run(&["list-panes", "-a", "-F", "#{pane_id}"]).unwrap();
        assert_eq!(panes.lines().count(), 2);

        // The title defaults to the command; a second open reuses the pane
        let again = open(&t, &agent, None, &argv(&["sleep", "61"])).unwrap();
        assert_eq!(again, panel);
        let panes = t.run(&["list-panes", "-a", "-F", "#{pane_id}"]).unwrap();
        assert_eq!(panes.lines().count(), 2);
        let title = t
            .run(&["display-message", "-p", "-t", &panel, "#{pane_title}"])
            .unwrap();
        assert_eq!(title.trim(), "follow: sleep 61");

        // A command that ends keeps its pane, dead, with its status
        open(&t, &agent, Some("fail"), &argv(&["sh", "-c", "exit 3"])).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let dead = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                &panel,
                "#{pane_dead} #{pane_dead_status}",
            ])
            .unwrap();
        assert_eq!(dead.trim(), "1 3");

        // Only the caller's own panel is touched
        close(&t, "%99", "log").unwrap();
        assert!(find_panel(&t, &agent, "log").unwrap().is_some());
        close(&t, &agent, "log").unwrap();
        assert!(find_panel(&t, &agent, "log").unwrap().is_none());
        close(&t, &agent, "log").unwrap();
    }

    #[test]
    fn a_new_panel_whose_command_ends_at_once_stays() {
        let (srv, agent) = Server::start();
        let t = srv.tmux();
        let panel = open(&t, &agent, Some("quick"), &argv(&["sh", "-c", "exit 4"])).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let dead = t
            .run(&[
                "display-message",
                "-p",
                "-t",
                &panel,
                "#{pane_dead} #{pane_dead_status} #{@follow_owner}",
            ])
            .unwrap();
        assert_eq!(dead.trim(), format!("1 4 {agent}"));
    }

    fn opt(t: &Tmux, pane: &str, name: &str) -> String {
        t.run(&["show-options", "-pqv", "-t", pane, name])
            .unwrap()
            .trim()
            .to_string()
    }

    #[test]
    fn each_kind_has_its_own_panel_that_is_reused() {
        let (srv, agent) = Server::start();
        let t = srv.tmux();
        let dir = std::env::temp_dir().join(format!("tmuxh-panel-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let st = Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        git(&["add", "a.txt"]);
        git(&["commit", "-q", "-m", "x"]);
        std::fs::write(dir.join("a.txt"), "one\nTWO\n").unwrap();
        t.run(&[
            "respawn-pane",
            "-k",
            "-t",
            &agent,
            "-c",
            &dir.to_string_lossy(),
            "sleep 60",
        ])
        .unwrap();
        // tmux reads the pane's directory from its process: wait until the respawned one is
        // there (on a loaded CI runner it lags, and git diff ran in the old directory)
        let want = std::fs::canonicalize(&dir).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while cwd_of(&t, &agent)
            .ok()
            .and_then(|p| std::fs::canonicalize(p).ok())
            .as_deref()
            != Some(want.as_path())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "pane never reached {want:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let state = dir.join("state");

        let d1 = diff(&t, &agent, &state, None, &[]).unwrap();
        assert_eq!(opt(&t, &d1, "@harness_panel_kind"), "diff");
        let src = opt(&t, &d1, "@harness_panel_src");
        assert!(src.starts_with(state.to_str().unwrap()) && src.ends_with(".diff"));
        let text = std::fs::read_to_string(&src).unwrap();
        assert!(text.contains("-two") && text.contains("+TWO"), "{text}");
        assert!(!text.contains('\x1b'));
        // A second diff reuses the pane, with a new source file and the old one gone
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let d2 = diff(&t, &agent, &state, Some("again"), &["--stat".to_string()]).unwrap();
        assert_eq!(d2, d1);
        let src2 = opt(&t, &d2, "@harness_panel_src");
        assert_ne!(src2, src);
        assert!(!Path::new(&src).exists());

        // Another kind gets its own pane; a log panel too
        let f = file(&t, &agent, "a.txt:2", None).unwrap();
        assert_ne!(f, d1);
        assert_eq!(opt(&t, &f, "@harness_panel_kind"), "file");
        assert_eq!(
            opt(&t, &f, "@harness_panel_src"),
            format!("{}:2", dir.join("a.txt").display())
        );
        assert_eq!(file(&t, &agent, "a.txt", None).unwrap(), f);
        assert!(file(&t, &agent, "nope.txt", None).is_err());
        let l = open(&t, &agent, None, &argv(&["sleep", "60"])).unwrap();
        assert_eq!(opt(&t, &l, "@harness_panel_kind"), "");
        assert_eq!(panels_of(&t, &agent).unwrap().len(), 3);

        // Closing a kind leaves the others
        close(&t, &agent, "file").unwrap();
        assert_eq!(panels_of(&t, &agent).unwrap().len(), 2);
        close(&t, &agent, "all").unwrap();
        assert_eq!(panels_of(&t, &agent).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_progress_panel_moves_on_and_shows_it() {
        let (srv, agent) = Server::start();
        let t = srv.tmux();
        let steps: Vec<String> = ["fetch", "build", "test"].map(String::from).to_vec();
        let args = |cmd| ProgressArgs {
            title: Some("deploy".into()),
            steps: steps.clone(),
            cmd,
        };
        progress(&t, &agent, args(None)).unwrap();
        let panel = find_panel(&t, &agent, "progress").unwrap().unwrap().pane;
        let state = |t: &Tmux| read_progress(t, &panel).unwrap();
        assert_eq!(state(&t).current, Some(0));
        progress(&t, &agent, args(Some(ProgressCmd::Next))).unwrap();
        assert_eq!((state(&t).finished(), state(&t).current), (1, Some(1)));
        let set = ProgressCmd::Set {
            n: 3,
            label: Some("verify".into()),
        };
        progress(&t, &agent, args(Some(set))).unwrap();
        assert_eq!(state(&t).steps[2].label, "verify");
        assert!(
            progress(
                &t,
                &agent,
                args(Some(ProgressCmd::Set { n: 9, label: None }))
            )
            .is_err()
        );
        progress(&t, &agent, args(Some(ProgressCmd::Done))).unwrap();
        assert_eq!(state(&t).current, None);
        // A new `--steps` resets the same panel
        progress(&t, &agent, args(None)).unwrap();
        assert_eq!(
            find_panel(&t, &agent, "progress").unwrap().unwrap().pane,
            panel
        );
        assert_eq!(state(&t).finished(), 0);
    }

    fn strip_ansi(text: &str) -> String {
        let mut out = String::new();
        let mut chars = text.chars();
        while let Some(c) = chars.next() {
            if c == '\x1b' {
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    }

    fn sample() -> PanelProgress {
        let labels: Vec<String> = ["a", "b", "c"].map(String::from).to_vec();
        let mut p = PanelProgress::new(&labels, 0);
        p.next(10);
        p
    }

    fn look(color: bool) -> Look {
        Look {
            width: 40,
            color,
            frame: 0,
        }
    }

    #[test]
    fn the_plain_progress_text_has_no_percentage() {
        let labels: Vec<String> = ["a", "b"].map(String::from).to_vec();
        let mut p = PanelProgress::new(&labels, 0);
        p.next(10);
        let text = render_progress("t", &p, 14, &look(false));
        assert!(!text.contains('\x1b'), "{text:?}");
        assert!(
            text.contains("1/2") && text.contains("Step 2 of 2: b"),
            "{text}"
        );
        assert!(
            text.contains("about 6s left") && !text.contains('%'),
            "{text}"
        );
        assert!(
            text.contains("[x] a  10s") && text.contains("[>] b  4s"),
            "{text}"
        );
    }

    #[test]
    fn the_coloured_progress_text() {
        let p = sample();
        let raw = render_progress("Hermes", &p, 14, &look(true));
        // Bold title, green check, accent spinner, dim pending circle
        assert!(raw.contains("\x1b[1mHermes\x1b[0m"), "{raw:?}");
        assert!(raw.contains("\x1b[32m✓\x1b[0m"), "{raw:?}");
        assert!(raw.contains("\x1b[96m⠋\x1b[0m"), "{raw:?}");
        assert!(raw.contains("\x1b[2m○\x1b[0m"), "{raw:?}");
        assert!(raw.contains("\x1b[1mb\x1b[0m"), "the running label is bold");
        let lines: Vec<String> = strip_ansi(&raw).lines().map(String::from).collect();
        assert_eq!(lines[0], "  Hermes");
        assert!(lines[1].starts_with("  step 2/3 · ~16s left"), "{lines:?}");
        assert!(
            lines[3].starts_with("  ━") && lines[3].ends_with("1/3"),
            "{lines:?}"
        );
        assert!(
            lines[5].starts_with("  ✓ a") && lines[5].ends_with("10s"),
            "{lines:?}"
        );
        assert!(
            lines[6].starts_with("  ⠋ b") && lines[6].ends_with("4s"),
            "{lines:?}"
        );
        assert_eq!(lines[7], "  ○ c", "{lines:?}");
        assert!(!raw.contains('%'));
        // The bar's counter and the times end in the same column, inside the
        // margin
        assert_eq!(lines[3].chars().count(), 2 + 36);
        assert_eq!(lines[5].chars().count(), lines[3].chars().count());
        assert_eq!(lines[6].chars().count(), lines[3].chars().count());
    }

    #[test]
    fn a_time_left_under_a_few_seconds_is_not_shown() {
        let labels: Vec<String> = ["a", "b"].map(String::from).to_vec();
        let mut p = PanelProgress::new(&labels, 0);
        p.next(0);
        let fancy = strip_ansi(&render_progress("t", &p, 1, &look(true)));
        assert!(!fancy.contains("left"), "{fancy}");
        assert!(!render_progress("t", &p, 1, &look(false)).contains("left"));
    }

    #[test]
    fn the_spinner_advances_and_a_finished_panel_is_green() {
        let mut p = sample();
        let mut l = look(true);
        l.frame = 3;
        assert!(strip_ansi(&render_progress("t", &p, 14, &l)).contains("⠸ b"));
        p.set(3, 20);
        let raw = render_progress("t", &p, 20, &l);
        let plain = strip_ansi(&raw);
        assert!(
            plain.contains("done · 20s") && plain.contains("3/3"),
            "{plain}"
        );
        assert!(raw.contains("\x1b[32m━"), "{raw:?}");
        assert!(!plain.contains('⠸'));
    }

    #[test]
    fn long_labels_are_cut_to_the_width() {
        let labels = vec!["x".repeat(100)];
        let p = PanelProgress::new(&labels, 0);
        let text = strip_ansi(&render_progress("t", &p, 5, &look(true)));
        assert!(text.lines().all(|l| l.chars().count() <= 40), "{text}");
        assert!(text.contains('…'), "{text}");
    }

    #[test]
    fn a_frame_homes_and_clears_without_a_full_clear() {
        let f = frame_bytes("a\nb\n");
        assert!(
            f.starts_with("\x1b[?25l\x1b[H") && f.ends_with("\x1b[J"),
            "{f:?}"
        );
        assert!(!f.contains("\x1b[2J") && f.contains("a\x1b[K\r\nb\x1b[K\r\n"));
    }

    #[test]
    fn splits_a_path_and_line() {
        assert_eq!(split_line("a/b.rs:12"), ("a/b.rs", Some(12)));
        assert_eq!(split_line("a/b.rs"), ("a/b.rs", None));
        assert_eq!(split_line("a:b"), ("a:b", None));
        assert_eq!(split_line("a:0"), ("a:0", None));
    }
}
