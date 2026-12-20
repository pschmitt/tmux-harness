//! Drawing. Everything with content logic lives in `state`. The look follows
//! the other pickers (`resume`, `kc`, `osp`): rounded panels, a coloured
//! selection bar, a nerd-font glyph and colour per agent and per state, a
//! compact header and a key bar.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, List, ListItem, ListState, Paragraph};

use super::ansi;
use super::config::AgentStyles;
use super::state::{
    App, Hits, Key, Mode, Session, age, one_line, short_path, state_label, wrap_text,
};

const BASE: Color = Color::Rgb(19, 22, 31);
const PANEL: Color = Color::Rgb(26, 30, 43);
const PICK: Color = Color::Rgb(52, 57, 80);
const TEXT: Color = Color::Rgb(220, 226, 245);
const DIM: Color = Color::Rgb(145, 155, 183);
const BORDER: Color = Color::Rgb(65, 73, 101);
const VIOLET: Color = Color::Rgb(190, 164, 250);
const MINT: Color = Color::Rgb(156, 224, 191);
const GOLD: Color = Color::Rgb(250, 217, 152);
const RED: Color = Color::Rgb(243, 139, 168);
const BLUE: Color = Color::Rgb(137, 180, 250);

/// Nerd-font glyph and colour of a session state.
fn state_glyph(state: Option<&str>) -> (&'static str, Color) {
    match state {
        Some("waiting") => ("\u{f0f3}", GOLD),
        Some("error") => ("\u{f057}", RED),
        Some("done") => ("\u{f058}", MINT),
        Some("working") => ("\u{f110}", BLUE),
        _ => ("\u{f10c}", DIM),
    }
}

fn dim<'a>(text: impl Into<std::borrow::Cow<'a, str>>) -> Span<'a> {
    Span::styled(text, Style::default().fg(DIM))
}

fn accent<'a>(text: impl Into<std::borrow::Cow<'a, str>>, color: Color) -> Span<'a> {
    Span::styled(
        text,
        Style::default().fg(color).add_modifier(Modifier::BOLD),
    )
}

fn panel<'a>(title: Line<'a>, color: Color) -> Block<'a> {
    Block::bordered()
        .title(title)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(PANEL).fg(TEXT))
}

fn name_of(s: &Session) -> String {
    s.display_name()
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
    t.push('…');
    t
}

