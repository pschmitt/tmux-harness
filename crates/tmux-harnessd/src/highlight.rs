//! Syntax highlighting for the file preview (`?highlight=dark|light`).
//!
//! The syntax and theme sets load once, on the first request. The result is
//! a compact JSON value (see `docs/design.md`): per line a list of runs
//! `[text]`, `[text, "#rrggbb"]` or `[text, "#rrggbb" | null, flags]`, with the
//! default foreground colour omitted and adjacent runs of one style merged.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use syntect::easy::HighlightLines;
use syntect::highlighting::{FontStyle, Style, ThemeSet};
use syntect::parsing::SyntaxSet;

/// Largest text that is highlighted, in bytes.
pub const MAX_BYTES: usize = 512 * 1024;
/// Most lines that are highlighted.
pub const MAX_LINES: usize = 10_000;
/// Longest line (in chars) that is highlighted; a longer one means minified or
/// generated text, which neither reads nor highlights well.
pub const MAX_LINE_CHARS: usize = 2_000;
/// Time a file may take; past it the preview stays plain.
pub const TIME_BUDGET: Duration = Duration::from_millis(300);

const FLAG_BOLD: u8 = 1;
const FLAG_ITALIC: u8 = 2;
const FLAG_UNDERLINE: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
}

impl Theme {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dark => "base16-ocean.dark",
            Self::Light => "InspiredGitHub",
        }
    }
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

fn themes() -> &'static ThemeSet {
    static SET: OnceLock<ThemeSet> = OnceLock::new();
    SET.get_or_init(ThemeSet::load_defaults)
}

