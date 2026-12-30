//! Quick chats: conversations started aside, each in a scratch folder of its
//! own and in a tmux session that holds nothing else. See "Quick chats" in
//! `docs/design.md`.
//!
//! What a quick chat is follows from where it is, so there is no list of them
//! that could be wrong: its window is in that tmux session. Moved to another
//! one, it is a conversation like any other.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::config::{self, QuickConfig};
use crate::model::AgentKind;
use crate::run::{Tmux, TmuxError, failed};
use crate::window_move::{self, MoveError};

/// How long a folder may be empty and unused before it counts as left over.
const STARTING: Duration = Duration::from_secs(600);

/// The kernel takes 128 KiB as one argument.
const LONGEST_PROMPT: usize = 100_000;
/// Of a window's name.
const NAME: usize = 40;

/// Where the scratch folders are.
pub fn root(config: &QuickConfig) -> PathBuf {
    let home = || std::env::var_os("HOME").map_or_else(|| "/tmp".into(), PathBuf::from);
    if let Some(dir) = &config.directory {
        return match dir.strip_prefix("~") {
            Ok(rest) => home().join(rest),
            Err(_) => dir.clone(),
        };
    }
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home().join(".local/share"), PathBuf::from)
        .join("tmux-harness/quick")
}

/// Whether windows of that tmux session are quick chats.
pub fn holds(tmux_session: &str) -> bool {
    let config = config::current();
    let quick = config.quick();
    quick.enable && quick.tmux_session == tmux_session
}

/// Whether `path` is a scratch folder, or in one. It need not be there.
pub fn owns(path: &Path) -> bool {
    within(&root(config::current().quick()), path)
}

fn within(root: &Path, path: &Path) -> bool {
    let inside = |root: &Path| {
        path.strip_prefix(root).is_ok_and(|rest| {
            rest.components().next().is_some()
                && rest.components().all(|c| matches!(c, Component::Normal(_)))
        })
    };
    // tmux and the agents name a folder without its symlinks
    inside(root) || root.canonicalize().is_ok_and(|real| inside(&real))
}

/// Whether a conversation can go on in `path`. The scratch folder of one that
/// left nothing in it was removed, and is made again.
pub fn there(path: &Path) -> bool {
    path.is_dir() || (owns(path) && make(path).is_ok())
}

/// Whether [`there`] would say yes, without making anything.
pub fn could_be_there(path: &Path) -> bool {
    path.is_dir() || owns(path)
}

fn make(path: &Path) -> io::Result<()> {
    let mut dir = std::fs::DirBuilder::new();
    dir.recursive(true).mode(0o700).create(path)
}

/// Removes the scratch folder when nothing is in it.
pub fn tidy(path: &Path) {
    if owns(path) {
        // Refuses one that is not empty
        let _ = std::fs::remove_dir(path);
    }
}

/// Removes the empty folders that no pane is `used` in. A new one is left alone:
/// its chat may just be starting.
pub fn tidy_all(used: &[PathBuf]) {
    let before = SystemTime::now() - STARTING;
    tidy_in(&root(config::current().quick()), used, before);
}

fn tidy_in(root: &Path, used: &[PathBuf], before: SystemTime) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for path in entries.flatten().map(|e| e.path()) {
        let real = path.canonicalize().unwrap_or_else(|_| path.clone());
        let in_use = |u: &PathBuf| u.starts_with(&path) || u.starts_with(&real);
        let changed = path.metadata().and_then(|m| m.modified());
        if changed.is_ok_and(|at| at < before) && !used.iter().any(in_use) {
            let _ = std::fs::remove_dir(&path);
        }
    }
}

/// What to call the window: how the prompt begins.
fn window_name(prompt: &str) -> String {
    let line = prompt.lines().map(str::trim).find(|l| !l.is_empty());
    let mut name = String::new();
    for word in line.unwrap_or_default().split_whitespace() {
        // tmux would read `#` as a format in a status line
        let word: String = word
            .chars()
            .filter(|c| !c.is_control() && *c != '#')
            .collect();
        if word.is_empty() {
            continue;
        }
        let long = name.chars().count() + word.chars().count() + 1 > NAME;
        if long && !name.is_empty() {
            name.push('…');
            break;
        }
        if !name.is_empty() {
            name.push(' ');
        }
        name.extend(word.chars().take(NAME));
    }
    if name.is_empty() {
        "Quick chat".into()
    } else {
        name
    }
}

/// `2026-12-30-why-is-the-sky-blue`
fn folder_name(day: &str, window: &str) -> String {
    let mut name = day.to_string();
    let words = window.split(|c: char| !c.is_ascii_alphanumeric());
    for word in words.filter(|w| !w.is_empty()) {
        name.push('-');
        name.push_str(&word.to_ascii_lowercase());
    }
    name
}

fn today() -> String {
    // SAFETY: both only write into what they are given
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday
    )
}

