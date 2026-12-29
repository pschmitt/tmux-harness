//! Approval and choice dialogs in a pane capture: Claude's "Do you want to
//! proceed?" with numbered options, Codex's "Would you like to run the
//! following command?" and the like. A pure function over plain text, so it is
//! tested on captures without a tmux server.

use crate::model::{Dialog, DialogOption};

/// How many lines at the bottom of the capture are inspected.
const WINDOW: usize = 60;
/// How many lines of detail (command, diff) are kept.
const MAX_DETAIL: usize = 60;

/// One numbered option line, before its continuation lines are joined.
struct OptionLine {
    /// Column of the digit; continuation lines are indented deeper.
    col: usize,
    selected: bool,
    num: u32,
    label: String,
}

// Screen fallback: Claude's PermissionRequest hook, Codex's app-server and OpenCode's events
// carry approvals and questions; this is the fallback for sessions without them. No channel: the
// startup dialogs (trust-folder, resume-choice, effort-change, model-change), the options of the usage-limit
// chooser, and every agy dialog.
/// The dialog open at the bottom of a plain (ANSI-free) pane capture.
///
/// A dialog is a question line, numbered options directly below it (a
/// multi-line label continues on deeper indented lines) and at most one
/// footer line after them. Codex puts the command between the question and
/// the options. Numbered lists in the transcript do not match: the composer
/// follows them, so they are never at the bottom.
///
/// Claude's own start-up and limit dialogs (folder trust, resume choice,
/// effort change, usage limit) are recognized by their wording, numbered or
/// not (newer versions hide the digits); they carry a `kind`.
pub fn detect_dialog(text: &str) -> Option<Dialog> {
    let mut lines: Vec<String> = text.lines().map(normalize).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let lines = &lines[lines.len().saturating_sub(WINDOW)..];
    detect_numbered(lines)
        .or_else(|| detect_chooser(lines))
        .or_else(|| detect_usage_wait(lines))
}

fn detect_numbered(lines: &[String]) -> Option<Dialog> {
    let len = lines.len();

    // The last option line sits at most a few continuation and footer lines
    // above the bottom.
    let last = (len.saturating_sub(8)..len)
        .rev()
        .find(|&i| parse_option(&lines[i]).is_some())?;
    let last_opt = parse_option(&lines[last])?;
    let mut block_end = last + 1;
    while block_end < len && continues(&lines[block_end], last_opt.col) {
        block_end += 1;
    }
    let mut trailing: Vec<&str> = lines[block_end..]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !is_scroll_marker(l))
        .collect();
    // Claude draws the session's name in a rule below the footer
    if trailing.last().is_some_and(|l| is_named_rule(l)) {
        trailing.pop();
    }
    if trailing.len() > 1 {
        return None;
    }
    let footer = trailing.first().copied().unwrap_or("");

    // Walk up to option 1; the numbers must count down without gaps.
    let mut starts = vec![last];
    let mut num = last_opt.num;
    while num > 1 {
        let cur = *starts.last()?;
        let col = parse_option(&lines[cur])?.col;
        let mut j = cur;
        loop {
            j = j.checked_sub(1)?;
            if parse_option(&lines[j]).is_some() {
                break;
            }
            // Only continuation lines may sit between two options.
            if !continues(&lines[j], col) {
                return None;
            }
        }
        if parse_option(&lines[j])?.num != num - 1 {
            return None;
        }
        starts.push(j);
        num -= 1;
    }
    starts.reverse();
    if starts.len() < 2 {
        return None;
    }

    let mut options = Vec::new();
    for (k, &start) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(block_end);
        let opt = parse_option(&lines[start])?;
        let mut label = opt.label.clone();
        for extra in &lines[start + 1..end] {
            label.push(' ');
            label.push_str(extra.trim());
        }
        options.push(DialogOption {
            key: opt.num.to_string(),
            label,
            selected: opt.selected,
        });
    }

    let first = starts[0];
    // The question: directly above the options.
    let mut q = first.checked_sub(1)?;
    let mut blanks = 0;
    while lines[q].trim().is_empty() && blanks < 2 {
        q = q.checked_sub(1)?;
        blanks += 1;
    }
    // A known dialog whose heading is not the line above the options (folder
    // trust, resume choice: a paragraph sits in between) is built from its
    // heading.
    let known = find_signature(lines, first, &options);
    if let Some((kq, kind)) = known
        && (kq != q || !is_question(&lines[q]))
    {
        return Some(known_dialog(lines, kq, first, kind, options, true));
    }
    if is_question(&lines[q]) {
        let question = lines[q].trim().to_string();
        let above = &lines[..q];
        let rule = above.iter().rposition(|l| is_rule(l, '─'));
        let footer_cancels = footer.to_lowercase().contains("esc");
        let kind = known.map(|(_, kind)| kind);
        if rule.is_none() && !footer_cancels && kind.is_none() {
            return None;
        }
        let (title, detail) = match rule {
            Some(rule) => split_block(&above[rule + 1..]),
            None => (None, Vec::new()),
        };
        let title = title.or_else(|| kind.and_then(|k| title_for(k, lines, q)));
        return Some(Dialog {
            id: None,
            title,
            question,
            detail,
            options,
            kind: kind.map(str::to_string),
            numbered: true,
            questions: Vec::new(),
            warning: warning_above(above, rule.is_some()),
        });
    }

    // Codex: the question, then the command, then the options.
    let from = first.saturating_sub(12);
    let q = (from..first).rev().find(|&i| {
        let l = lines[i].trim();
        l.starts_with("Would you like to") && l.ends_with('?')
    })?;
    let detail = lines[q + 1..first]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    Some(Dialog {
        id: None,
        title: None,
        question: lines[q].trim().to_string(),
        detail,
        options,
        kind: None,
        numbered: true,
        questions: Vec::new(),
        warning: None,
    })
}

