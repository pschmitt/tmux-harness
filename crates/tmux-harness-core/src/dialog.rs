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

/// The dialog open at the bottom of a plain (ANSI-free) pane capture.
///
/// A dialog is a question line, numbered options directly below it (a
/// multi-line label continues on deeper indented lines) and at most one
/// footer line after them. Codex puts the command between the question and
/// the options. Numbered lists in the transcript do not match: the composer
/// follows them, so they are never at the bottom.
pub fn detect_dialog(text: &str) -> Option<Dialog> {
    let mut lines: Vec<String> = text.lines().map(normalize).collect();
    while lines.last().is_some_and(|l| l.trim().is_empty()) {
        lines.pop();
    }
    let lines = &lines[lines.len().saturating_sub(WINDOW)..];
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
    let trailing: Vec<&str> = lines[block_end..]
        .iter()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && !is_scroll_marker(l))
        .collect();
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
    if is_question(&lines[q]) {
        let question = lines[q].trim().to_string();
        let above = &lines[..q];
        let rule = above.iter().rposition(|l| is_rule(l, '─'));
        let footer_cancels = footer.to_lowercase().contains("esc");
        if rule.is_none() && !footer_cancels {
            return None;
        }
        let (title, detail) = match rule {
            Some(rule) => split_block(&above[rule + 1..]),
            None => (None, Vec::new()),
        };
        return Some(Dialog {
            title,
            question,
            detail,
            options,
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
        title: None,
        question: lines[q].trim().to_string(),
        detail,
        options,
    })
}

/// The title and the body of what sits between the top rule and the
/// question: the title is the first line, the body what is framed by dashed
/// rules (a command, a diff) or else the remaining lines.
fn split_block(block: &[String]) -> (Option<String>, Vec<String>) {
    let mut iter = block.iter().skip_while(|l| l.trim().is_empty());
    let title = iter.next().map(|l| l.trim().to_string());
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
}
