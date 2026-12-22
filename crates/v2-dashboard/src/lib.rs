//! Terminal views of a local Pulse snapshot.

use std::io::{self, IsTerminal};
use std::time::{Duration, Instant};

use ratatui::backend::{CrosstermBackend, TestBackend};
use ratatui::crossterm::cursor::Show;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode, size,
};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Sparkline};
use ratatui::{Frame, Terminal, TerminalOptions, Viewport};
use serde::Deserialize;

const VIEWS: [&str; 5] = [
    "Runtime",
    "Executions",
    "Dependencies",
    "Database",
    "Security",
];
const MAX_PAYLOAD: usize = 512 * 1024;
const MAX_ROWS: usize = 1000;
const MAX_TRACES: usize = 128;
const MAX_COLUMNS: usize = 500;
const REFRESH: Duration = Duration::from_secs(1);

#[derive(Default, Deserialize)]
#[serde(default)]
struct Model {
    runtime: Vec<String>,
    traces: Vec<Trace>,
    deps: Vec<String>,
    database: Vec<String>,
    security: Vec<String>,
    rates: Vec<u64>,
    notice: Vec<String>,
}

#[derive(Deserialize)]
struct Trace {
    label: String,
    lines: Vec<String>,
}

fn clean(value: &str) -> String {
    value
        .chars()
        .take(MAX_COLUMNS)
        .map(|ch| match ch {
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => ' ',
            ch if ch.is_control() => ' ',
            ch => ch,
        })
        .collect()
}

fn clean_rows(rows: &mut Vec<String>) {
    rows.truncate(MAX_ROWS);
    for row in rows {
        *row = clean(row);
    }
}

fn decode(json: &str) -> io::Result<Model> {
    if json.len() > MAX_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Pulse snapshot exceeds 512 KiB",
        ));
    }
    let mut model: Model = serde_json::from_str(json)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Pulse snapshot JSON"))?;
    for rows in [
        &mut model.runtime,
        &mut model.deps,
        &mut model.database,
        &mut model.security,
        &mut model.notice,
    ] {
        clean_rows(rows);
    }
    model.traces.truncate(MAX_TRACES);
    for trace in &mut model.traces {
        trace.label = clean(&trace.label);
        clean_rows(&mut trace.lines);
    }
    if model.rates.len() > MAX_ROWS {
        model.rates.drain(..model.rates.len() - MAX_ROWS);
    }
    for rate in &mut model.rates {
        *rate = (*rate).min(u64::from(u32::MAX));
    }
    Ok(model)
}

struct Dashboard {
    model: Model,
    view: usize,
    selected: usize,
    offset: usize,
    column: u16,
    stale: bool,
}