pub fn draw(f: &mut Frame, app: &App, now: u64, styles: &AgentStyles) {
    let area = f.area();
    f.render_widget(
        Block::default().style(Style::default().bg(BASE).fg(TEXT)),
        area,
    );
    let [header, content, prompt, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(area);
    draw_header(f, app, header);

    let (left, right) = if content.width >= 100 {
        let [l, r] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)])
            .areas(content);
        (l, r)
    } else if content.height >= 14 {
        let [l, r] = Layout::vertical([Constraint::Percentage(40), Constraint::Percentage(60)])
            .areas(content);
        (l, r)
    } else {
        (content, Rect::default())
    };
    let mut hits = Hits {
        footer_row: footer.y,
        ..Hits::default()
    };
    draw_list(f, app, now, styles, left, &mut hits);
    if right.height > 2 && right.width > 2 {
        draw_preview(f, app, now, styles, right, &mut hits);
    }
    draw_prompt(f, app, prompt);
    draw_footer(f, app, footer, &mut hits);
    *app.hits.borrow_mut() = hits;
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let visible = app.visible();
    let needs = app
        .visible()
        .iter()
        .filter(|s| s.state.as_deref() == Some("waiting"))
        .count();
    let mut spans = vec![
        accent("  \u{f489} tmux-harness", VIOLET),
        dim("  /  "),
        accent("Agents", TEXT),
        dim(format!("  ·  {}/{}", visible.len(), app.total())),
    ];
    if needs > 0 {
        spans.push(dim("  ·  "));
        spans.push(accent(format!("\u{f0f3} {needs} need you"), GOLD));
    }
    if !app.connected {
        spans.push(dim("  ·  "));
        spans.push(accent("daemon disconnected, retrying", RED));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn row<'a>(
    app: &App,
    s: &Session,
    now: u64,
    styles: &AgentStyles,
    width: usize,
    (name_w, host_w): (usize, usize),
) -> ListItem<'a> {
    let badge = styles.badge_of(s, app.variant(s));
    let (glyph, color) = state_glyph(s.state.as_deref());
    let name = truncate(&name_of(s), name_w);
    let name = format!("{name:<name_w$}");
    let title = match s.title.as_deref().filter(|t| !t.trim().is_empty()) {
        Some(t) => one_line(t, 80),
        None => short_path(&s.cwd),
    };
    let age = age(now, s.since);
    let host = if host_w == 0 {
        String::new()
    } else {
        let h = if s.host.is_empty() {
            &app.local_name
        } else {
            &s.host
        };
        format!("{:<host_w$}  ", truncate(h, host_w))
    };
    let host_len = host.chars().count();
    let fixed = 2 + 3 + host_len + name.chars().count() + 2 + age.chars().count() + 1;
    let room = width.saturating_sub(fixed);
    let title = truncate(&title, room);
    let pad = width
        .saturating_sub(
            5 + host_len + name.chars().count() + 2 + title.chars().count() + age.chars().count(),
        )
        .max(1);
    ListItem::new(Line::from(vec![
        accent(glyph, color),
        Span::raw(" "),
        accent(badge.icon, badge.color),
        Span::raw("  "),
        accent(host, BLUE),
        // A session other than "main" is named in its own colour in front of the window
        match s.session_prefix().map(|p| format!("{p}:")) {
            Some(p) if name.starts_with(&p) => Span::styled(p, Style::default().fg(GOLD)),
            _ => Span::raw(""),
        },
        match s.session_prefix().map(|p| format!("{p}:")) {
            Some(p) if name.starts_with(&p) => {
                Span::styled(name[p.len()..].to_string(), Style::default().fg(TEXT))
            }
            _ => Span::styled(name, Style::default().fg(TEXT)),
        },
        dim(format!("  {title}")),
        Span::raw(" ".repeat(pad)),
        dim(age),
    ]))
}

/// One greyed-out line per remote host that has not answered, with the
/// reason; they follow the sessions and cannot be selected.
fn host_rows<'a>(app: &App) -> Vec<ListItem<'a>> {
    app.hosts
        .iter()
        .filter_map(|h| {
            let what = match (&h.error, h.loaded) {
                (Some(e), _) => format!("unreachable: {e}"),
                (None, false) => "connecting...".to_string(),
                (None, true) => return None,
            };
            Some(ListItem::new(Line::from(vec![
                dim("  \u{f0318} "),
                dim(h.name.clone()),
                dim(format!("  {what}")),
            ])))
        })
        .collect()
}

fn draw_list(
    f: &mut Frame,
    app: &App,
    now: u64,
    styles: &AgentStyles,
    area: Rect,
    hits: &mut Hits,
) {
    let block = panel(accent(" Sessions ", VIOLET).into(), VIOLET);
    let inner = block.inner(area);
    hits.list = inner;
    f.render_widget(block, area);
    let visible = app.visible();
    let down = host_rows(app);
    if visible.is_empty() && down.is_empty() {
        let msg = if app.total() == 0 {
            "  No agent sessions found"
        } else {
            "  No session matches the filter"
        };
        f.render_widget(Paragraph::new(dim(msg)), inner);
        return;
    }
    let width = usize::from(inner.width).saturating_sub(2);
    let name_w = visible
        .iter()
        .map(|s| name_of(s).chars().count())
        .max()
        .unwrap_or(0)
        .min(28);
    let host_w = if app.has_hosts() {
        app.hosts
            .iter()
            .map(|h| h.name.chars().count())
            .chain([app.local_name.chars().count()])
            .max()
            .unwrap_or(0)
            .min(14)
    } else {
        0
    };
    let mut items: Vec<ListItem> = visible
        .iter()
        .map(|s| row(app, s, now, styles, width, (name_w, host_w)))
        .collect();
    items.extend(down);
    let mut state = ListState::default().with_selected(app.selected_index());
    f.render_stateful_widget(
        List::new(items)
            .highlight_symbol("▸ ")
            .highlight_style(Style::default().bg(PICK).add_modifier(Modifier::BOLD)),
        inner,
        &mut state,
    );
    hits.list_offset = state.offset();
}

