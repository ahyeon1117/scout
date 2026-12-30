use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};
use ratatui::Frame;
use scout::app::AppState;
use scout::scanner::{format_size, scan_path, ScanResult};
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub fn run(initial_scan: ScanResult) -> io::Result<()> {
    let mut app = AppState::new(initial_scan);
    let mut terminal = ratatui::init();
    let res = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    res
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut AppState) -> io::Result<()> {
    let mut table_state = TableState::default();

    loop {
        let visible = app.visible_ids();
        if visible.is_empty() {
            app.selected = 0;
            table_state.select(None);
        } else {
            if app.selected >= visible.len() {
                app.selected = visible.len() - 1;
            }
            table_state.select(Some(app.selected));
        }

        terminal.draw(|frame| draw_ui(frame, app, &visible, &mut table_state))?;

        if !event::poll(Duration::from_millis(100))? {
            continue;
        }
        let Event::Key(key) = event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(());
        }

        app.status = None;

        if app.search_focused {
            match key.code {
                KeyCode::Esc => {
                    app.set_query(String::new());
                    app.search_focused = false;
                }
                KeyCode::Enter => {
                    if app.is_searching() {
                        app.enter_selected();
                    } else {
                        app.search_focused = false;
                    }
                }
                KeyCode::Up => app.move_up(),
                KeyCode::Down => app.move_down(),
                KeyCode::Backspace => {
                    let mut q = app.query.clone();
                    q.pop();
                    app.set_query(q);
                }
                KeyCode::Char('o') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    reveal_selected(app);
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    let mut q = app.query.clone();
                    q.push(c);
                    app.set_query(q);
                }
                _ => {}
            }
        } else {
            match key.code {
                KeyCode::Char('q') => return Ok(()),
                KeyCode::Esc => {
                    if app.is_searching() {
                        app.set_query(String::new());
                    } else {
                        return Ok(());
                    }
                }
                KeyCode::Char('/') => {
                    app.search_focused = true;
                }
                KeyCode::Char('f') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    app.search_focused = true;
                }
                KeyCode::Up | KeyCode::Char('k') => app.move_up(),
                KeyCode::Down | KeyCode::Char('j') => app.move_down(),
                KeyCode::PageUp => {
                    app.selected = app.selected.saturating_sub(15);
                }
                KeyCode::PageDown => {
                    let max_idx = visible.len().saturating_sub(1);
                    app.selected = (app.selected + 15).min(max_idx);
                }
                KeyCode::Home | KeyCode::Char('g') => app.selected = 0,
                KeyCode::End | KeyCode::Char('G') => {
                    app.selected = visible.len().saturating_sub(1);
                }
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => app.enter_selected(),
                KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => app.go_up(),
                KeyCode::Char('s') => app.cycle_sort(),
                KeyCode::Char('o') => reveal_selected(app),
                KeyCode::Char('r') => {
                    let root_path = app.scan.root_path.clone();
                    match scan_path(&root_path) {
                        Ok(new_scan) => app.replace_scan(new_scan),
                        Err(err) => app.status = Some(format!("Rescan failed: {err}")),
                    }
                }
                _ => {}
            }
        }
    }
}

fn reveal_selected(app: &mut AppState) {
    let Some(id) = app.selected_node_id() else {
        return;
    };
    let path = app.scan.path_of(id);
    let name = app.scan.name(id).to_string();
    match reveal_in_os(&path) {
        Ok(()) => app.status = Some(format!("Revealed {name}")),
        Err(err) => app.status = Some(format!("Open failed: {err}")),
    }
}

fn reveal_in_os(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-R").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = path.parent().unwrap_or(path);
        Command::new("xdg-open").arg(target).spawn()?;
        Ok(())
    }
}