// ---------------------------------------------------------------------------
// Claude's own dialogs

/// The kind of dialog a line heads, by its wording, given the options below.
fn signature(line: &str, options: &[DialogOption]) -> Option<&'static str> {
    let lower = line.trim().to_lowercase();
    let has = |needle: &str| {
        options
            .iter()
            .any(|o| o.label.to_lowercase().contains(needle))
    };
    if lower.contains("trust the files in this folder")
        // Claude 2.1.354
        || lower.trim() == "trust this folder?"
        // Codex 0.180: a paragraph
        || (lower.trim().starts_with("trust this folder?") && has("trust and continue"))
        // agy
        || lower.contains("trust the contents of this project")
        || lower.contains("project you created or one you trust")
    {
        Some("trust-folder")
    } else if lower.contains("running in bypass permissions mode") && has("yes, i accept") {
        Some("bypass-permissions")
    } else if lower.starts_with("this session is")
        && has("resume from summary")
        && has("resume full session")
    {
        Some("resume-choice")
    } else if lower.contains("change effort level?") || lower.contains("effort by default?") {
        Some("effort-change")
    } else if lower == "switch model?" && has("yes, switch to") {
        Some("model-change")
    } else if lower == "what do you want to do?"
        && (has("usage credits") || has("limit to reset") || has("continue automatically"))
    {
        Some("usage-limit")
    } else {
        None
    }
}

/// The nearest line above the option at `first` that heads a known dialog.
fn find_signature(
    lines: &[String],
    first: usize,
    options: &[DialogOption],
) -> Option<(usize, &'static str)> {
    (first.saturating_sub(14)..first)
        .rev()
        .find_map(|i| signature(&lines[i], options).map(|kind| (i, kind)))
}

/// The heading above a known dialog's question: the workspace being trusted,
/// the limit that was hit.
fn title_for(kind: &str, lines: &[String], q: usize) -> Option<String> {
    let above = || lines[..q].iter().rev().take(4);
    match kind {
        "trust-folder" => {
            let i = lines[..q]
                .iter()
                .rposition(|l| {
                    let l = l.trim().to_lowercase();
                    l.starts_with("accessing workspace") || l == "folder access"
                })
                .filter(|i| q - i <= 4)?;
            let path = lines[i + 1..q]
                .iter()
                .map(|l| l.trim())
                .find(|l| !l.is_empty());
            let head = lines[i].trim().trim_end_matches(':');
            Some(match path {
                Some(path) => format!("{head}: {path}"),
                None => head.to_string(),
            })
        }
        "usage-limit" => above()
            .map(|l| l.trim())
            .find(|l| l.to_lowercase().contains("limit"))
            .map(str::to_string),
        _ => None,
    }
}