fn draw_preview(
    f: &mut Frame,
    app: &App,
    now: u64,
    styles: &AgentStyles,
    area: Rect,
    hits: &mut Hits,
) {
    let Some(s) = app.selected() else {
        f.render_widget(panel(dim(" Preview ").into(), BORDER), area);
        return;
    };
    let badge = styles.badge_of(&s, app.variant(&s));
    let (glyph, state_color) = state_glyph(s.state.as_deref());
    let title = Line::from(vec![
        Span::raw(" "),
        accent(badge.icon.clone(), badge.color),
        Span::raw(" "),
        accent(badge.label.clone(), badge.color),
        dim("  "),
        Span::styled(s.display_name(), Style::default().fg(TEXT)),
        if s.host.is_empty() {
            Span::raw("")
        } else {
            accent(format!("  @{}", s.host), BLUE)
        },
        Span::raw(" "),
    ]);
    let bottom = Line::from(vec![
        Span::raw(" "),
        accent(glyph, state_color),
        accent(format!(" {}", state_label(s.state.as_deref())), state_color),
        dim(format!(
            "  ·  {}  ·  {} ",
            age(now, s.since),
            short_path(&s.cwd)
        )),
    ]);
    let block = panel(title, badge.color).title_bottom(bottom);
    let inner = block.inner(area);
    hits.preview = inner;
    f.render_widget(block, area);
    let (lines, max_scroll) = preview_lines(app, &s, inner);
    hits.max_scroll = max_scroll;
    f.render_widget(Paragraph::new(lines), inner);
}

/// The live screen of the pane, cropped to the bottom of `inner` (or scrolled
/// back), and how far it can scroll back; the tail of the last reply when the
/// pane cannot be captured.
fn preview_lines(app: &App, s: &Session, inner: Rect) -> (Vec<Line<'static>>, usize) {
    let height = usize::from(inner.height);
    match &app.screen {
        Some((pane, Ok(text))) if *pane == s.key() => {
            ansi::window(ansi::parse(text), height, app.preview_scroll)
        }
        screen => {
            let mut out = Vec::new();
            if let Some((pane, Err(e))) = screen
                && *pane == s.key()
            {
                out.push(Line::from(dim(format!("cannot capture the pane: {e}"))));
                out.push(Line::default());
            }
            let reply = match &app.preview {
                Some((pane, text)) if *pane == s.pane_id && s.host.is_empty() => text.as_str(),
                _ if matches!(screen, Some((p, Err(_))) if *p == s.key()) => "",
                _ if !s.host.is_empty() => s
                    .last_snippet
                    .as_deref()
                    .or(s.prompt.as_deref())
                    .unwrap_or("loading..."),
                _ => "loading...",
            };
            out.extend(
                wrap_text(reply, usize::from(inner.width))
                    .into_iter()
                    .map(|l| Line::from(Span::styled(l, Style::default().fg(TEXT)))),
            );
            let skip = out.len().saturating_sub(height);
            out.drain(..skip);
            (out, 0)
        }
    }
}

fn key<'a>(k: &'a str, label: &'a str) -> [Span<'a>; 2] {
    [accent(format!("  {k}"), VIOLET), dim(format!(" {label}"))]
}

