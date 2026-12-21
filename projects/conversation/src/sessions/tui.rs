use ::model::OutputSink;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

const MAX_LINES: usize = 10_000;

const MAX_HISTORY: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Follow {
    Bottom,
    Manual,
}

#[derive(Debug)]
pub struct TuiApp {
    lines: Vec<String>,
    partial: String,
    input: String,
    cursor: usize,
    scroll: u16,
    follow: Follow,
    history: Vec<String>,
    history_idx: Option<usize>,
    saved_input: String,
    pub busy: bool,
    prompt: String,
    pub should_quit: bool,
}

impl TuiApp {
    #[must_use]
    pub fn new(prompt: &str) -> Self {
        Self {
            lines: Vec::new(),
            partial: String::new(),
            input: String::new(),
            cursor: 0,
            scroll: 0,
            follow: Follow::Bottom,
            history: Vec::new(),
            history_idx: None,
            saved_input: String::new(),
            busy: false,
            prompt: prompt.to_owned(),
            should_quit: false,
        }
    }

    pub fn append(&mut self, text: &str) {
        for ch in text.chars() {
            if ch == '\n' {
                let line = std::mem::take(&mut self.partial);
                self.lines.push(line);
            } else {
                self.partial.push(ch);
            }
        }
        self.trim_scrollback();
        if self.follow == Follow::Bottom {
            self.scroll_to_bottom();
        }
    }

    pub fn push_line(&mut self, line: impl Into<String>) {
        if !self.partial.is_empty() {
            self.lines.push(std::mem::take(&mut self.partial));
        }
        self.lines.push(line.into());
        self.trim_scrollback();
        if self.follow == Follow::Bottom {
            self.scroll_to_bottom();
        }
    }

    fn trim_scrollback(&mut self) {
        if self.lines.len() > MAX_LINES {
            let excess = self.lines.len() - MAX_LINES;
            self.lines.drain(..excess);
        }
    }

    const fn scroll_to_bottom(&mut self) {
        self.follow = Follow::Bottom;
    }

    fn before_cursor(&self) -> &str {
        self.input.get(..self.cursor).unwrap_or(&self.input)
    }

    fn after_cursor(&self) -> &str {
        self.input.get(self.cursor..).unwrap_or_default()
    }