impl Dashboard {
    fn new(view: usize) -> io::Result<Self> {
        if view >= VIEWS.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Pulse dashboard view must be 0 through 4",
            ));
        }
        Ok(Self {
            model: Model::default(),
            view,
            selected: 0,
            offset: 0,
            column: 0,
            stale: false,
        })
    }

    fn current_rows(&self) -> &[String] {
        match self.view {
            0 => &self.model.runtime,
            1 => self
                .model
                .traces
                .get(self.selected)
                .map_or(&[], |trace| trace.lines.as_slice()),
            2 => &self.model.deps,
            3 => &self.model.database,
            _ => &self.model.security,
        }
    }

    fn replace(&mut self, model: Model) {
        if let Some(selected) = self.model.traces.get(self.selected) {
            self.selected = model
                .traces
                .iter()
                .position(|trace| trace.label == selected.label)
                .unwrap_or_else(|| self.selected.min(model.traces.len().saturating_sub(1)));
        }
        self.model = model;
        self.offset = self.offset.min(self.current_rows().len().saturating_sub(1));
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key.kind == KeyEventKind::Release {
            return true;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => return false,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return false,
            KeyCode::Char(page @ '1'..='5') => {
                self.view = page as usize - '1' as usize;
                self.offset = 0;
                self.column = 0;
            }
            KeyCode::Up | KeyCode::Down if self.view == 1 => {
                self.selected = if key.code == KeyCode::Up {
                    self.selected.saturating_sub(1)
                } else {
                    (self.selected + 1).min(self.model.traces.len().saturating_sub(1))
                };
                self.offset = 0;
                self.column = 0;
            }
            KeyCode::Up => self.offset = self.offset.saturating_sub(1),
            KeyCode::Down => self.advance(1),
            KeyCode::PageUp => self.offset = self.offset.saturating_sub(8),
            KeyCode::PageDown => self.advance(8),
            KeyCode::Left => self.column = self.column.saturating_sub(4),
            KeyCode::Right => {
                self.column = (self.column + 4).min((MAX_COLUMNS * 2) as u16);
            }
            _ => {}
        }
        true
    }

    fn advance(&mut self, rows: usize) {
        self.offset = (self.offset + rows).min(self.current_rows().len().saturating_sub(1));
    }

    fn render(&self, frame: &mut Frame<'_>) {
        let area = frame.area();
        if area.height < 5 || area.width < 12 {
            frame.render_widget(Paragraph::new(VIEWS[self.view]), area);
            return;
        }
        let has_notice = self.stale || !self.model.notice.is_empty();
        let [header, notice, body, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(has_notice)),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(area);
        let heading = if area.width >= 74 {
            let mut labels = vec![Span::styled(" Pulse  ", Style::new().bold())];
            for (i, name) in VIEWS.into_iter().enumerate() {
                let text = format!(" {} {name} ", i + 1);
                labels.push(if self.view == i {
                    Span::styled(text, Style::new().black().on_cyan().bold())
                } else {
                    Span::raw(text)
                });
            }
            Line::from(labels)
        } else {
            Line::from(format!(" Pulse / {}", VIEWS[self.view])).bold()
        };
        frame.render_widget(heading, header);
        if has_notice {
            let message = if self.stale {
                "Refresh failed; waiting for next snapshot"
            } else {
                &self.model.notice[0]
            };
            frame.render_widget(Line::from(message).yellow(), notice);
        }
        match self.view {
            0 => self.render_runtime(frame, body),
            1 => self.render_traces(frame, body),
            2..=4 => self.render_rows(frame, body, VIEWS[self.view], "No data available"),
            _ => unreachable!(),
        }
        let help = if self.view == 1 {
            "1-5 views  q quit  ↑↓ trace  PgUp/PgDn tree  ←→ pan"
        } else {
            "1-5 views  q quit  ↑↓ scroll  ←→ pan"
        };
        frame.render_widget(Line::from(help).fg(Color::Gray), footer);
    }

    fn render_rows(&self, frame: &mut Frame<'_>, area: Rect, title: &str, empty: &str) {
        let rows = self.current_rows();
        let lines: Vec<_> = if rows.is_empty() {
            vec![Line::from(empty).fg(Color::Gray)]
        } else {
            rows.iter()
                .skip(self.offset)
                .take(area.height.into())
                .map(|row| Line::from(row.as_str()))
                .collect()
        };
        frame.render_widget(
            Paragraph::new(lines)
                .block(Block::bordered().title(title))
                .scroll((0, self.column)),
            area,
        );
    }

    fn render_runtime(&self, frame: &mut Frame<'_>, area: Rect) {
        if area.height < 9 {
            self.render_rows(frame, area, "Runtime", "Waiting for runtime samples");
            return;
        }
        let [metrics, chart] = if area.width >= 80 {
            Layout::horizontal([Constraint::Percentage(58), Constraint::Percentage(42)]).areas(area)
        } else {
            Layout::vertical([Constraint::Min(5), Constraint::Length(4)]).areas(area)
        };
        self.render_rows(frame, metrics, "Runtime", "Waiting for runtime samples");
        let count = usize::from(chart.width.saturating_sub(2));
        let data = &self.model.rates[self.model.rates.len().saturating_sub(count)..];
        let title = "Requests/s";
        if let Some(rate) = data.last() {
            let title = format!("{title} · {}.{:03}", rate / 1000, rate % 1000);
            frame.render_widget(
                Sparkline::default()
                    .block(Block::bordered().title(title))
                    .data(data)
                    .cyan(),
                chart,
            );
        } else {
            frame.render_widget(
                Paragraph::new("Waiting for samples").block(Block::bordered().title(title)),
                chart,
            );
        }
    }

    fn render_traces(&self, frame: &mut Frame<'_>, area: Rect) {
        let Some(trace) = self.model.traces.get(self.selected) else {
            self.render_rows(frame, area, "Executions", "No executions recorded");
            return;
        };
        let title = format!(
            " {}/{} {} ",
            self.selected + 1,
            self.model.traces.len(),
            trace.label
        );
        if area.width < 80 {
            self.render_rows(frame, area, &title, "No execution steps recorded");
            return;
        }
        let [list, tree] =
            Layout::horizontal([Constraint::Percentage(33), Constraint::Percentage(67)])
                .areas(area);
        let visible = usize::from(list.height.saturating_sub(2));
        let start = (self.selected + 1).saturating_sub(visible);
        let labels: Vec<_> = self
            .model
            .traces
            .iter()
            .enumerate()
            .skip(start)
            .take(visible)
            .map(|(index, row)| {
                if index == self.selected {
                    Line::from(row.label.as_str()).black().on_cyan()
                } else {
                    Line::from(row.label.as_str())
                }
            })
            .collect();
        frame.render_widget(
            Paragraph::new(labels).block(Block::bordered().title("Executions")),
            list,
        );
        self.render_rows(frame, tree, &title, "No execution steps recorded");
    }
}