/// The filter line, or the line to send, with a cursor.
fn draw_prompt(f: &mut Frame, app: &App, area: Rect) {
    let line = match app.mode {
        Mode::Filter => {
            let mut spans = vec![accent("  \u{f002} ", GOLD)];
            if app.filter.is_empty() {
                spans.push(dim("█"));
                spans.push(dim(" type to filter"));
            } else {
                spans.push(Span::styled(app.filter.clone(), Style::default().fg(TEXT)));
                spans.push(dim("█"));
            }
            Line::from(spans)
        }
        Mode::Send => Line::from(vec![
            accent("  \u{f1d8} send ", GOLD),
            Span::styled(app.input.clone(), Style::default().fg(TEXT)),
            dim("█"),
        ]),
    };
    f.render_widget(Paragraph::new(line), area);
}

/// The key hints, which can be clicked; the status line takes their place
/// after an action.
fn draw_footer(f: &mut Frame, app: &App, area: Rect, hits: &mut Hits) {
    let line = match app.mode {
        Mode::Send => Line::from(dim("  Enter send  Esc cancel")),
        Mode::Filter if !app.status.is_empty() => {
            Line::from(accent(format!("  {}", app.status), GOLD))
        }
        Mode::Filter => {
            let hints = [
                ("Enter", "switch", Key::Enter),
                ("Alt-Enter", "window", Key::AltEnter),
                ("Tab", "send", Key::Tab),
                ("\u{2191}\u{2193}", "move", Key::Down),
                ("Esc", "clear/quit", Key::Esc),
            ];
            let mut spans = Vec::new();
            let mut col = area.x;
            for (k, label, key) in hints {
                let width = (2 + k.chars().count() + 1 + label.chars().count()) as u16;
                hits.footer_keys.push((col, col + width, key));
                col += width;
                spans.extend(self::key(k, label));
            }
            Line::from(spans)
        }
    };
    f.render_widget(Paragraph::new(line), area);
}

#[cfg(test)]
mod tests {
    use super::super::state::DaemonEvent;
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn session(pane: &str, agent: &str, state: &str, since: u64, window: &str) -> Session {
        Session {
            id: format!("id-{pane}"),
            agent: agent.into(),
            tmux_session: "work".into(),
            window_name: window.into(),
            pane_id: pane.into(),
            cwd: "/home/u/src/project".into(),
            state: Some(state.into()),
            since: Some(since),
            title: Some("Redesign the picker".into()),
            ..Session::default()
        }
    }