    fn previous_char_start(&self) -> usize {
        self.before_cursor()
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> TuiAction {
        match (key.modifiers, key.code) {
            (KeyModifiers::CONTROL, KeyCode::Char('c')) => return self.interrupt(),
            (KeyModifiers::CONTROL, KeyCode::Char('d')) if self.input.is_empty() => {
                self.should_quit = true;
                return TuiAction::Quit;
            }
            (_, KeyCode::Enter) => return self.submit(),
            (_, KeyCode::Up) if key.modifiers != KeyModifiers::SHIFT => self.history_back(),
            (_, KeyCode::Down) if key.modifiers != KeyModifiers::SHIFT => self.history_forward(),
            (KeyModifiers::SHIFT, KeyCode::Up) => self.scroll_up(1),
            (KeyModifiers::SHIFT, KeyCode::Down) => self.scroll_down(1),
            (_, KeyCode::PageUp) => self.scroll_up(10),
            (_, KeyCode::PageDown) => self.scroll_down(10),
            (modifiers, code) => self.edit(modifiers, code),
        }
        TuiAction::None
    }

    fn interrupt(&mut self) -> TuiAction {
        if self.busy {
            return TuiAction::Cancel;
        }
        if self.input.is_empty() {
            self.should_quit = true;
            return TuiAction::Quit;
        }
        self.input.clear();
        self.cursor = 0;
        TuiAction::None
    }

    fn submit(&mut self) -> TuiAction {
        let text = self.input.trim().to_owned();
        if text.is_empty() {
            return TuiAction::None;
        }
        self.history.push(text.clone());
        if self.history.len() > MAX_HISTORY {
            let excess = self.history.len() - MAX_HISTORY;
            self.history.drain(..excess);
        }
        self.history_idx = None;
        self.input.clear();
        self.cursor = 0;
        TuiAction::Submit(text)
    }

    fn edit(&mut self, modifiers: KeyModifiers, code: KeyCode) {
        match (modifiers, code) {
            (KeyModifiers::CONTROL, KeyCode::Char('u')) => {
                self.input.drain(..self.cursor);
                self.cursor = 0;
            }
            (KeyModifiers::CONTROL, KeyCode::Char('k')) => self.input.truncate(self.cursor),
            (KeyModifiers::CONTROL, KeyCode::Char('a')) | (_, KeyCode::Home) => self.cursor = 0,
            (KeyModifiers::CONTROL, KeyCode::Char('e')) | (_, KeyCode::End) => {
                self.cursor = self.input.len();
            }
            (KeyModifiers::CONTROL, KeyCode::Char('w')) => self.delete_word_back(),
            (_, KeyCode::Backspace) if self.cursor > 0 => {
                self.cursor = self.previous_char_start();
                self.input.remove(self.cursor);
            }
            (_, KeyCode::Delete) if self.cursor < self.input.len() => {
                self.input.remove(self.cursor);
            }
            (_, KeyCode::Left) if self.cursor > 0 => self.cursor = self.previous_char_start(),
            (_, KeyCode::Right) if self.cursor < self.input.len() => {
                let c = self.after_cursor().chars().next().unwrap_or('\0');
                self.cursor += c.len_utf8();
            }
            (_, KeyCode::Char(c)) => {
                self.input.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
    }

    fn delete_word_back(&mut self) {
        let new_end = self
            .before_cursor()
            .trim_end()
            .rfind(' ')
            .map_or(0, |i| i + 1);
        self.input.drain(new_end..self.cursor);
        self.cursor = new_end;
    }

    const fn scroll_up(&mut self, rows: u16) {
        self.scroll = self.scroll.saturating_add(rows);
        self.follow = Follow::Manual;
    }

    const fn scroll_down(&mut self, rows: u16) {
        self.scroll = self.scroll.saturating_sub(rows);
        if self.scroll == 0 {
            self.follow = Follow::Bottom;
        }
    }

    fn show_history(&mut self, idx: usize) {
        self.history_idx = Some(idx);
        self.input = self.history.get(idx).cloned().unwrap_or_default();
    }

    fn history_back(&mut self) {
        if self.history.is_empty() {
            return;
        }
        match self.history_idx {
            None => {
                self.saved_input = self.input.clone();
                self.show_history(self.history.len() - 1);
            }
            Some(0) => {}
            Some(idx) => self.show_history(idx - 1),
        }
        self.cursor = self.input.len();
    }

    fn history_forward(&mut self) {
        match self.history_idx {
            None => {}
            Some(idx) if idx + 1 >= self.history.len() => {
                self.history_idx = None;
                self.input = std::mem::take(&mut self.saved_input);
            }
            Some(idx) => self.show_history(idx + 1),
        }
        self.cursor = self.input.len();
    }
}

#[derive(Debug)]
pub enum TuiAction {
    Submit(String),
    Cancel,
    Quit,
    None,
}

fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

pub fn render(f: &mut Frame<'_>, app: &TuiApp) {
    let input_height = input_box_height(app, f.area().width);
    let [output, input] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(input_height)])
        .areas(f.area());
    render_output(f, app, output);
    render_input(f, app, input);
}

fn cursor_offset(app: &TuiApp) -> usize {
    app.prompt.width() + 1 + app.before_cursor().width()
}

fn input_box_height(app: &TuiApp, total_width: u16) -> u16 {
    let inner_width = usize::from(total_width.saturating_sub(2));
    if inner_width == 0 {
        return 3;
    }
    let cursor_row = cursor_offset(app) / inner_width;
    to_u16(cursor_row + 1).saturating_add(2)
}

fn render_output(f: &mut Frame<'_>, app: &TuiApp, area: Rect) {
    let inner_height = usize::from(area.height.saturating_sub(2));
    let inner_width = usize::from(area.width.saturating_sub(2));

    let stripped: Vec<String> = {
        let mut v: Vec<String> = app.lines.iter().map(|s| strip_ansi(s)).collect();
        if !app.partial.is_empty() {
            v.push(strip_ansi(&app.partial));
        }
        v
    };

    let total_display_rows: usize = stripped
        .iter()
        .map(|s| {
            let w = s.width();
            if inner_width == 0 || w == 0 {
                1
            } else {
                w.div_ceil(inner_width)
            }
        })
        .sum();

    let display: Vec<Line<'_>> = stripped.iter().map(|s| Line::from(s.as_str())).collect();

    let bottom = total_display_rows.saturating_sub(inner_height);
    let scroll_from_top = match app.follow {
        Follow::Bottom => bottom,
        Follow::Manual => bottom.saturating_sub(usize::from(app.scroll)),
    };

    let title = if app.busy {
        " output (running…) "
    } else {
        " output "
    };

    let paragraph = Paragraph::new(display)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(if app.busy {
                    Color::Yellow
                } else {
                    Color::DarkGray
                })),
        )
        .wrap(Wrap { trim: false })
        .scroll((to_u16(scroll_from_top), 0));

    f.render_widget(paragraph, area);
}

fn render_input(f: &mut Frame<'_>, app: &TuiApp, area: Rect) {
    let style = if app.busy {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default().fg(Color::White)
    };

    let input_widget = Paragraph::new(Line::from(vec![
        Span::styled(&app.prompt, Style::default().fg(Color::Cyan)),
        Span::raw(" "),
        Span::styled(&app.input, style),
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .title(" input ")
            .border_style(Style::default().fg(Color::Cyan)),
    )
    .wrap(Wrap { trim: false });

    f.render_widget(input_widget, area);

    let inner_width = usize::from(area.width.saturating_sub(2));
    if inner_width == 0 {
        return;
    }
    let col_offset = cursor_offset(app);
    let cursor_x = area.x + 1 + to_u16(col_offset % inner_width);
    let cursor_y = area.y + 1 + to_u16(col_offset / inner_width);
    if cursor_x < area.x + area.width - 1 && cursor_y < area.y + area.height - 1 {
        f.set_cursor_position((cursor_x, cursor_y));
    }
}

#[must_use]
pub fn tui_sink(tx: mpsc::UnboundedSender<String>) -> OutputSink {
    let writer = TuiWriter(tx);
    Arc::new(Mutex::new(Box::new(writer)))
}

struct TuiWriter(mpsc::UnboundedSender<String>);

impl Write for TuiWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let s = String::from_utf8_lossy(buf).to_string();
        self.0.send(s).ok();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub type TuiTerminal = Terminal<CrosstermBackend<io::Stdout>>;

pub fn setup_terminal() -> io::Result<TuiTerminal> {
    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = io::stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    Terminal::new(backend)
}

pub fn restore_terminal(terminal: &mut TuiTerminal) {
    drop(crossterm::terminal::disable_raw_mode());
    drop(crossterm::execute!(
        terminal.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    ));
    drop(terminal.show_cursor());
}

fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let mut in_escape = false;
    for c in s.chars() {
        if in_escape {
            if c.is_ascii_alphabetic() {
                in_escape = false;
            }
        } else if c == '\x1b' {
            in_escape = true;
        } else {
            result.push(c);
        }
    }
    result
}
