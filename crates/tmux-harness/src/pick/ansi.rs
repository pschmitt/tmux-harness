//! Turning the output of `tmux capture-pane -p -e` into ratatui lines. Only
//! SGR (colours and attributes) is interpreted; every other escape sequence
//! is dropped.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Parses `text` into lines, keeping colours and attributes. The style
/// carries over from one line to the next, like on a terminal.
pub fn parse(text: &str) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut buf = String::new();
    let mut style = Style::default();
    let mut chars = text.chars().peekable();

    fn flush(buf: &mut String, spans: &mut Vec<Span<'static>>, style: Style) {
        if !buf.is_empty() {
            spans.push(Span::styled(std::mem::take(buf), style));
        }
    }

    while let Some(c) = chars.next() {
        match c {
            '\n' => {
                flush(&mut buf, &mut spans, style);
                lines.push(Line::from(std::mem::take(&mut spans)));
            }
            '\r' => {}
            '\x1b' => match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    let mut params = String::new();
                    let mut last = None;
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            last = Some(c);
                            break;
                        }
                        params.push(c);
                    }
                    if last == Some('m') {
                        flush(&mut buf, &mut spans, style);
                        style = apply_sgr(style, &params);
                    }
                }
                Some(']') => {
                    // OSC: up to BEL or ESC \
                    chars.next();
                    while let Some(c) = chars.next() {
                        if c == '\x07' {
                            break;
                        }
                        if c == '\x1b' {
                            chars.next();
                            break;
                        }
                    }
                }
                Some('(' | ')' | '*' | '+' | '-' | '.' | '/' | '#' | '%') => {
                    // charset and similar: one intermediate, one final byte
                    chars.next();
                    chars.next();
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            },
            c if c.is_control() && c != '\t' => {}
            '\t' => buf.push_str("    "),
            c => buf.push(c),
        }
    }
    flush(&mut buf, &mut spans, style);
    if !spans.is_empty() {
        lines.push(Line::from(spans));
    }
    lines
}

fn basic(n: u16, bright: bool) -> Color {
    match (n, bright) {
        (0, false) => Color::Black,
        (1, false) => Color::Red,
        (2, false) => Color::Green,
        (3, false) => Color::Yellow,
        (4, false) => Color::Blue,
        (5, false) => Color::Magenta,
        (6, false) => Color::Cyan,
        (7, false) => Color::Gray,
        (0, true) => Color::DarkGray,
        (1, true) => Color::LightRed,
        (2, true) => Color::LightGreen,
        (3, true) => Color::LightYellow,
        (4, true) => Color::LightBlue,
        (5, true) => Color::LightMagenta,
        (6, true) => Color::LightCyan,
        _ => Color::White,
    }
}

/// The colour of an extended `38`/`48` sequence. `rest` holds the numbers
/// after the 38/48. Returns the colour and how many numbers it used.
fn extended(rest: &[u16]) -> Option<(Color, usize)> {
    match rest {
        [5, n, ..] => Some((Color::Indexed(*n as u8), 2)),
        [2, r, g, b, ..] => Some((Color::Rgb(*r as u8, *g as u8, *b as u8), 4)),
        _ => None,
    }
}

fn apply_sgr(mut style: Style, params: &str) -> Style {
    // `38:2::r:g:b` (colon form, optional colour-space id) is one group;
    // `38;2;r;g;b` is several.
    let groups: Vec<Vec<u16>> = params
        .split(';')
        .map(|g| {
            g.split(':')
                .map(|n| n.parse::<u16>().unwrap_or(0))
                .collect()
        })
        .collect();
    let mut i = 0;
    while i < groups.len() {
        let g = &groups[i];
        i += 1;
        let n = g[0];
        match n {
            0 => style = Style::default(),
            1 => style = style.add_modifier(Modifier::BOLD),
            2 => style = style.add_modifier(Modifier::DIM),
            3 => style = style.add_modifier(Modifier::ITALIC),
            4 => style = style.add_modifier(Modifier::UNDERLINED),
            7 => style = style.add_modifier(Modifier::REVERSED),
            9 => style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style = style.remove_modifier(Modifier::ITALIC),
            24 => style = style.remove_modifier(Modifier::UNDERLINED),
            27 => style = style.remove_modifier(Modifier::REVERSED),
            29 => style = style.remove_modifier(Modifier::CROSSED_OUT),
            30..=37 => style = style.fg(basic(n - 30, false)),
            90..=97 => style = style.fg(basic(n - 90, true)),
            40..=47 => style = style.bg(basic(n - 40, false)),
            100..=107 => style = style.bg(basic(n - 100, true)),
            39 => style.fg = None,
            49 => style.bg = None,
            38 | 48 => {
                let color = if g.len() > 1 {
                    // colon form: drop the empty colour-space slot of `2::r:g:b`
                    let mut rest = g[1..].to_vec();
                    if rest[0] == 2 && rest.len() >= 5 {
                        rest.remove(1);
                    }
                    extended(&rest).map(|(c, _)| c)
                } else {
                    let rest: Vec<u16> = groups[i..].iter().map(|g| g[0]).collect();
                    extended(&rest).map(|(c, used)| {
                        i += used;
                        c
                    })
                };
                if let Some(c) = color {
                    style = if n == 38 { style.fg(c) } else { style.bg(c) };
                }
            }
            _ => {}
        }
    }
    style
}