/// A known dialog headed by line `q` with its first option at `first`: the
/// question is the line up to its first `?`, the rest of the line and the
/// lines down to the options are the detail.
fn known_dialog(
    lines: &[String],
    q: usize,
    first: usize,
    kind: &'static str,
    options: Vec<DialogOption>,
    numbered: bool,
) -> Dialog {
    let head = lines[q].trim();
    let (question, rest) = match head.find('?') {
        Some(i) => (&head[..=i], head[i + 1..].trim()),
        None => (head, ""),
    };
    let detail = std::iter::once(rest)
        .chain(lines[q + 1..first].iter().map(|l| l.trim()))
        .filter(|l| !l.is_empty())
        .take(MAX_DETAIL)
        .map(str::to_string)
        .collect();
    Dialog {
        id: None,
        title: title_for(kind, lines, q),
        question: question.to_string(),
        detail,
        options,
        kind: Some(kind.to_string()),
        numbered,
        questions: Vec::new(),
        warning: None,
    }
}

/// Claude 2.1.259 and later may hide the digits: the options are plain
/// labels, the cursor `❯` on one, the footer `Enter to confirm · Esc to
/// cancel`. Only dialogs with a known heading are reported (the pickers of
/// `/model` and the like end in the same footer and are the modal rule's).
fn detect_chooser(lines: &[String]) -> Option<Dialog> {
    let last = lines.iter().rposition(|l| !l.trim().is_empty())?;
    let hint = |i: usize| lines[i].to_lowercase();
    let claude = |h: &str| h.contains("enter to confirm") && h.contains("esc to cancel");
    // agy 1.6.1: `↑/↓ Navigate · enter Confirm`, with its status bar below
    let agy = |h: &str| h.contains("navigate") && h.trim_end().ends_with("enter confirm");
    let footer = if claude(&hint(last)) {
        last
    } else {
        (last.saturating_sub(1)..=last).find(|i| agy(&hint(*i)))?
    };
    // The run of lines above the footer, up to a blank line
    let mut end = footer;
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    let mut start = end;
    while start > 0 && !lines[start - 1].trim().is_empty() {
        start -= 1;
    }
    let run = &lines[start..end];
    let cursor = run.iter().position(|l| cursor_label(l).is_some())?;
    let (_, base) = cursor_label(&run[cursor])?;
    // Option lines sit at the label column; deeper lines continue a label
    let mut options: Vec<DialogOption> = Vec::new();
    let mut first = None;
    for (i, line) in run.iter().enumerate() {
        let indent = line.chars().take_while(|c| *c == ' ').count();
        let label = if i == cursor {
            cursor_label(line)?.0
        } else if indent == base {
            line.trim().to_string()
        } else if indent > base && !options.is_empty() {
            let last = options.last_mut()?;
            last.label.push(' ');
            last.label.push_str(line.trim());
            continue;
        } else {
            continue;
        };
        first.get_or_insert(start + i);
        options.push(DialogOption {
            key: (options.len() + 1).to_string(),
            label,
            selected: i == cursor,
        });
    }
    let first = first?;
    if options.len() < 2 {
        return None;
    }
    let (q, kind) = find_signature(lines, first, &options)?;
    Some(known_dialog(lines, q, first, kind, options, false))
}

/// `❯ No, exit`: the label of the line the cursor is on and its column.
fn cursor_label(line: &str) -> Option<(String, usize)> {
    let indent = line.chars().take_while(|c| *c == ' ').count();
    let rest = line.trim_start();
    let mut chars = rest.chars().peekable();
    matches!(chars.next()?, '❯' | '›' | '>' | '▶' | '➤').then_some(())?;
    chars.next_if(|c| *c == ' ')?;
    let label = chars.collect::<String>();
    let label = label.trim();
    // `❯ 1. Yes` belongs to the numbered rule
    (!label.is_empty() && parse_option(line).is_none()).then(|| (label.to_string(), indent + 2))
}