    /// One frame rendered to text.
    pub fn frame(app: &App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app, 100, &AgentStyles::default()))
            .unwrap();
        let buf = term.backend().buffer().clone();
        (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn demo() -> App {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(vec![
            session("%1", "claude", "waiting", 90, "picker"),
            session("%2", "codex", "working", 40, "api"),
            session("%3", "claude", "idle", 10, "notes"),
        ]));
        app.variants.insert("%1".into(), "claude-work".into());
        app.set_screen(
            "%1".into(),
            Ok("old line\n\x1b[32m✔\x1b[0m tests pass\n╭──────╮\n│ > ask │\n╰──────╯\n\n\n".into()),
        );
        app
    }

    #[test]
    fn renders_the_live_pane_and_the_list() {
        let out = frame(&demo(), 110, 14);
        println!("{out}");
        assert!(out.contains("tmux-harness"), "{out}");
        assert!(out.contains("work:picker"), "{out}");
        assert!(out.contains("Claude Work"), "{out}");
        assert!(out.contains("✔ tests pass"), "{out}");
        assert!(out.contains("1 need you"), "{out}");
        assert!(out.contains("Enter switch"), "{out}");
        // rounded borders
        assert!(out.contains('╭') && out.contains('╯'), "{out}");
    }

    #[test]
    fn the_filter_line_is_always_there_and_layout_is_recorded_for_the_mouse() {
        let mut app = demo();
        let out = frame(&app, 110, 14);
        assert!(out.contains("type to filter"), "{out}");
        assert!(out.contains("Tab send"), "{out}");
        assert!(out.contains("Alt-Enter window"), "{out}");
        for c in "codex".chars() {
            app.on_key(super::super::state::Key::Char(c));
        }
        let out = frame(&app, 110, 14);
        assert!(out.contains("codex█"), "{out}");
        assert!(!out.contains("work:picker"), "{out}");
        let hits = app.hits.borrow().clone();
        // header row 0, panel border row 1: the first session is on row 2
        assert_eq!((hits.list.y, hits.footer_row), (2, 13));
        assert_eq!(hits.footer_row, 13);
        assert!(hits.preview.x > hits.list.x + hits.list.width);
        assert_eq!(hits.footer_keys[0].2, super::super::state::Key::Enter);
        // clicking where "Tab send" is drawn presses Tab
        let (from, _, _) = hits.footer_keys[2];
        drop(hits);
        app.on_mouse(
            super::super::state::Mouse::Click {
                col: from + 3,
                row: 13,
            },
            std::time::Instant::now(),
        );
        assert_eq!(app.mode, Mode::Send);
        assert!(frame(&app, 110, 14).contains("send "));
    }

    #[test]
    fn preview_shows_the_bottom_of_the_screen() {
        let mut app = App::new();
        app.apply(DaemonEvent::Snapshot(vec![session(
            "%1", "claude", "idle", 1, "w",
        )]));
        let text: String = (1..=30).map(|n| format!("row {n}\n")).collect();
        app.set_screen("%1".into(), Ok(text));
        let out = frame(&app, 70, 18);
        assert!(out.contains("row 30"), "{out}");
        assert!(!out.contains("row 1 "), "{out}");
        // scrolling back shows earlier rows
        app.hits.borrow_mut().max_scroll = 100;
        frame(&app, 70, 18);
        let max = app.hits.borrow().max_scroll;
        assert!(max > 0 && max < 100, "{max}");
        app.preview_scroll = max;
        let out = frame(&app, 70, 18);
        assert!(out.contains("row 1") && !out.contains("row 30"), "{out}");
    }

    #[test]
    fn falls_back_to_the_last_reply() {
        let mut app = demo();
        app.set_screen("%1".into(), Err("can't find pane".into()));
        app.set_preview("%1".into(), "the last reply".into());
        let out = frame(&app, 110, 14);
        assert!(out.contains("the last reply"), "{out}");
        assert!(out.contains("cannot capture the pane"), "{out}");
    }

    #[test]
    fn shows_hosts_their_sessions_and_the_ones_that_are_down() {
        let mut app = App::with_hosts(&["build".into(), "nas".into(), "away".into()]);
        app.local_name = "here".into();
        app.apply(DaemonEvent::Snapshot(vec![session(
            "%1",
            "claude",
            "idle",
            10,
            "local-win",
        )]));
        let mut remote = session("%1", "codex", "waiting", 90, "remote-win");
        remote.icon = Some("R".into());
        remote.label = Some("Remote Codex".into());
        app.set_host("build", Ok(vec![remote]));
        app.set_host("nas", Err("ssh: connect to host nas: timed out".into()));
        let out = frame(&app, 110, 14);
        assert!(out.contains("here"), "{out}");
        assert!(out.contains("build"), "{out}");
        assert!(out.contains("work:remote-win"), "{out}");
        assert!(out.contains("nas  unreachable: ssh: connect"), "{out}");
        assert!(out.contains("away  connecting..."), "{out}");
        // local first, the host's session after it
        assert!(out.find("local-win") < out.find("remote-win"), "{out}");
        // the preview names the host and the label comes from its daemon
        app.on_key(super::super::state::Key::Down);
        let out = frame(&app, 110, 14);
        assert!(out.contains("@build"), "{out}");
        assert!(out.contains("Remote Codex"), "{out}");
    }
}