fn bounded_area(width: u16, height: u16) -> Rect {
    Rect::new(0, 0, width.clamp(1, 240), height.clamp(1, 100))
}

/// Render one view from a JSON snapshot using Ratatui's in-memory terminal backend.
pub fn snapshot(json: &str, view: usize, width: u16, height: u16) -> io::Result<String> {
    let mut dashboard = Dashboard::new(view)?;
    dashboard.replace(decode(json)?);
    let area = bounded_area(width, height);
    let mut terminal = Terminal::new(TestBackend::new(area.width, area.height))
        .expect("in-memory terminal is infallible");
    terminal
        .draw(|frame| dashboard.render(frame))
        .expect("in-memory terminal is infallible");
    let mut output = String::new();
    let buffer = terminal.backend().buffer();
    for row in buffer.content().chunks(usize::from(area.width)) {
        let line: String = row.iter().map(|cell| cell.symbol()).collect();
        output.push_str(line.trim_end());
        output.push('\n');
    }
    Ok(output)
}

struct TerminalSession {
    active: bool,
}

impl TerminalSession {
    fn enter() -> io::Result<Self> {
        enable_raw_mode()?;
        let session = Self { active: true };
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(session)
    }

    fn restore(&mut self) -> io::Result<()> {
        let screen = execute!(io::stdout(), LeaveAlternateScreen, Show);
        let raw = disable_raw_mode();
        self.active = screen.is_err() || raw.is_err();
        screen.and(raw)
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if self.active {
            let _ = self.restore();
        }
    }
}

/// Open the dashboard on a terminal and refresh it from the local snapshot callback.
pub fn run(mut fetch: impl FnMut() -> io::Result<String>, view: usize) -> io::Result<()> {
    let mut dashboard = Dashboard::new(view)?;
    if !(io::stdin().is_terminal() && io::stdout().is_terminal()) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "open Pulse dashboard on an interactive terminal",
        ));
    }
    let mut session = TerminalSession::enter()?;
    let (width, height) = size()?;
    let mut area = bounded_area(width, height);
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::with_options(
        backend,
        TerminalOptions {
            viewport: Viewport::Fixed(area),
        },
    )?;
    let mut next_refresh = Instant::now();
    let mut redraw = true;
    loop {
        if Instant::now() >= next_refresh {
            match fetch().and_then(|json| decode(&json)) {
                Ok(model) => {
                    dashboard.replace(model);
                    dashboard.stale = false;
                }
                Err(_) => dashboard.stale = true,
            }
            next_refresh = Instant::now() + REFRESH;
            redraw = true;
        }
        if redraw {
            let (width, height) = size()?;
            let resized = bounded_area(width, height);
            if resized != area {
                terminal.resize(resized)?;
                area = resized;
            }
            terminal.draw(|frame| dashboard.render(frame))?;
        }
        redraw = false;
        if event::poll(next_refresh.saturating_duration_since(Instant::now()))? {
            match event::read()? {
                Event::Key(key) => {
                    if !dashboard.handle_key(key) {
                        break;
                    }
                    redraw = true;
                }
                Event::Resize(..) => redraw = true,
                _ => {}
            }
        }
    }
    drop(terminal);
    session.restore()
}

#[cfg(test)]
mod tests;
