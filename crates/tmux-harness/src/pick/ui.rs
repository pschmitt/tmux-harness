//! Drawing. Everything with content logic lives in `state`.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row, Table, TableState};

use super::state::{App, Mode, row_cells, wrap_text};

fn state_style(state: Option<&str>) -> Style {
    match state {
        Some("waiting") => Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
        Some("error") => Style::new().fg(Color::Red),
        Some("done") => Style::new().fg(Color::Green),
        Some("working") => Style::new().fg(Color::Cyan),
        _ => Style::new().fg(Color::DarkGray),
    }
}

pub fn draw(f: &mut Frame, app: &App, now: u64) {
    let [header, list, preview, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Percentage(55),
        Constraint::Min(0),
        Constraint::Length(1),
    ])
    .areas(f.area());

    // Header
    let mut spans = vec![
        Span::styled(
            "tmux-harness pick",
            Style::new().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!(
            "  {} of {} sessions",
            app.visible().len(),
            app.total()
        )),
    ];
    if !app.filter.is_empty() {
        spans.push(Span::raw(format!("  filter: {}", app.filter)));
    }
    if !app.connected {
        spans.push(Span::styled(
            "  daemon disconnected, retrying",
            Style::new().fg(Color::Red),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), header);

    // List
    let visible = app.visible();
    let rows: Vec<Row> = visible
        .iter()
        .map(|s| {
            let c = row_cells(s, now);
            Row::new(vec![
                Cell::from(c[0].clone()).style(state_style(s.state.as_deref())),
                Cell::from(c[1].clone()),
                Cell::from(c[2].clone()),
                Cell::from(c[3].clone()),
                Cell::from(c[4].clone()).style(Style::new().fg(Color::DarkGray)),
                Cell::from(c[5].clone()).style(Style::new().fg(Color::Gray)),
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Length(22),
            Constraint::Length(26),
            Constraint::Length(4),
            Constraint::Fill(1),
        ],
    )
    .header(
        Row::new(["STATE", "AGENT", "SESSION:WINDOW", "TITLE", "AGE", "LAST"])
            .style(Style::new().add_modifier(Modifier::DIM)),
    )
    .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
    .highlight_symbol("> ")
    .block(Block::bordered());
    let mut table_state = TableState::default().with_selected(app.selected_index());
    f.render_stateful_widget(table, list, &mut table_state);
    if visible.is_empty() {
        let msg = if app.total() == 0 {
            "No agent sessions found."
        } else {
            "No session matches the filter."
        };
        let inner = Block::bordered().inner(list);
        f.render_widget(
            Paragraph::new(msg),
            inner.offset(ratatui::layout::Offset { x: 0, y: 1 }),
        );
    }

    // Preview: the tail of the selected session's last reply
    if preview.height > 2 {
        let selected = app.selected();
        let title = selected.as_ref().map_or("preview".to_string(), |s| {
            format!(" {} {}:{} ", s.agent, s.tmux_session, s.window_name)
        });
        let block = Block::bordered().title(title);
        let inner = block.inner(preview);
        let text = match (&app.preview, &selected) {
            (Some((pane, text)), Some(s)) if *pane == s.pane_id => text.as_str(),
            (_, Some(_)) => "loading...",
            _ => "",
        };
        let lines = wrap_text(text, inner.width as usize);
        let skip = lines.len().saturating_sub(inner.height as usize);
        let shown: Vec<Line> = lines.into_iter().skip(skip).map(Line::from).collect();
        f.render_widget(Paragraph::new(shown).block(block), preview);
    }

    // Footer: input line or help
    let footer_line = match app.mode {
        Mode::Filter => Line::from(vec![
            Span::styled("/", Style::new().fg(Color::Yellow)),
            Span::raw(app.filter.clone()),
            Span::styled("█", Style::new().fg(Color::Gray)),
        ]),
        Mode::Send => Line::from(vec![
            Span::styled("send> ", Style::new().fg(Color::Yellow)),
            Span::raw(app.input.clone()),
            Span::styled("█", Style::new().fg(Color::Gray)),
        ]),
        Mode::Normal if !app.status.is_empty() => {
            Line::styled(app.status.clone(), Style::new().fg(Color::Yellow))
        }
        Mode::Normal => Line::styled(
            "enter switch  / filter  s send  j/k move  q quit",
            Style::new().add_modifier(Modifier::DIM),
        ),
    };
    f.render_widget(Paragraph::new(footer_line), footer);
}
