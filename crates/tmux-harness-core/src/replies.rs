//! Answers of a terminal that ended up as text in a composer.
//!
//! tmux asks the terminal of a client what it is (device attributes, version, window size) and
//! takes the answers only while it waits for them. What comes later, or twice after a dropped
//! connection, it hands to the pane as keys; with extended keys the `ESC [` goes out as a key of
//! its own and the rest stays in the composer as text: `?64;1;2;22c>41;320;0c8;50;53t4;0;0t`.

/// How far back from its end a text is searched.
const TAIL: usize = 400;

fn digits(s: &str) -> usize {
    s.bytes().take_while(u8::is_ascii_digit).count()
}

/// Numbers with `;` between them: their length and how many.
fn numbers(s: &str) -> Option<(usize, usize)> {
    let mut at = digits(s);
    if at == 0 {
        return None;
    }
    let mut count = 1;
    while s[at..].starts_with(';') {
        let n = digits(&s[at + 1..]);
        if n == 0 {
            return None;
        }
        at += 1 + n;
        count += 1;
    }
    Some((at, count))
}

/// The length of the answer `s` starts with, and whether nobody would type it.
fn answer(s: &str) -> Option<(usize, bool)> {
    let skip = ["\u{1b}[", "\u{1b}P", "["]
        .iter()
        .find(|p| s.starts_with(**p))
        .map_or(0, |p| p.len());
    let body = &s[skip..];
    if let Some(rest) = body.strip_prefix('?') {
        let (len, count) = numbers(rest)?;
        // Primary device attributes, or the state of a mode
        let end = ["c", "$y"]
            .iter()
            .find(|e| count >= 2 && rest[len..].starts_with(**e))?;
        return Some((skip + 1 + len + end.len(), true));
    }
    if let Some(rest) = body.strip_prefix(">|") {
        // The version: `>|Name(1.2)`
        let open = rest.find('(').filter(|n| (1..=30).contains(n))?;
        let named = rest[..open].chars().all(|c| c.is_ascii_alphanumeric());
        let close = open + rest[open..].find(')').filter(|n| *n <= 60)?;
        let mut len = close + 1;
        for end in ["\u{1b}\\", "\\"] {
            if rest[len..].starts_with(end) {
                len += end.len();
                break;
            }
        }
        return named.then_some((skip + 2 + len, true));
    }
    if let Some(rest) = body.strip_prefix('>') {
        let (len, count) = numbers(rest)?;
        return (count == 3 && rest[len..].starts_with('c')).then_some((skip + len + 2, true));
    }
    // The size of the window: `8;ROWS;COLS t`, `4;HEIGHT;WIDTH t`
    let (len, count) = numbers(body)?;
    (count == 3
        && ["4;", "6;", "8;", "9;"].iter().any(|p| body.starts_with(p))
        && body[len..].starts_with('t'))
    .then_some((skip + len + 1, false))
}

/// The length of the answers `s` starts with; 0 for a single one that could be meant.
fn answers(s: &str) -> usize {
    let (mut at, mut count, mut sure) = (0, 0, false);
    while let Some((len, certain)) = answer(&s[at..]) {
        at += len;
        count += 1;
        sure |= certain;
    }
    if sure || count > 1 { at } else { 0 }
}

/// `text` without the answers of a terminal at its start and its end; `None` when it has none.
/// Line breaks inside of them (the composer wraps anywhere) do not matter.
pub fn without(text: &str) -> Option<&str> {
    let mut dense = String::with_capacity(text.len());
    // Where each byte of `dense` is in `text`
    let mut place = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices().filter(|(_, c)| !c.is_whitespace()) {
        dense.push(c);
        place.extend((0..c.len_utf8()).map(|k| i + k));
    }
    let start = answers(&dense);
    let from = dense.len().saturating_sub(TAIL).max(start);
    let end = (from..dense.len())
        .filter(|i| dense.is_char_boundary(*i))
        .find(|i| answers(&dense[*i..]) == dense.len() - i)
        .unwrap_or(dense.len());
    if start == 0 && end == dense.len() {
        return None;
    }
    if start == end {
        return Some("");
    }
    let first = place[start];
    let last = place[end - 1] + 1;
    Some(&text[first..last])
}

/// Whether the text `sent` on a screen, given without spaces, stands right behind such answers.
pub fn before(screen: &str, sent: &str) -> bool {
    let Some(at) = screen.rfind(sent) else {
        return false;
    };
    let mut from = at.saturating_sub(TAIL);
    while !screen.is_char_boundary(from) {
        from += 1;
    }
    let head = &screen[from..at];
    (0..head.len())
        .filter(|i| head.is_char_boundary(*i))
        .any(|i| answers(&head[i..]) == head.len() - i)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DA: &str = "?64;1;2;4;6;9;15;18;21;22c>41;320;0c";

    #[test]
    fn answers_alone_leave_nothing() {
        for text in [
            DA.to_string(),
            format!("{DA}8;50;53t4;0;0t"),
            format!("8;85;96t4;0;0t{DA}"),
            "?64;1;2;4;6;9;15;1\n8;21;22c>41;320;0c8;5\n0;53t4;0;0t".into(),
            "?1;2c>0;276;0c>|xterm(390)\\?2026;2$y".into(),
            "\u{1b}[?64;22c".into(),
        ] {
            assert_eq!(without(&text), Some(""), "{text:?}");
        }
    }

    #[test]
    fn the_text_around_them_stays() {
        assert_eq!(
            without(&format!("{DA}8;50;53t4;0;0t/model haiku")),
            Some("/model haiku")
        );
        assert_eq!(without(&format!("{DA} über\nuns")), Some("über\nuns"));
        assert_eq!(without(&format!("my draft {DA}")), Some("my draft"));
        assert_eq!(without(&format!("{DA}mid{DA}")), Some("mid"));
    }

    #[test]
    fn what_a_person_types_is_no_answer() {
        for text in [
            "",
            "8;50;53t",
            "what does 4;0;0t mean",
            "is it 64c?",
            "?64c",
            ">quote",
            ">|",
            "a > b; c",
            "[1;2;3]",
            "ä?",
        ] {
            assert_eq!(without(text), None, "{text:?}");
        }
    }

    #[test]
    fn answers_right_before_a_text_on_the_screen() {
        assert!(before(&format!("❯{DA}/modelhaiku"), "/modelhaiku"));
        assert!(!before(&format!("❯{DA}hm/modelhaiku"), "/modelhaiku"));
        assert!(!before("❯/modelhaiku", "/modelhaiku"));
        assert!(!before("❯", "/modelhaiku"));
    }
}