/// Claude waiting out a usage limit shows no options, only a footer:
/// `Continuing automatically at 4pm · Esc to cancel`.
fn detect_usage_wait(lines: &[String]) -> Option<Dialog> {
    let live: Vec<usize> = (0..lines.len())
        .filter(|&i| !lines[i].trim().is_empty())
        .collect();
    let tail = &live[live.len().saturating_sub(6)..];
    let at = tail.iter().rev().copied().find(|&i| {
        let l = lines[i].trim().to_lowercase();
        l.starts_with("continuing automatically") && l.contains("esc to cancel")
    })?;
    let title = lines[at.saturating_sub(8)..at]
        .iter()
        .rev()
        .map(|l| l.trim())
        .find(|l| l.to_lowercase().contains("limit"))
        .map(str::to_string);
    Some(Dialog {
        id: None,
        title,
        question: lines[at].trim().to_string(),
        detail: Vec::new(),
        options: Vec::new(),
        kind: Some("usage-limit-wait".into()),
        numbered: true,
        questions: Vec::new(),
        warning: None,
    })
}

/// What Claude says about the request between the dashed rule that ends the
/// command and the question: that it could not read the command safely, or
/// what it could not rule out. `whole`: the top of the dialog is in `above`,
/// where a single dashed rule stands before the body, not after it.
fn warning_above(above: &[String], whole: bool) -> Option<String> {
    let mut dashes = (0..above.len()).rev().filter(|&i| is_rule(&above[i], '╌'));
    let end = dashes.next()?;
    if whole && dashes.next().is_none() {
        return None;
    }
    let text = above[end + 1..]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !is_scroll_marker(l))
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

/// The title and the body of what sits between the top rule and the
/// question: the title is the first line, the body what is framed by dashed
/// rules (a command, a diff) or else the remaining lines.
fn split_block(block: &[String]) -> (Option<String>, Vec<String>) {
    let mut iter = block.iter().skip_while(|l| l.trim().is_empty());
    // (A key hint may sit at the right end of the title's line)
    let title = iter
        .next()
        .map(|l| l.trim().split("   ").next().unwrap_or("").to_string());
    let rest: Vec<&String> = iter.collect();
    let dashes: Vec<usize> = rest
        .iter()
        .enumerate()
        .filter(|(_, l)| is_rule(l, '╌'))
        .map(|(i, _)| i)
        .collect();
    let body: &[&String] = match dashes.as_slice() {
        [] => &rest,
        [only] => &rest[only + 1..],
        [first, .., last] => &rest[first + 1..*last],
    };
    let mut detail: Vec<String> = body.iter().map(|l| l.trim_end().to_string()).collect();
    while detail.first().is_some_and(|l| l.trim().is_empty()) {
        detail.remove(0);
    }
    while detail.last().is_some_and(|l| l.trim().is_empty()) {
        detail.pop();
    }
    // Strip the common indentation, but keep relative indentation.
    let indent = detail
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let detail = detail
        .into_iter()
        .take(MAX_DETAIL)
        .map(|l| l.get(indent..).unwrap_or("").to_string())
        .collect();
    (title.filter(|t| !t.is_empty()), detail)
}

/// A capture line without the border of an old-style boxed dialog and without
/// trailing blanks.
fn normalize(line: &str) -> String {
    let mut s = line.trim_end();
    let lead = s.trim_start();
    if let Some(rest) = lead.strip_prefix('│') {
        s = rest;
    }
    s = s.trim_end();
    if let Some(rest) = s.strip_suffix('│') {
        s = rest;
    }
    s.trim_end().to_string()
}

/// Claude's "↑ 17 more lines" / "↓ 3 more lines" under a dialog whose text
/// does not fit the pane.
fn is_scroll_marker(line: &str) -> bool {
    let Some(rest) = line.strip_prefix(['↑', '↓']) else {
        return false;
    };
    let rest = rest.trim_start();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && matches!(rest[digits..].trim(), "more line" | "more lines")
}

fn is_rule(line: &str, ch: char) -> bool {
    let t = line.trim().trim_matches(['╭', '╮', '╰', '╯']);
    t.chars().count() >= 10 && t.chars().all(|c| c == ch)
}