/// Nothing to see: only spaces, and no background that paints them.
fn is_blank(line: &Line) -> bool {
    line.spans
        .iter()
        .all(|s| s.content.trim().is_empty() && s.style.bg.is_none())
}

/// The bottom `height` lines of `lines` once trailing empty lines are
/// dropped: what the pane shows last, cropped to the preview area.
#[cfg(test)]
pub fn bottom(mut lines: Vec<Line<'static>>, height: usize) -> Vec<Line<'static>> {
    while lines.last().is_some_and(is_blank) {
        lines.pop();
    }
    let skip = lines.len().saturating_sub(height);
    lines.drain(..skip);
    lines
}

/// `height` lines of `lines` once trailing empty lines are dropped, ending
/// `up` lines above the bottom (clamped); also how far one can scroll back.
pub fn window(
    mut lines: Vec<Line<'static>>,
    height: usize,
    up: usize,
) -> (Vec<Line<'static>>, usize) {
    while lines.last().is_some_and(is_blank) {
        lines.pop();
    }
    let max = lines.len().saturating_sub(height);
    let end = lines.len() - up.min(max);
    let start = end.saturating_sub(height);
    (lines[start..end].to_vec(), max)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up capture shaped like a truecolor TUI: a full-width panel on a
    /// 24-bit background whose padding is spaces, a highlighted row, a blank
    /// panel row at the bottom.
    fn truecolor_capture() -> String {
        let pad = |n: usize| " ".repeat(n);
        let mut s = String::new();
        s.push_str(&format!(
            "\x1b[38;2;200;200;200m\x1b[48;2;8;8;8m  Title{}\x1b[0m\n",
            pad(13)
        ));
        s.push_str(&format!(
            "\x1b[48;2;70;70;70m\x1b[1m> selected{}\x1b[0m\n",
            pad(10)
        ));
        s.push_str(&format!("\x1b[48;2;8;8;8m{}\x1b[0m\n", pad(20)));
        s
    }

    fn render(lines: Vec<Line<'static>>, w: u16, h: u16) -> ratatui::buffer::Buffer {
        use ratatui::widgets::Paragraph;
        let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, w, h));
        ratatui::widgets::Widget::render(Paragraph::new(lines), buf.area, &mut buf);
        buf
    }

    #[test]
    fn truecolor_panels_keep_their_width_and_colours() {
        let lines = parse(&truecolor_capture());
        // the all-background row at the bottom is not "blank": it is painted
        let (shown, _) = window(lines.clone(), 5, 0);
        assert_eq!(shown.len(), 3);
        let buf = render(shown, 20, 3);
        let bg = |x, y| buf[(x, y)].style().bg;
        let fg = |x, y| buf[(x, y)].style().fg;
        // every cell of the panel rows carries the background, to the last one
        for x in 0..20 {
            assert_eq!(bg(x, 0), Some(Color::Rgb(8, 8, 8)), "x={x}");
            assert_eq!(bg(x, 1), Some(Color::Rgb(70, 70, 70)), "x={x}");
            assert_eq!(bg(x, 2), Some(Color::Rgb(8, 8, 8)), "x={x}");
        }
        assert_eq!(fg(2, 0), Some(Color::Rgb(200, 200, 200)));
        assert_eq!(buf[(2, 0)].symbol(), "T");
        assert!(buf[(0, 1)].style().add_modifier.contains(Modifier::BOLD));
        // the reset ends the attributes at the line end: the next line starts clean
        assert_eq!(fg(0, 1), Some(Color::Reset));
    }

    #[test]
    fn extended_colours_in_every_form() {
        let style = |p: &str| apply_sgr(Style::default(), p);
        assert_eq!(style("38;2;1;2;3").fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(style("48;2;1;2;3").bg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(style("38:2::1:2:3").fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(style("48:2:1:2:3").bg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(style("48;5;236").bg, Some(Color::Indexed(236)));
        assert_eq!(style("38;5;9;1").fg, Some(Color::Indexed(9)));
        assert!(style("38;5;9;1").add_modifier.contains(Modifier::BOLD));
        // colours after a truecolor group are not eaten by it
        let s = style("38;2;1;2;3;48;2;4;5;6;3;4;7");
        assert_eq!(
            (s.fg, s.bg),
            (Some(Color::Rgb(1, 2, 3)), Some(Color::Rgb(4, 5, 6)))
        );
        assert!(
            s.add_modifier
                .contains(Modifier::ITALIC | Modifier::UNDERLINED | Modifier::REVERSED)
        );
        // resets
        let s = apply_sgr(s, "49;39;23;24;27");
        assert_eq!((s.fg, s.bg), (None, None));
        assert!(s.add_modifier.is_empty());
        assert_eq!(apply_sgr(s.bg(Color::Red), "").bg, None, "ESC[m resets");
        assert_eq!(style("2").add_modifier, Modifier::DIM);
    }

    #[test]
    fn window_scrolls_back_and_clamps() {
        let lines: Vec<Line<'static>> = (1..=10).map(|n| Line::from(format!("r{n}"))).collect();
        let (w, max) = window(lines.clone(), 4, 0);
        assert_eq!(
            (text(&w[0]), text(&w[3]), max),
            ("r7".into(), "r10".into(), 6)
        );
        let (w, _) = window(lines.clone(), 4, 2);
        assert_eq!((text(&w[0]), text(&w[3])), ("r5".into(), "r8".into()));
        let (w, _) = window(lines, 4, 99);
        assert_eq!((text(&w[0]), text(&w[3])), ("r1".into(), "r4".into()));
    }

    fn text(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn plain_lines() {
        let l = parse("one\ntwo\n");
        assert_eq!(l.len(), 2);
        assert_eq!(text(&l[1]), "two");
    }

    #[test]
    fn colours_and_attributes() {
        let l = parse("\x1b[1;31mred\x1b[0m plain \x1b[38;2;1;2;3;48;5;99mrgb\x1b[39;49m!");
        let s = &l[0].spans;
        assert_eq!(s[0].content, "red");
        assert_eq!(s[0].style.fg, Some(Color::Red));
        assert!(s[0].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(s[1].content, " plain ");
        assert_eq!(s[1].style, Style::default());
        assert_eq!(s[2].style.fg, Some(Color::Rgb(1, 2, 3)));
        assert_eq!(s[2].style.bg, Some(Color::Indexed(99)));
        assert_eq!(s[3].style.fg, None);
        assert_eq!(s[3].style.bg, None);
    }

    #[test]
    fn colon_form_and_bright() {
        let l = parse("\x1b[38:2::10:20:30mx\x1b[91my");
        assert_eq!(l[0].spans[0].style.fg, Some(Color::Rgb(10, 20, 30)));
        assert_eq!(l[0].spans[1].style.fg, Some(Color::LightRed));
    }

    #[test]
    fn other_sequences_are_dropped() {
        let l = parse("a\x1b[2Kb\x1b]8;;http://x\x07c\x1b(Bd\r");
        assert_eq!(text(&l[0]), "abcd");
    }

    #[test]
    fn style_carries_over_lines() {
        let l = parse("\x1b[32ma\nb");
        assert_eq!(l[1].spans[0].style.fg, Some(Color::Green));
    }

    #[test]
    fn crops_to_the_bottom() {
        let l = parse("1\n2\n3\n4\n   \n\n");
        let b = bottom(l, 2);
        assert_eq!(b.iter().map(text).collect::<Vec<_>>(), ["3", "4"]);
        let l = parse("1\n2");
        assert_eq!(bottom(l, 5).len(), 2);
        assert!(bottom(parse("\n\n"), 3).is_empty());
    }
}