fn draw_ui(
    frame: &mut Frame,
    app: &AppState,
    visible: &[usize],
    table_state: &mut TableState,
) {
    let areas = Layout::vertical([
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .split(frame.area());

    draw_header(frame, app, areas[0]);
    draw_search_bar(frame, app, visible.len(), areas[1]);
    draw_table(frame, app, visible, table_state, areas[2]);
    draw_footer(frame, app, areas[3]);
}

fn draw_header(frame: &mut Frame, app: &AppState, area: ratatui::layout::Rect) {
    let cur = app.scan.node(app.current_dir);
    let root = app.scan.node(app.scan.root);
    let cur_path = app.scan.path_of(app.current_dir);
    let err_part = if app.scan.skipped_errors > 0 {
        format!("  |  {} skipped", app.scan.skipped_errors)
    } else {
        String::new()
    };

    let line = Line::from(vec![
        Span::styled(
            " SCOUT ",
            Style::default()
                .bg(Color::Cyan)
                .fg(Color::Black)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            cur_path.display().to_string(),
            Style::default().fg(Color::White).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  |  {}  |  {} files, {} dirs  |  {} ms  |  Sort: {}{}",
                format_size(cur.size),
                cur.file_count,
                cur.dir_count,
                app.scan.elapsed_ms,
                app.sort_mode.label(),
                err_part,
            ),
            Style::default().fg(Color::Gray),
        ),
    ]);

    let title = format!(
        " Indexed: {} items ({}) ",
        root.file_count + root.dir_count,
        format_size(app.scan.approx_memory_bytes() as u64),
    );
    let header = Paragraph::new(line).block(
        Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(header, area);
}

fn draw_search_bar(
    frame: &mut Frame,
    app: &AppState,
    match_count: usize,
    area: ratatui::layout::Rect,
) {
    let (border_color, title) = if app.search_focused {
        (
            Color::Cyan,
            format!(" Search (active - {match_count} matches, Esc to clear) "),
        )
    } else if app.is_searching() {
        (Color::Yellow, format!(" Search ({match_count} matches) "))
    } else {
        (
            Color::DarkGray,
            " Search (press / or Ctrl+F for instant search) ".to_string(),
        )
    };

    let content = if app.query.is_empty() && !app.search_focused {
        Span::styled(
            "Type filename, path tokens (e.g. 'src main'), or fuzzy letters...",
            Style::default().fg(Color::DarkGray),
        )
    } else if app.search_focused {
        Span::styled(
            format!("> {}_", app.query),
            Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(format!("> {}", app.query), Style::default().fg(Color::Yellow))
    };

    let search = Paragraph::new(Line::from(content)).block(
        Block::default()
            .borders(Borders::ALL)
            .title(title)
            .border_style(Style::default().fg(border_color)),
    );
    frame.render_widget(search, area);
}

fn draw_table(
    frame: &mut Frame,
    app: &AppState,
    visible: &[usize],
    table_state: &mut TableState,
    area: ratatui::layout::Rect,
) {
    if app.is_searching() {
        let rows: Vec<Row> = visible
            .iter()
            .map(|&id| {
                let n = app.scan.node(id);
                let kind = if n.is_dir() { "[DIR]" } else { "     " };
                let kind_style = if n.is_dir() {
                    Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                let rel = app.scan.rel_path_of(id);
                Row::new(vec![
                    Cell::from(kind).style(kind_style),
                    Cell::from(format!("{:>10}", format_size(n.size)))
                        .style(Style::default().fg(Color::Yellow)),
                    Cell::from(app.scan.name(id)).style(Style::default().fg(Color::White)),
                    Cell::from(rel.display().to_string()).style(Style::default().fg(Color::Gray)),
                ])
            })
            .collect();

        let table = Table::new(
            rows,
            [
                Constraint::Length(6),
                Constraint::Length(11),
                Constraint::Percentage(32),
                Constraint::Percentage(58),
            ],
        )
        .header(
            Row::new(["Type", "      Size", "Name", "Path"])
                .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        )
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" Search Results ")
                .border_style(Style::default().fg(Color::DarkGray)),
        )
        .row_highlight_style(
            Style::default()
                .bg(Color::DarkGray)
                .add_modifier(Modifier::BOLD),
        );

        frame.render_stateful_widget(table, area, table_state);
        return;
    }

    let parent_size = app.scan.node(app.current_dir).size;
    let rows: Vec<Row> = visible
        .iter()
        .map(|&id| {
            let n = app.scan.node(id);
            let ratio = if parent_size > 0 {
                (n.size as f64 / parent_size as f64).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let pct = ratio * 100.0;
            let (bar, bar_color) = usage_bar(ratio, 16);
            let kind = if n.is_dir() { "[DIR]" } else { "     " };
            let name_style = if n.is_dir() {
                Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };

            Row::new(vec![
                Cell::from(kind).style(name_style),
                Cell::from(format!("{:>10}", format_size(n.size)))
                    .style(Style::default().fg(Color::Yellow)),
                Cell::from(format!("{pct:>5.1}%")).style(Style::default().fg(bar_color)),
                Cell::from(bar).style(Style::default().fg(bar_color)),
                Cell::from(format!("{:>8}", n.file_count)).style(Style::default().fg(Color::Gray)),
                Cell::from(app.scan.name(id)).style(name_style),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Length(11),
            Constraint::Length(7),
            Constraint::Length(17),
            Constraint::Length(9),
            Constraint::Min(20),
        ],
    )
    .header(
        Row::new(["Type", "      Size", "Share", "Usage", "   Files", "Name"])
            .style(Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
    )
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" Disk Usage Tree ")
            .border_style(Style::default().fg(Color::DarkGray)),
    )
    .row_highlight_style(
        Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
    );

    frame.render_stateful_widget(table, area, table_state);
}

fn usage_bar(ratio: f64, width: usize) -> (String, Color) {
    let filled = (ratio * width as f64).round() as usize;
    let filled = filled.min(width);
    let empty = width - filled;
    let bar = format!("{}{}", "█".repeat(filled), "░".repeat(empty));
    let color = if ratio >= 0.5 {
        Color::Red
    } else if ratio >= 0.2 {
        Color::Yellow
    } else {
        Color::Green
    };
    (bar, color)
}

fn draw_footer(frame: &mut Frame, app: &AppState, area: ratatui::layout::Rect) {
    let help = if app.search_focused {
        "↑↓ Select  |  Enter Jump to item  |  Ctrl+O Reveal  |  Esc Clear & Exit Search"
    } else {
        "↑↓/jk Move  |  Enter/→ Open  |  Bksp/← Up  |  / Search  |  s Sort  |  o Reveal  |  r Rescan  |  q Quit"
    };

    let line = if let Some(status) = &app.status {
        Line::from(vec![
            Span::styled(
                format!(" {status}  |  "),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(help, Style::default().fg(Color::DarkGray)),
        ])
    } else {
        Line::from(Span::styled(
            format!(" {help}"),
            Style::default().fg(Color::Gray),
        ))
    };

    frame.render_widget(Paragraph::new(line), area);
}