fn hex(c: syntect::highlighting::Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

/// Highlight `text` (a file called `file_name`), or `None` when the file is
/// outside the limits, its language is unknown or the time budget runs out.
pub fn highlight(text: &str, file_name: &str, theme: Theme) -> Option<Value> {
    highlight_within(text, file_name, theme, TIME_BUDGET)
}

pub fn highlight_within(
    text: &str,
    file_name: &str,
    theme: Theme,
    budget: Duration,
) -> Option<Value> {
    if text.len() > MAX_BYTES {
        return None;
    }
    // The one-time load of the sets is not part of the file's budget.
    let set = syntaxes();
    let theme_data = themes().themes.get(theme.name())?;
    let started = Instant::now();
    let syntax = set
        .find_syntax_by_extension(file_name)
        .or_else(|| {
            file_name
                .rsplit_once('.')
                .and_then(|(_, ext)| set.find_syntax_by_extension(ext))
        })
        .or_else(|| {
            // the set is in newlines mode: the line keeps its terminator
            let first = text.split_inclusive('\n').next().unwrap_or("");
            set.find_syntax_by_first_line(first)
        })
        .filter(|s| s.name != "Plain Text")?;
    let default_fg = theme_data.settings.foreground?;

    let mut hl = HighlightLines::new(syntax, theme_data);
    let mut lines: Vec<Value> = Vec::new();
    // Split like the clients do: a final "\n" yields a last empty line.
    for line in text.split('\n') {
        if lines.len() >= MAX_LINES
            || line.chars().count() > MAX_LINE_CHARS
            || started.elapsed() > budget
        {
            return None;
        }
        let with_newline = format!("{line}\n");
        let ranges = hl.highlight_line(&with_newline, set).ok()?;
        lines.push(Value::Array(runs(&ranges, default_fg)));
    }
    Some(json!({
        "language": syntax.name,
        "theme": theme.name(),
        "background": hex(theme_data.settings.background.unwrap_or(default_fg)),
        "foreground": hex(default_fg),
        "lines": lines,
    }))
}

fn flags(style: FontStyle) -> u8 {
    let mut f = 0;
    if style.contains(FontStyle::BOLD) {
        f |= FLAG_BOLD;
    }
    if style.contains(FontStyle::ITALIC) {
        f |= FLAG_ITALIC;
    }
    if style.contains(FontStyle::UNDERLINE) {
        f |= FLAG_UNDERLINE;
    }
    f
}

/// The runs of one line: the trailing newline removed, adjacent runs with the
/// same style merged, the default foreground colour left out.
fn runs(ranges: &[(Style, &str)], default_fg: syntect::highlighting::Color) -> Vec<Value> {
    let mut merged: Vec<(Option<String>, u8, String)> = Vec::new();
    for (style, piece) in ranges {
        let piece = piece.trim_end_matches('\n');
        if piece.is_empty() {
            continue;
        }
        let color = (style.foreground != default_fg).then(|| hex(style.foreground));
        let f = flags(style.font_style);
        match merged.last_mut() {
            Some((c, fl, t)) if *c == color && *fl == f => t.push_str(piece),
            _ => merged.push((color, f, piece.to_string())),
        }
    }
    merged
        .into_iter()
        .map(|(color, f, text)| match (color, f) {
            (None, 0) => json!([text]),
            (Some(c), 0) => json!([text, c]),
            (c, f) => json!([text, c, f]),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Debug builds compile a syntax's regexes slowly on first use: a roomy budget.
    fn hl(text: &str, name: &str, theme: Theme) -> Option<Value> {
        highlight_within(text, name, theme, Duration::from_secs(30))
    }

    fn rebuilt(v: &Value) -> String {
        v["lines"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| {
                l.as_array()
                    .unwrap()
                    .iter()
                    .map(|r| r[0].as_str().unwrap())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    const JAVA: &str = "package a;\n\n// note\npublic class A {\n    int x = 1;\n}\n";

    #[test]
    fn highlights_java_and_keeps_the_text() {
        let v = hl(JAVA, "A.java", Theme::Dark).unwrap();
        assert_eq!(v["language"], "Java");
        assert_eq!(v["theme"], "base16-ocean.dark");
        assert!(v["background"].as_str().unwrap().starts_with('#'));
        assert_eq!(rebuilt(&v), JAVA);
        // lines match str::split('\n'): the final newline gives an empty line
        assert_eq!(v["lines"].as_array().unwrap().len(), 7);
        assert_eq!(v["lines"][1], json!([]));
        // some run carries a colour
        assert!(v["lines"][3].to_string().contains("#"));
    }

    #[test]
    fn runs_are_merged_and_compact() {
        let v = hl("x = 1\n", "a.py", Theme::Light).unwrap();
        let line = v["lines"][0].as_array().unwrap();
        for pair in line.windows(2) {
            let style = |r: &Value| (r.get(1).cloned(), r.get(2).cloned());
            assert!(
                style(&pair[0]) != style(&pair[1]),
                "unmerged runs: {line:?}"
            );
        }
        assert_eq!(v["theme"], "InspiredGitHub");
    }

    #[test]
    fn detects_by_extension_name_and_shebang() {
        assert_eq!(
            hl("{ a = 1; }\n", "x.nix", Theme::Dark).unwrap()["language"],
            "Nix"
        );
        assert!(hl("echo hi\n", "script", Theme::Dark).is_none());
        let sh = hl("#!/bin/bash\necho hi\n", "script", Theme::Dark).unwrap();
        assert!(sh["language"].as_str().unwrap().contains("bash"));
        assert_eq!(
            hl("FROM x\n", "Dockerfile", Theme::Dark).unwrap()["language"],
            "Dockerfile"
        );
        assert!(hl("a b c\n", "notes.txt", Theme::Dark).is_none());
        assert!(hl("a\n", "x.unknownext", Theme::Dark).is_none());
    }

    #[test]
    fn limits_fall_back_to_plain() {
        let many = "x\n".repeat(MAX_LINES + 1);
        assert!(hl(&many, "a.py", Theme::Dark).is_none());
        let long = format!("x = '{}'\n", "a".repeat(MAX_LINE_CHARS));
        assert!(hl(&long, "a.py", Theme::Dark).is_none());
        let big = "#\n".repeat(MAX_BYTES / 2 + 1);
        assert!(hl(&big, "a.py", Theme::Dark).is_none());
        assert!(highlight_within(JAVA, "A.java", Theme::Dark, Duration::ZERO).is_none());
    }

    #[test]
    fn crlf_is_kept_in_the_runs() {
        let v = hl("a = 1\r\nb = 2\r\n", "a.py", Theme::Dark).unwrap();
        assert_eq!(rebuilt(&v), "a = 1\r\nb = 2\r\n");
    }
}