/// A new, empty folder in `root`.
fn scratch(root: &Path, name: &str) -> io::Result<PathBuf> {
    make(root)?;
    let mut n = 1;
    loop {
        let path = match n {
            1 => root.join(name),
            _ => root.join(format!("{name}-{n}")),
        };
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 1000 => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// Where a quick chat starts.
pub struct Place {
    pub tmux_session: String,
    pub window_name: String,
    pub cwd: PathBuf,
}

/// Makes room for a quick chat that begins with `prompt`.
pub fn place(prompt: &str) -> Result<Place, String> {
    let config = config::current();
    let quick = config.quick();
    if !quick.enable {
        return Err("quick chats are switched off on this computer".into());
    }
    let window_name = window_name(prompt);
    let cwd = scratch(&root(quick), &folder_name(&today(), &window_name))
        .map_err(|e| format!("no scratch folder for it: {e}"))?;
    Ok(Place {
        tmux_session: quick.tmux_session.clone(),
        window_name,
        cwd,
    })
}

/// `command` with a first prompt, which each agent takes when it starts and
/// keeps until the folder is trusted. The prompt goes through a file: tmux
/// takes no command as long as a prompt can be.
pub fn with_prompt(kind: AgentKind, command: &str, prompt: &str) -> Result<String, String> {
    if prompt.trim().is_empty() {
        return Ok(command.to_string());
    }
    if prompt.contains('\0') {
        return Err("the prompt has a NUL character".into());
    }
    if prompt.len() > LONGEST_PROMPT {
        return Err(format!(
            "the prompt is too long to start with ({} KB; {} KB at most)",
            prompt.len() / 1000,
            LONGEST_PROMPT / 1000
        ));
    }
    let file = keep(&crate::resume::state_dir().join("first"), prompt)
        .map_err(|e| format!("the prompt could not be handed over: {e}"))?;
    Ok(line(kind, command, &file))
}

/// The shell of the window reads the file and removes it.
fn line(kind: AgentKind, command: &str, file: &Path) -> String {
    let file = format!("'{}'", file.to_string_lossy().replace('\'', r"'\''"));
    let text = format!("\"$(cat {file}; rm -f {file})\"");
    match kind {
        AgentKind::Claude | AgentKind::Codex => format!("{command} -- {text}"),
        AgentKind::Opencode => format!("{command} --prompt={text}"),
        AgentKind::Agy => format!("{command} --prompt-interactive={text}"),
    }
}

fn keep(dir: &Path, prompt: &str) -> io::Result<PathBuf> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    make(dir)?;
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let path = dir.join(format!("{nanos}-{}-{n}", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(prompt.as_bytes())?;
    Ok(path)
}

/// Forgets the prompts of windows that never ran.
pub fn forget_prompts() {
    let _ = std::fs::remove_dir_all(crate::resume::state_dir().join("first"));
}

/// Where a window goes that is not to be a quick chat.
#[derive(Debug, PartialEq, Eq)]
pub enum Home {
    /// There are no quick chats, so tmux's own choice is right.
    Any,
    /// This tmux session (`$N`).
    Session(String),
    /// There is none but that of the quick chats.
    New,
}

const SESSIONS: &str =
    "#{session_activity}\t#{session_id}\t#{?@harness_viewer,1,0}\t#{session_name}";

/// Without a target, tmux takes the session that was used last, and one that
/// was just made counts as used: that of the quick chats, often.
pub fn home() -> Result<Home, String> {
    match Tmux::query(["list-sessions", "-F", SESSIONS])
        .interactive()
        .run()
    {
        Ok(out) => Ok(choose(&out.stdout, holds)),
        // The caller starts one
        Err(TmuxError::NoServer) => Ok(Home::Any),
        Err(e) => Err(failed("list-sessions", &e)),
    }
}

fn choose(list: &str, quick: impl Fn(&str) -> bool) -> Home {
    let rows = list.lines().filter_map(|line| {
        let mut f = line.splitn(4, '\t');
        let (at, id, viewer, name) = (f.next()?, f.next()?, f.next()?, f.next()?);
        (viewer != "1").then(|| (at.parse::<u64>().unwrap_or(0), id, name))
    });
    let (aside, others): (Vec<_>, Vec<_>) = rows.partition(|(_, _, name)| quick(name));
    match others.iter().max_by_key(|(at, ..)| *at) {
        _ if aside.is_empty() => Home::Any,
        Some((_, id, _)) => Home::Session((*id).to_string()),
        None => Home::New,
    }
}

/// Moves a quick chat's window to where the other conversations are. It is a
/// conversation like them from then on, still in its scratch folder.
pub fn settle(from: &str, window: &str) -> Result<(), MoveError> {
    let end = crate::tmux::Placement::Index(usize::MAX);
    match home().map_err(MoveError::Failed)? {
        Home::Session(to) => window_move::move_to_session(from, window, &to, &end),
        Home::Any => Err(MoveError::Refused("it is not a quick chat any more".into())),
        Home::New => {
            // tmux makes no session without a window: that one goes again
            let made = Tmux::write([
                "new-session",
                "-d",
                "-s",
                "main",
                "-P",
                "-F",
                "#{session_id} #{window_id}",
            ])
            .run()
            .map_err(|e| MoveError::Failed(failed("new-session", &e)))?;
            let (to, spare) = made
                .stdout
                .trim()
                .split_once(' ')
                .map(|(to, spare)| (to.to_string(), spare.to_string()))
                .ok_or_else(|| MoveError::Failed("unexpected tmux output".into()))?;
            let moved = window_move::move_to_session(from, window, &to, &end);
            // With the move undone, its session goes with it
            let _ = Tmux::write(["kill-window", "-t", &spare]).run();
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_called_as_the_prompt_begins() {
        assert_eq!(
            window_name("\n  Why is the sky blue?\nReally"),
            "Why is the sky blue?"
        );
        assert_eq!(
            window_name("Compare the three most common ways to parse dates in Rust"),
            "Compare the three most common ways to…"
        );
        assert_eq!(window_name("#(rm) fix #12"), "(rm) fix 12");
        assert_eq!(window_name(" \n"), "Quick chat");
        assert_eq!(window_name(&"x".repeat(90)).chars().count(), NAME);
    }

    #[test]
    fn a_folder_is_named_by_day_and_words() {
        assert_eq!(
            folder_name("2026-12-30", "Why is the sky blue?"),
            "2026-12-30-why-is-the-sky-blue"
        );
        assert_eq!(folder_name("2026-12-30", "../../etc"), "2026-12-30-etc");
        assert_eq!(folder_name("2026-12-30", "日本"), "2026-12-30");
        let day = today();
        assert!(day.len() == 10 && day.starts_with("20"), "{day}");
    }

    #[test]
    fn every_chat_has_a_folder_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("a/quick");
        let one = scratch(&root, "x").unwrap();
        let two = scratch(&root, "x").unwrap();
        assert_eq!((one, two), (root.join("x"), root.join("x-2")));
    }

    #[test]
    fn only_folders_that_are_left_over_go() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        for name in ["empty", "used", "full"] {
            std::fs::create_dir(at(name)).unwrap();
        }
        std::fs::write(at("full/notes.md"), "x").unwrap();
        let there = || ["empty", "used", "full"].map(|name| at(name).exists());
        let now = SystemTime::now();
        // Made just now: its chat has no window yet
        tidy_in(dir.path(), &[at("used")], now - STARTING);
        assert_eq!(there(), [true, true, true]);
        tidy_in(dir.path(), &[at("used")], now + STARTING);
        assert_eq!(there(), [false, true, true]);
    }

    #[test]
    fn only_what_is_in_the_root_is_ours() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("quick");
        std::fs::create_dir(&root).unwrap();
        assert!(within(&root, &root.join("a")) && within(&root, &root.join("a/b")));
        assert!(!within(&root, &root) && !within(&root, dir.path()));
        assert!(!within(&root, &root.join("../other")));
        assert!(!within(&root, &dir.path().join("quicker/a")));
        // The way tmux names a folder behind a symlink
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(within(&link, &root.canonicalize().unwrap().join("a")));
    }

    #[test]
    fn each_agent_takes_the_prompt_its_own_way() {
        let file = Path::new("/s/it's");
        let text = r#""$(cat '/s/it'\''s'; rm -f '/s/it'\''s')""#;
        for (kind, expected) in [
            (AgentKind::Claude, format!("c --model opus -- {text}")),
            (AgentKind::Codex, format!("c --model opus -- {text}")),
            (
                AgentKind::Opencode,
                format!("c --model opus --prompt={text}"),
            ),
            (
                AgentKind::Agy,
                format!("c --model opus --prompt-interactive={text}"),
            ),
        ] {
            assert_eq!(line(kind, "c --model opus", file), expected);
        }
        assert_eq!(with_prompt(AgentKind::Claude, "c", " \n").unwrap(), "c");
        assert!(with_prompt(AgentKind::Claude, "c", "a\0b").is_err());
        let long = "x".repeat(LONGEST_PROMPT + 1);
        assert!(with_prompt(AgentKind::Claude, "c", &long).is_err());
    }

    #[test]
    fn the_shell_hands_over_the_prompt_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let prompt = "-a \"b\" $HOME `id`\n\n'c' \\ #{x}";
        let file = keep(dir.path(), prompt).unwrap();
        let line = line(AgentKind::Claude, "printf '%s|'", &file);
        let out = std::process::Command::new("sh")
            .args(["-c", &line])
            .output()
            .unwrap();
        // `printf` takes `--` for itself only before the format
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("--|{prompt}|")
        );
        assert!(!file.exists());
    }

    #[test]
    fn other_windows_do_not_go_to_the_quick_chats() {
        let quick = |name: &str| name == "adhoc";
        assert_eq!(choose("5\t$0\t0\tmain\n", quick), Home::Any);
        assert_eq!(choose("", quick), Home::Any);
        assert_eq!(
            choose("5\t$0\t0\tmain\n7\t$1\t0\twork\n9\t$2\t0\tadhoc\n", quick),
            Home::Session("$1".into())
        );
        // A terminal of the web UI is no place for a window
        assert_eq!(
            choose("9\t$2\t0\tadhoc\n10\t$3\t1\tweb\n", quick),
            Home::New
        );
    }
}