/// A rule that ends in a name: `──────── my-session ─`.
fn is_named_rule(line: &str) -> bool {
    let t = line.trim();
    let name = t.trim_matches('─');
    t.ends_with('─')
        && t.chars().take_while(|c| *c == '─').count() >= 3
        && name.starts_with(' ')
        && name.ends_with(' ')
        && !name.trim().is_empty()
}

fn is_question(line: &str) -> bool {
    let t = line.trim();
    t.ends_with('?')
        && t.chars().count() <= 200
        && t.chars().next().is_some_and(|c| c.is_alphabetic())
}

/// A line after an option that belongs to its label.
fn continues(line: &str, col: usize) -> bool {
    !line.trim().is_empty()
        && parse_option(line).is_none()
        && line.chars().take_while(|c| *c == ' ').count() > col
}

/// `❯ 1. Yes`, `  2. No, and tell Claude ...`, `› 1. Yes, proceed (y)`.
fn parse_option(line: &str) -> Option<OptionLine> {
    let mut col = 0;
    let mut chars = line.chars().peekable();
    while chars.next_if(|c| *c == ' ').is_some() {
        col += 1;
    }
    let mut selected = false;
    if chars
        .next_if(|c| matches!(c, '❯' | '›' | '>' | '▶' | '➤'))
        .is_some()
    {
        selected = true;
        col += 1;
        while chars.next_if(|c| *c == ' ').is_some() {
            col += 1;
        }
    }
    let digit = chars.next_if(char::is_ascii_digit)?;
    chars.next_if(|c| matches!(c, '.' | ')'))?;
    chars.next_if(|c| *c == ' ')?;
    let num = digit.to_digit(10)?;
    if num == 0 {
        return None;
    }
    let label: String = chars.collect();
    let label = label.trim().to_string();
    (!label.is_empty()).then_some(OptionLine {
        col,
        selected,
        num,
        label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_marker_below_the_options_is_skipped() {
        // Claude Code 2.1: a long warning above the question pushes the
        // dialog out of the pane, and a scroll marker follows the options.
        let text = "  '; git log --oneline -2; git status --short\n\
                    ╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌╌\n\
                    \x20Claude Code can't be sure it read this command the way the shell will, so it can't rule out a dangerous removal. Read the command,\n\
                    \x20and don't go ahead if you can't tell what it does.\n\
                    \n\
                    Do you want to proceed?\n\
                    ❯ 1. Yes\n\
                    \x20 2. No\n\
                    ↑ 17 more lines\n\
                    tab to amend · ctrl+x ctrl+k twice to stop background agents · esc to cancel";
        let d = detect_dialog(text).expect("dialog");
        assert_eq!(d.question, "Do you want to proceed?");
        assert_eq!(d.options.len(), 2);
        assert_eq!(d.options[0].label, "Yes");
        assert!(d.options[0].selected);
        assert_eq!(d.options[1].label, "No");
    }

    #[test]
    fn a_warning_above_the_question_is_kept() {
        let d = detect_dialog(include_str!(
            "../tests/fixtures/screens/claude/dialog_bash_subagent_named_session_2_1_354.txt"
        ))
        .unwrap();
        assert_eq!(
            d.warning.as_deref(),
            Some(
                "Dangerous rm operation not ruled out — the shell may read this command \
                 differently than it was parsed"
            )
        );
        let rule = "─".repeat(20);
        let dash = "╌".repeat(20);
        let end = "\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n esc to cancel";
        let warning = |between: &str| {
            detect_dialog(&format!("{rule}\n Bash command\n{between}{end}"))
                .unwrap()
                .warning
        };
        assert_eq!(
            warning(&format!("{dash}\n rm x\n{dash}\n Look\n twice.\n")).as_deref(),
            Some("Look twice.")
        );
        assert_eq!(warning(&format!("{dash}\n rm x\n{dash}")), None);
        // One dashed rule heads the body
        assert_eq!(warning(&format!("{dash}\n rm x\n")), None);
    }

    #[test]
    fn scroll_marker_is_recognized() {
        assert!(is_scroll_marker("↑ 17 more lines"));
        assert!(is_scroll_marker("↓ 1 more line"));
        assert!(!is_scroll_marker("↑ more lines"));
        assert!(!is_scroll_marker("17 more lines"));
    }

    #[test]
    fn numbered_list_followed_by_the_composer_is_not_a_dialog() {
        let text = "Pick one:\n1. alpha\n2. beta\n\n────────────────\n❯ \n────────────────\n  ? for shortcuts";
        assert!(detect_dialog(text).is_none());
    }

    #[test]
    fn question_alone_is_not_a_dialog() {
        assert!(detect_dialog("Do you want to proceed?\n").is_none());
    }

    #[test]
    fn gap_in_the_numbers_is_not_a_dialog() {
        let text = "────────────────\n Bash command\n\n Do you want to proceed?\n ❯ 1. Yes\n   3. No\n\n esc to cancel";
        assert!(detect_dialog(text).is_none());
    }

    #[test]
    fn minimal_dialog() {
        let text = "────────────────\n Bash command\n\n Do you want to proceed?\n   1. Yes\n   2. No\n\n esc to cancel";
        let d = detect_dialog(text).unwrap();
        assert_eq!(d.question, "Do you want to proceed?");
        assert_eq!(d.options.len(), 2);
        assert!(d.options.iter().all(|o| !o.selected));
    }

    #[test]
    fn the_session_name_below_the_footer_does_not_hide_a_dialog() {
        let d = detect_dialog(include_str!(
            "../tests/fixtures/screens/claude/dialog_bash_subagent_named_session_2_1_354.txt"
        ))
        .unwrap();
        assert_eq!(d.question, "Do you want to proceed?");
        assert_eq!(labels(&d), ["Yes", "No"]);
        // The name line heads the composer too: a list above that is no dialog
        let composer =
            "Pick one?\n 1. Yes\n 2. No\n\n──────── name ─\n❯ \n────────────\n esc to interrupt";
        assert!(detect_dialog(composer).is_none());
    }

    #[test]
    fn a_key_hint_is_not_part_of_the_title() {
        let text = "────────────────\n Bash command · from the fork agent      ctrl+x r to report unwanted prompt\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n esc to cancel\n──────── name ─";
        let d = detect_dialog(text).unwrap();
        assert_eq!(
            d.title.as_deref(),
            Some("Bash command · from the fork agent")
        );
    }

    fn fixture(name: &str) -> Dialog {
        let text = match name {
            "trust_numbered" => {
                include_str!("../tests/fixtures/screens/claude/dialog_trust_folder_numbered.txt")
            }
            "trust_quick" => {
                include_str!("../tests/fixtures/screens/claude/dialog_trust_folder_quick_check.txt")
            }
            "trust_hidden" => include_str!(
                "../tests/fixtures/screens/claude/dialog_trust_folder_hidden_index_2_1_259.txt"
            ),
            "resume_numbered" => {
                include_str!("../tests/fixtures/screens/claude/dialog_resume_choice_numbered.txt")
            }
            "resume_hidden" => include_str!(
                "../tests/fixtures/screens/claude/dialog_resume_choice_hidden_index.txt"
            ),
            "effort_numbered" => {
                include_str!("../tests/fixtures/screens/claude/dialog_effort_change_2_1_173.txt")
            }
            "effort_hidden" => include_str!(
                "../tests/fixtures/screens/claude/dialog_effort_change_hidden_index.txt"
            ),
            "effort_nudge" => include_str!(
                "../tests/fixtures/screens/claude/dialog_effort_default_nudge_2_1_274.txt"
            ),
            "limit_numbered" => {
                include_str!("../tests/fixtures/screens/claude/dialog_usage_limit_2_1_316.txt")
            }
            "model_change" => {
                include_str!(
                    "../tests/fixtures/screens/claude/dialog_model_change_working_2_1_358.txt"
                )
            }
            "limit_hidden" => {
                include_str!("../tests/fixtures/screens/claude/dialog_usage_limit_hidden_index.txt")
            }
            "limit_wait" => {
                include_str!("../tests/fixtures/screens/claude/usage_limit_wait_2_1_280.txt")
            }
            other => panic!("no fixture {other}"),
        };
        detect_dialog(text).unwrap_or_else(|| panic!("no dialog in {name}"))
    }

    fn labels(d: &Dialog) -> Vec<&str> {
        d.options.iter().map(|o| o.label.as_str()).collect()
    }

    #[test]
    fn claude_2_1_354s_folder_trust() {
        let d = detect_dialog(include_str!(
            "../tests/fixtures/screens/claude/dialog_trust_folder_2_1_354.txt"
        ))
        .unwrap();
        assert_eq!(d.kind.as_deref(), Some("trust-folder"));
        assert_eq!(d.question, "Trust this folder?");
        assert_eq!(labels(&d), ["No, exit", "Yes, I trust this folder"]);
        assert!(d.options[0].selected);
        assert!(d.detail.iter().any(|l| l.contains("/home/user/project")));
    }

    #[test]
    fn agys_folder_trust() {
        let d = detect_dialog(include_str!("../tests/fixtures/agy/trust-1.6.1.txt")).unwrap();
        assert_eq!(d.kind.as_deref(), Some("trust-folder"));
        assert_eq!(d.question, "Do you trust the contents of this project?");
        assert_eq!(
            d.title.as_deref(),
            Some("Accessing workspace: /home/user/project")
        );
        assert_eq!(labels(&d), ["Yes, I trust this folder", "No, exit"]);
        assert!(!d.numbered && d.options[0].selected);
    }

    #[test]
    fn the_option_that_trusts_goes_by_its_words() {
        let key = |text: &str| detect_dialog(text).unwrap().trusting().map(String::from);
        let claude =
            include_str!("../tests/fixtures/screens/claude/dialog_trust_folder_2_1_354.txt");
        assert_eq!(key(claude).as_deref(), Some("2"));
        let agy = include_str!("../tests/fixtures/agy/trust-1.6.1.txt");
        assert_eq!(key(agy).as_deref(), Some("1"));
        let codex = include_str!("../tests/fixtures/screens/codex/dialog_trust_folder_0_180.txt");
        let codex = crate::tmux::plain_of_raw(&codex.replace("\\e", "\u{1b}"));
        assert_eq!(key(&codex).as_deref(), Some("1"));
        for (name, wanted) in [
            ("trust_numbered", Some("1")),
            ("trust_quick", Some("1")),
            ("trust_hidden", Some("2")),
            ("resume_numbered", None),
            ("resume_hidden", None),
            ("effort_numbered", None),
            ("limit_numbered", None),
        ] {
            assert_eq!(fixture(name).trusting(), wanted, "{name}");
        }
        let mut other = fixture("trust_quick");
        other.options[0].label = "Continue".into();
        assert_eq!(other.trusting(), None);
    }

    #[test]
    fn folder_trust_in_every_wording() {
        let d = fixture("trust_numbered");
        assert_eq!(d.kind.as_deref(), Some("trust-folder"));
        assert_eq!(d.question, "Do you trust the files in this folder?");
        assert_eq!(labels(&d), ["Yes, proceed", "No, exit"]);
        assert!(d.numbered && d.options[0].selected);

        let d = fixture("trust_quick");
        assert_eq!(d.kind.as_deref(), Some("trust-folder"));
        assert_eq!(
            d.question,
            "Quick safety check: Is this a project you created or one you trust?"
        );
        assert_eq!(
            d.title.as_deref(),
            Some("Accessing workspace: /home/user/project")
        );
        assert_eq!(labels(&d), ["Yes, I trust this folder", "No, exit"]);
        assert!(d.numbered);
        assert!(
            d.detail
                .iter()
                .any(|l| l.contains("read, edit, and execute"))
        );

        // Claude 2.1.259: no digits, "No, exit" under the cursor
        let d = fixture("trust_hidden");
        assert_eq!(d.kind.as_deref(), Some("trust-folder"));
        assert!(!d.numbered);
        assert_eq!(labels(&d), ["No, exit", "Yes, I trust this folder"]);
        assert_eq!(d.options[0].key, "1");
        assert!(d.options[0].selected && !d.options[1].selected);
        assert_eq!(d.title.as_deref(), Some("Accessing workspace: /tmp/probe"));
    }

    #[test]
    fn resume_choice() {
        for name in ["resume_numbered", "resume_hidden"] {
            let d = fixture(name);
            assert_eq!(d.kind.as_deref(), Some("resume-choice"), "{name}");
            assert_eq!(d.question, "This session is 18h old and 560.4k tokens.");
            assert_eq!(
                labels(&d),
                [
                    "Resume from summary (recommended)",
                    "Resume full session as-is",
                    "Don’t ask me again"
                ],
                "{name}"
            );
            assert_eq!(d.numbered, name == "resume_numbered");
            assert!(d.options[0].selected);
        }
    }

    /// Claude asks before a model that has to read the conversation anew, also during a turn.
    #[test]
    fn model_dialog() {
        let d = fixture("model_change");
        assert_eq!(d.kind.as_deref(), Some("model-change"));
        assert_eq!(d.question, "Switch model?");
        assert_eq!(labels(&d), ["Yes, switch to Opus 5.6", "No, go back"]);
        assert_eq!(d.detail.len(), 3, "{:?}", d.detail);
        assert!(d.numbered);
    }

    #[test]
    fn effort_dialogs() {
        let d = fixture("effort_numbered");
        assert_eq!(d.kind.as_deref(), Some("effort-change"));
        assert_eq!(d.question, "Change effort level?");
        assert_eq!(labels(&d), ["Yes, switch to high", "No, go back"]);

        let d = fixture("effort_hidden");
        assert_eq!(d.kind.as_deref(), Some("effort-change"));
        assert!(!d.numbered);
        assert_eq!(labels(&d), ["No, go back", "Yes, switch to high"]);

        let d = fixture("effort_nudge");
        assert_eq!(d.kind.as_deref(), Some("effort-change"));
        assert_eq!(d.question, "Use Fable 5.1 at high effort by default?");
        assert_eq!(
            labels(&d),
            ["Keep xhigh", "Switch Fable 5.1 to high effort"]
        );
        assert!(!d.numbered);
    }

    #[test]
    fn usage_limit_dialog_and_wait() {
        for name in ["limit_numbered", "limit_hidden"] {
            let d = fixture(name);
            assert_eq!(d.kind.as_deref(), Some("usage-limit"), "{name}");
            assert_eq!(d.question, "What do you want to do?");
            assert_eq!(
                d.title.as_deref(),
                Some("You've hit your session limit · resets 2:40am (Europe/Zurich)")
            );
            assert_eq!(d.numbered, name == "limit_numbered");
        }
        assert_eq!(fixture("limit_numbered").options.len(), 3);

        let d = fixture("limit_wait");
        assert_eq!(d.kind.as_deref(), Some("usage-limit-wait"));
        assert_eq!(
            d.question,
            "Continuing automatically at 4:00pm · Esc to cancel"
        );
        assert!(d.options.is_empty());
        assert_eq!(
            d.title.as_deref(),
            Some("You've hit your session limit · resets 4:00pm (Europe/Zurich)")
        );
    }

    #[test]
    fn other_menus_with_the_same_footer_are_left_to_the_modal_rule() {
        let text =
            include_str!("../tests/fixtures/screens/claude/model_picker_footer_not_a_dialog.txt");
        assert!(detect_dialog(text).is_none());
    }

    #[test]
    fn a_dialog_that_scrolled_away_is_not_open() {
        // The trust prompt was answered; the pane shows the composer
        let text = format!(
            "{}\n\n────────────────────────────────────────\n❯ \n────────────────────────────────────────\n  ? for shortcuts",
            include_str!(
                "../tests/fixtures/screens/claude/dialog_trust_folder_hidden_index_2_1_259.txt"
            )
        );
        assert!(detect_dialog(&text).is_none());
    }

    #[test]
    fn words_alone_are_not_a_chooser() {
        // Same wording in the transcript, no options and no footer
        assert!(detect_dialog("Do you trust the files in this folder?\n\nwhat?").is_none());
        let text = "This session is 3h old and 12k tokens.\n\n❯ Resume from summary\n  Something else\n\nEnter to confirm · Esc to cancel";
        assert!(detect_dialog(text).is_none());
    }
}
