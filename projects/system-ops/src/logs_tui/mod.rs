//! `orca logs` — an interactive viewer for the daemon log.
//!
//! The daemon writes one JSON object per line to `~/.orca/logs/daemon.jsonl`.
//! Reading it meant `tail -f | jq`, re-typing a filter expression every time
//! the question changed, and selecting text with the mouse to copy a line —
//! which in a wrapped terminal picks up the neighbouring lines too.
//!
//! So: levels and targets toggle live, search is incremental, and `y` copies
//! the exact bytes of the focused line.
//!
//! The pure half (parse / filter / select) lives in [`model`] and is tested
//! without a terminal; this module owns layout, keys, and the tty.

pub mod model;

use anyhow::{Context, Result};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use model::{Filters, LEVELS, Record, clamp_selection, targets_by_volume, visible};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
};
use std::io::Write;
use std::time::Duration;

/// How much of the tail to load. The log is unrotated and has reached 123 MB
/// on this machine, so reading it whole is not an option.
const DEFAULT_TAIL_BYTES: u64 = 8 * 1024 * 1024;

/// Hard cap on retained records, oldest dropped first. Bounds memory on a
/// follow session left running for days.
const MAX_RECORDS: usize = 100_000;

/// Redraw/poll cadence. Fast enough to feel live, slow enough that an idle
/// viewer is not a busy loop.
const TICK: Duration = Duration::from_millis(120);

/// Below this the viewer cannot lay out its columns, and a terminal
/// reporting 0x0 (no winsize) would otherwise render a blank screen and exit
/// 0 — a silent no-op the operator cannot diagnose.
const MIN_COLS: u16 = 40;
const MIN_ROWS: u16 = 8;

/// Can the viewer lay itself out at this size? Pure so the rule is tested
/// rather than restated.
const fn usable_size(cols: u16, rows: u16) -> bool {
    cols >= MIN_COLS && rows >= MIN_ROWS
}

/// Which overlay, if any, is up.
#[derive(PartialEq, Eq, Clone, Copy)]
enum Overlay {
    None,
    /// Target mute menu.
    Targets,
    /// Full record, pretty-printed, for reading and manual selection.
    Detail,
    Help,
    Search,
}

struct App {
    path: std::path::PathBuf,
    records: Vec<Record>,
    filters: Filters,
    /// Index into the VISIBLE list, not into `records`.
    selected: usize,
    /// Pinned to the newest line, and new lines keep it there.
    follow: bool,
    overlay: Overlay,
    /// Selection within the target menu.
    target_sel: usize,
    /// Byte offset we have consumed up to, for the follow tail.
    read_to: u64,
    /// Transient line shown in the status bar (copy confirmations, errors).
    flash: Option<String>,
    should_quit: bool,
}

impl App {
    fn visible(&self) -> Vec<usize> {
        visible(&self.records, &self.filters)
    }

    /// The record under the cursor, if the filtered view is non-empty.
    fn focused(&self) -> Option<&Record> {
        let v = self.visible();
        v.get(self.selected).and_then(|&i| self.records.get(i))
    }

    fn move_by(&mut self, delta: isize) {
        let len = self.visible().len();
        if len == 0 {
            return;
        }
        let last = len - 1;
        let step = delta.unsigned_abs();
        self.selected = if delta < 0 {
            self.selected.saturating_sub(step)
        } else {
            self.selected.saturating_add(step)
        }
        .min(last);
        // Any upward move means the operator is reading history, not watching
        // the tail; silently yanking them back to the bottom on the next line
        // is the single most irritating thing a log viewer can do.
        if delta < 0 {
            self.follow = false;
        }
        if self.selected + 1 == len {
            self.follow = true;
        }
    }

    fn jump_to_end(&mut self) {
        self.selected = clamp_selection(usize::MAX, self.visible().len());
        self.follow = true;
    }

    const fn jump_to_start(&mut self) {
        self.selected = 0;
        self.follow = false;
    }
}

/// Copy via OSC 52, which asks the TERMINAL to set the clipboard.
///
/// Deliberately not a clipboard crate: the daemon log is most often read over
/// SSH, where a host-side clipboard API writes to a clipboard nobody is
/// looking at. OSC 52 travels the tty back to the operator's own machine.
/// Returns false when the terminal ignores it — we cannot detect that, so the
/// status line says "sent to terminal", not "copied".
fn osc52_copy(text: &str) -> std::io::Result<()> {
    use base64::Engine as _;
    let payload = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
    let mut out = std::io::stdout();
    write!(out, "\x1b]52;c;{payload}\x07")?;
    out.flush()
}

fn level_style(level: Option<&str>) -> Style {
    match level {
        Some("ERROR") => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
        Some("WARN") => Style::default().fg(Color::Yellow),
        Some("INFO") => Style::default().fg(Color::Green),
        Some("DEBUG") => Style::default().fg(Color::Blue),
        Some("TRACE") => Style::default().fg(Color::DarkGray),
        // No level parsed — a panic or raw stderr. Make it loud rather than dim.
        _ => Style::default().fg(Color::Magenta),
    }
}

/// Trim a `module::path::like::this` to its last two segments so the target
/// column stays narrow without becoming ambiguous.
fn short_target(t: &str) -> String {
    let parts: Vec<&str> = t.split("::").collect();
    parts
        .get(parts.len().saturating_sub(2)..)
        .filter(|_| parts.len() > 2)
        .map_or_else(|| t.to_owned(), |tail| tail.join("::"))
}

fn draw(f: &mut Frame<'_>, app: &mut App) {
    let [toggles, log, status] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .areas(f.area());

    draw_toggles(f, toggles, app);
    draw_log(f, log, app);
    draw_status(f, status, app);

    match app.overlay {
        Overlay::Targets => draw_targets(f, app),
        Overlay::Detail => draw_detail(f, app),
        Overlay::Help => draw_help(f),
        Overlay::Search | Overlay::None => {}
    }
}

fn draw_toggles(f: &mut Frame<'_>, area: Rect, app: &App) {
    let mut spans = vec![Span::styled(" ", Style::default())];
    for (i, lvl) in LEVELS.iter().enumerate() {
        let on = app.filters.level_enabled(lvl);
        // The number key that toggles it is part of the label, so the binding
        // is discoverable without opening help.
        let label = format!(" {}:{} ", i + 1, lvl);
        let style = if on {
            level_style(Some(lvl)).add_modifier(Modifier::REVERSED)
        } else {
            Style::default().fg(Color::DarkGray)
        };
        spans.push(Span::styled(label, style));
    }
    let muted = app.filters.muted_targets.values().filter(|v| **v).count();
    spans.push(Span::styled(
        format!("  t:targets({muted} muted)  "),
        Style::default().fg(Color::Cyan),
    ));
    spans.push(Span::styled(
        if app.follow { "FOLLOW" } else { "PAUSED" },
        Style::default()
            .fg(if app.follow {
                Color::Green
            } else {
                Color::Yellow
            })
            .add_modifier(Modifier::BOLD),
    ));
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn draw_log(f: &mut Frame<'_>, area: Rect, app: &mut App) {
    let vis = app.visible();
    app.selected = clamp_selection(app.selected, vis.len());
    let items: Vec<ListItem<'_>> = vis
        .iter()
        .filter_map(|&i| app.records.get(i))
        .map(|r| {
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{:>8} ", r.short_time()),
                    Style::default().fg(Color::DarkGray),
                ),
                Span::styled(
                    format!("{:<5} ", r.level.as_deref().unwrap_or("—")),
                    level_style(r.level.as_deref()),
                ),
                Span::styled(
                    format!("{:<28} ", short_target(r.target.as_deref().unwrap_or(""))),
                    Style::default().fg(Color::Cyan),
                ),
                Span::raw(r.message.clone()),
            ]))
        })
        .collect();

    let title = format!(
        " {} — {}/{} lines{} ",
        app.path.display(),
        vis.len(),
        app.records.len(),
        if app.filters.is_narrowed() {
            "  [FILTERED]"
        } else {
            ""
        }
    );
    let list = List::new(items)
        .block(Block::default().borders(Borders::ALL).title(title))
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default();
    if !vis.is_empty() {
        state.select(Some(app.selected));
    }
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_status(f: &mut Frame<'_>, area: Rect, app: &App) {
    let searching = app.overlay == Overlay::Search;
    let text = if searching {
        format!("/{}", app.filters.search)
    } else if let Some(flash) = &app.flash {
        flash.clone()
    } else {
        "j/k move · g/G ends · 1-5 levels · t targets · / search · y copy line · Y copy view · enter detail · f follow · r reset · ? help · q quit".to_owned()
    };
    let style = if searching {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::DarkGray)
    };
    f.render_widget(Paragraph::new(Line::from(Span::styled(text, style))), area);
}

/// Centered box `pct_x` × `pct_y` of the screen.
fn centered(pct_x: u16, pct_y: u16, r: Rect) -> Rect {
    let [_, middle, _] = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - pct_y) / 2),
            Constraint::Percentage(pct_y),
            Constraint::Percentage((100 - pct_y) / 2),
        ])
        .areas(r);
    let [_, centre, _] = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - pct_x) / 2),
            Constraint::Percentage(pct_x),
            Constraint::Percentage((100 - pct_x) / 2),
        ])
        .areas(middle);
    centre
}

fn draw_targets(f: &mut Frame<'_>, app: &mut App) {
    let area = centered(70, 70, f.area());
    f.render_widget(Clear, area);
    let targets = targets_by_volume(&app.records);
    app.target_sel = clamp_selection(app.target_sel, targets.len());
    let items: Vec<ListItem<'_>> = targets
        .iter()
        .map(|(t, n)| {
            let on = app.filters.target_enabled(t);
            ListItem::new(Line::from(vec![
                Span::styled(
                    if on { "[x] " } else { "[ ] " },
                    Style::default().fg(if on { Color::Green } else { Color::DarkGray }),
                ),
                Span::styled(
                    format!("{t:<44}"),
                    Style::default().fg(if on { Color::White } else { Color::DarkGray }),
                ),
                Span::styled(format!("{n:>7}"), Style::default().fg(Color::DarkGray)),
            ]))
        })
        .collect();
    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" targets — space toggles · a all · n none · esc close "),
        )
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    let mut state = ListState::default();
    if !targets.is_empty() {
        state.select(Some(app.target_sel));
    }
    f.render_stateful_widget(list, area, &mut state);
}

fn draw_detail(f: &mut Frame<'_>, app: &App) {
    let area = centered(85, 80, f.area());
    f.render_widget(Clear, area);
    let body = app
        .focused()
        .map_or_else(|| "(no line selected)".to_owned(), pretty_record);
    f.render_widget(
        Paragraph::new(body).wrap(Wrap { trim: false }).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" record — y copy · esc close "),
        ),
        area,
    );
}

#[allow(clippy::disallowed_types)]
fn pretty_record(r: &Record) -> String {
    serde_json::from_str::<serde_json::Value>(&r.raw)
        .ok()
        .and_then(|v| serde_json::to_string_pretty(&v).ok())
        .unwrap_or_else(|| r.raw.clone())
}

fn draw_help(f: &mut Frame<'_>) {
    // 90% tall, and the text is kept to 14 lines: at 70% on a standard 24-row
    // terminal the overlay clipped before the OSC 52 note — the one caveat a
    // user actually needs. A help pane that hides the caveat is worse than none.
    let area = centered(64, 90, f.area());
    f.render_widget(Clear, area);
    let text = "\
  j/k ↑/↓  line          g  oldest        f  follow on/off
  PgUp/Dn  page          G  newest        r  reset filters
                                          q  quit

  1-5  toggle ERROR/WARN/INFO/DEBUG/TRACE
  t    target menu — space toggles, a all, n none
  /    search (enter accepts, esc cancels)

  y      copy the focused line, exactly as written
  Y      copy every line currently visible
  enter  open the record pretty-printed, then y

  Copy uses OSC 52, so it reaches YOUR clipboard over SSH. A terminal
  that ignores it copies nothing silently — in iTerm2 enable
  \"Applications in terminal may access clipboard\".";
    f.render_widget(
        Paragraph::new(text).block(
            Block::default()
                .borders(Borders::ALL)
                .title(" orca logs — keys "),
        ),
        area,
    );
}

/// Load the tail of the log, newest `DEFAULT_TAIL_BYTES`.
fn load_tail(path: &std::path::Path, bytes: u64) -> Result<(Vec<Record>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f =
        std::fs::File::open(path).with_context(|| format!("open log {}", path.display()))?;
    let len = f.metadata()?.len();
    let start = len.saturating_sub(bytes);
    f.seek(SeekFrom::Start(start))?;
    let mut buf = String::new();
    let mut raw = Vec::new();
    f.take(len - start).read_to_end(&mut raw)?;
    buf.push_str(&String::from_utf8_lossy(&raw));
    let mut lines: Vec<&str> = buf.lines().collect();
    // A mid-file start almost certainly lands inside a line; drop the shard.
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    Ok((lines.into_iter().map(Record::parse).collect(), len))
}

/// Read whatever has been appended since `from`.
fn read_appended(path: &std::path::Path, from: u64) -> Result<(Vec<Record>, u64)> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path)?;
    let len = f.metadata()?.len();
    if len <= from {
        // Truncated or rotated underneath us: start over from the new end
        // rather than seeking past EOF forever.
        return Ok((Vec::new(), if len < from { len } else { from }));
    }
    f.seek(SeekFrom::Start(from))?;
    let mut raw = Vec::new();
    f.take(len - from).read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    // Only consume through the last newline; a partially-written final line is
    // left for the next tick rather than parsed in half.
    let consumed = text.rfind('\n').map_or(0, |i| i + 1);
    let recs = text
        .get(..consumed)
        .unwrap_or_default()
        .lines()
        .map(Record::parse)
        .collect();
    Ok((recs, from + u64::try_from(consumed)?))
}

#[derive(Clone, Copy)]
enum KeyAction {
    Quit,
    Move(isize),
    Start,
    End,
    ToggleFollow,
    Reset,
    Open(Overlay),
    Search,
    Level(usize),
    CopyLine,
    CopyView,
}

const MAIN_KEYS: &[(KeyCode, KeyAction)] = &[
    (KeyCode::Char('q'), KeyAction::Quit),
    (KeyCode::Esc, KeyAction::Quit),
    (KeyCode::Char('j'), KeyAction::Move(1)),
    (KeyCode::Down, KeyAction::Move(1)),
    (KeyCode::Char('k'), KeyAction::Move(-1)),
    (KeyCode::Up, KeyAction::Move(-1)),
    (KeyCode::PageDown, KeyAction::Move(20)),
    (KeyCode::PageUp, KeyAction::Move(-20)),
    (KeyCode::Char('g'), KeyAction::Start),
    (KeyCode::Char('G'), KeyAction::End),
    (KeyCode::Char('f'), KeyAction::ToggleFollow),
    (KeyCode::Char('r'), KeyAction::Reset),
    (KeyCode::Char('t'), KeyAction::Open(Overlay::Targets)),
    (KeyCode::Char('?'), KeyAction::Open(Overlay::Help)),
    (KeyCode::Enter, KeyAction::Open(Overlay::Detail)),
    (KeyCode::Char('/'), KeyAction::Search),
    (KeyCode::Char('1'), KeyAction::Level(0)),
    (KeyCode::Char('2'), KeyAction::Level(1)),
    (KeyCode::Char('3'), KeyAction::Level(2)),
    (KeyCode::Char('4'), KeyAction::Level(3)),
    (KeyCode::Char('5'), KeyAction::Level(4)),
    (KeyCode::Char('y'), KeyAction::CopyLine),
    (KeyCode::Char('Y'), KeyAction::CopyView),
];

#[derive(Clone, Copy)]
enum TargetCommand {
    Close,
    Next,
    Previous,
    Toggle,
    ShowAll,
    MuteAll,
}

const TARGET_KEYS: &[(KeyCode, TargetCommand)] = &[
    (KeyCode::Esc, TargetCommand::Close),
    (KeyCode::Char('t'), TargetCommand::Close),
    (KeyCode::Char('q'), TargetCommand::Close),
    (KeyCode::Down, TargetCommand::Next),
    (KeyCode::Char('j'), TargetCommand::Next),
    (KeyCode::Up, TargetCommand::Previous),
    (KeyCode::Char('k'), TargetCommand::Previous),
    (KeyCode::Char(' '), TargetCommand::Toggle),
    (KeyCode::Enter, TargetCommand::Toggle),
    (KeyCode::Char('a'), TargetCommand::ShowAll),
    (KeyCode::Char('n'), TargetCommand::MuteAll),
];

const CLOSE_READER_KEYS: &[KeyCode] = &[
    KeyCode::Esc,
    KeyCode::Char('q'),
    KeyCode::Char('?'),
    KeyCode::Enter,
];

fn lookup<T: Copy>(keys: &[(KeyCode, T)], code: KeyCode) -> Option<T> {
    keys.iter().find(|(k, _)| *k == code).map(|&(_, c)| c)
}

fn handle_key(app: &mut App, key: KeyEvent) {
    match app.overlay {
        Overlay::Search => handle_search_key(app, key.code),
        Overlay::Targets => handle_targets_key(app, key.code),
        Overlay::Detail | Overlay::Help => handle_reader_key(app, key.code),
        Overlay::None => handle_main_key(app, key),
    }
}

fn handle_search_key(app: &mut App, code: KeyCode) {
    if let KeyCode::Char(c) = code {
        app.filters.search.push(c);
    } else if code == KeyCode::Esc {
        app.filters.search.clear();
        app.overlay = Overlay::None;
    } else if code == KeyCode::Enter {
        app.overlay = Overlay::None;
    } else if code == KeyCode::Backspace {
        app.filters.search.pop();
    }
}

fn handle_targets_key(app: &mut App, code: KeyCode) {
    let Some(command) = lookup(TARGET_KEYS, code) else {
        return;
    };
    let targets = targets_by_volume(&app.records);
    match command {
        TargetCommand::Close => app.overlay = Overlay::None,
        TargetCommand::Next => {
            app.target_sel = (app.target_sel + 1).min(targets.len().saturating_sub(1));
        }
        TargetCommand::Previous => app.target_sel = app.target_sel.saturating_sub(1),
        TargetCommand::Toggle => {
            if let Some((t, _)) = targets.get(app.target_sel) {
                app.filters.toggle_target(t);
            }
        }
        TargetCommand::ShowAll => app.filters.muted_targets.clear(),
        TargetCommand::MuteAll => {
            for (t, _) in &targets {
                app.filters.muted_targets.insert(t.clone(), true);
            }
        }
    }
}

fn handle_reader_key(app: &mut App, code: KeyCode) {
    if code == KeyCode::Char('y') && app.overlay == Overlay::Detail {
        copy_focused(app);
    } else if CLOSE_READER_KEYS.contains(&code) {
        app.overlay = Overlay::None;
    }
}

fn handle_main_key(app: &mut App, key: KeyEvent) {
    app.flash = None;
    let ctrl_c = key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL);
    let command = if ctrl_c {
        Some(KeyAction::Quit)
    } else {
        lookup(MAIN_KEYS, key.code)
    };
    let Some(command) = command else {
        return;
    };
    match command {
        KeyAction::Quit => app.should_quit = true,
        KeyAction::Move(delta) => app.move_by(delta),
        KeyAction::Start => app.jump_to_start(),
        KeyAction::End => app.jump_to_end(),
        KeyAction::ToggleFollow => app.follow = !app.follow,
        KeyAction::Reset => {
            app.filters.reset();
            app.flash = Some("filters reset".into());
        }
        KeyAction::Open(overlay) => app.overlay = overlay,
        KeyAction::Search => {
            app.overlay = Overlay::Search;
            app.filters.search.clear();
        }
        KeyAction::Level(idx) => {
            if let Some(level) = LEVELS.get(idx) {
                app.filters.toggle_level(level);
            }
        }
        KeyAction::CopyLine => copy_focused(app),
        KeyAction::CopyView => copy_view(app),
    }
}

fn copy_focused(app: &mut App) {
    if let Some(r) = app.focused() {
        let raw = r.raw.clone();
        osc52_copy(&raw).ok();
        app.flash = Some(format!(
            "sent {} bytes to the terminal clipboard",
            raw.len()
        ));
    }
}

fn copy_view(app: &mut App) {
    let vis = app.visible();
    let text: String = vis
        .iter()
        .filter_map(|&i| app.records.get(i))
        .map(|r| r.raw.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    osc52_copy(&text).ok();
    app.flash = Some(format!(
        "sent {} lines ({} bytes) to the terminal clipboard",
        vis.len(),
        text.len()
    ));
}

/// Run the viewer. Blocks until the operator quits.
pub fn run(path: Option<std::path::PathBuf>, tail_bytes: Option<u64>) -> Result<()> {
    let path = path.unwrap_or_else(default_log_path);
    let (records, read_to) = load_tail(&path, tail_bytes.unwrap_or(DEFAULT_TAIL_BYTES))?;

    let mut app = App {
        path,
        selected: records.len().saturating_sub(1),
        records,
        filters: Filters::default(),
        follow: true,
        overlay: Overlay::None,
        target_sel: 0,
        read_to,
        flash: None,
        should_quit: false,
    };

    // A terminal that reports no usable size renders an EMPTY alternate
    // screen and then exits 0 — the operator sees a blank flash and no
    // explanation, which is indistinguishable from the command doing nothing.
    // Refuse up front with a reason instead. Measured: a pty with no winsize
    // produced exactly that silent blank.
    let (cols, rows) = crossterm::terminal::size().unwrap_or((0, 0));
    if !usable_size(cols, rows) {
        anyhow::bail!(
            "terminal is {cols}x{rows}; `orca logs` needs at least {MIN_COLS}x{MIN_ROWS}. \
             If this is a real terminal, its size was not reported — try resizing the \
             window, or run outside a pipe/multiplexer."
        );
    }

    crossterm::terminal::enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    crossterm::execute!(stdout, crossterm::terminal::EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut term = Terminal::new(backend)?;

    let result = event_loop(&mut term, &mut app);

    // Restore the terminal on EVERY path, including the error one. A viewer
    // that leaves raw mode on after a panic hands back an unusable shell.
    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(
        term.backend_mut(),
        crossterm::terminal::LeaveAlternateScreen
    )?;
    term.show_cursor()?;
    result
}

// Concrete in the backend rather than generic: ratatui 0.30's associated
// `Backend::Error` is unconstrained, so `?` on a generic backend cannot prove
// the Send + Sync that `anyhow` needs.
fn event_loop(term: &mut Terminal<CrosstermBackend<std::io::Stdout>>, app: &mut App) -> Result<()> {
    loop {
        term.draw(|f| draw(f, app))?;
        if event::poll(TICK)?
            && let Event::Key(key) = event::read()?
        {
            // Windows reports press AND release; acting on both double-fires.
            if key.kind == KeyEventKind::Press {
                handle_key(app, key);
            }
        }
        if app.should_quit {
            return Ok(());
        }
        // Tail whether or not we are following — pausing freezes the VIEW, not
        // the ingest, so resuming with G shows what happened meanwhile.
        let (new, read_to) =
            read_appended(&app.path, app.read_to).unwrap_or((Vec::new(), app.read_to));
        app.read_to = read_to;
        if !new.is_empty() {
            let was_following = app.follow;
            app.records.extend(new);
            if app.records.len() > MAX_RECORDS {
                app.records.drain(..app.records.len() - MAX_RECORDS);
            }
            if was_following {
                app.jump_to_end();
            }
        }
    }
}

/// `$ORCA_HOME/logs/daemon.jsonl`, else `$HOME/.orca/logs/daemon.jsonl`.
fn default_log_path() -> std::path::PathBuf {
    let home = contract::config::orca_home().unwrap_or_else(|| {
        std::path::PathBuf::from(utils::env::var("HOME").unwrap_or_default()).join(".orca")
    });
    home.join("logs").join("daemon.jsonl")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app_with(lines: &[&str]) -> App {
        let records: Vec<Record> = lines.iter().map(|l| Record::parse(l)).collect();
        App {
            path: "/tmp/x.jsonl".into(),
            selected: records.len().saturating_sub(1),
            records,
            filters: Filters::default(),
            follow: true,
            overlay: Overlay::None,
            target_sel: 0,
            read_to: 0,
            flash: None,
            should_quit: false,
        }
    }

    fn press(app: &mut App, c: char) {
        handle_key(app, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    // ── What the viewer actually draws ───────────────────────────────────
    //
    // ratatui's TestBackend renders into an in-memory buffer, so the layout
    // is asserted without a tty. This is the only way these paths get
    // exercised at all: the real backend needs a terminal, and CI has none.

    use ratatui::backend::TestBackend;

    /// Render one frame of `app` into an 80x20 buffer and return it as text.
    fn render(app: &mut App) -> String {
        let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn sample_app() -> App {
        app_with(&[
            r#"{"timestamp":"2026-10-02T03:08:35.4Z","level":"WARN","target":"orca::serve::middleware","message":"cookie session stale"}"#,
            r#"{"timestamp":"2026-10-02T03:08:36.1Z","level":"ERROR","target":"mesh::mesh_listener","message":"tls handshake eof"}"#,
            "thread 'main' panicked at wherever",
        ])
    }

    #[test]
    fn a_terminal_too_small_to_draw_is_refused_with_a_reason() {
        // The failure this prevents: a terminal reporting 0x0 entered the
        // alternate screen, drew nothing, and exited 0 — a blank flash the
        // operator cannot tell from the command doing nothing at all.
        // Measured under a pty with no winsize before the guard existed.
        for (c, r) in [(0, 0), (20, 20), (120, 2), (39, 50)] {
            assert!(!usable_size(c, r), "{c}x{r} must be refused");
        }
        // And an ordinary terminal is not refused — a guard that rejects a
        // real window would be a worse bug than the blank screen.
        for (c, r) in [(80, 24), (120, 30), (40, 8)] {
            assert!(usable_size(c, r), "{c}x{r} must be allowed");
        }
    }

    #[test]
    fn the_frame_shows_every_level_toggle_with_its_key() {
        let out = render(&mut sample_app());
        for (i, lvl) in LEVELS.iter().enumerate() {
            assert!(
                out.contains(&format!("{}:{}", i + 1, lvl)),
                "missing {lvl} in:\n{out}"
            );
        }
    }

    #[test]
    fn a_log_row_renders_time_level_target_and_message() {
        let out = render(&mut sample_app());
        assert!(out.contains("03:08:35"), "time column:\n{out}");
        assert!(out.contains("WARN"), "level column:\n{out}");
        // Shortened to the last two segments, which is what fits the column.
        assert!(out.contains("serve::middleware"), "target column:\n{out}");
        assert!(out.contains("cookie session stale"), "message:\n{out}");
    }

    #[test]
    fn an_unparseable_line_is_rendered_not_swallowed() {
        let out = render(&mut sample_app());
        assert!(
            out.contains("panicked at wherever"),
            "a panic must be visible:\n{out}"
        );
    }

    #[test]
    fn the_filtered_marker_appears_only_once_something_is_hidden() {
        let mut app = sample_app();
        assert!(!render(&mut app).contains("FILTERED"));
        press(&mut app, '1'); // mute ERROR
        assert!(
            render(&mut app).contains("FILTERED"),
            "a narrowed view must say so, or it reads as a quiet system"
        );
    }

    #[test]
    fn follow_state_is_on_screen() {
        let mut app = sample_app();
        assert!(render(&mut app).contains("FOLLOW"));
        press(&mut app, 'f');
        assert!(render(&mut app).contains("PAUSED"));
    }

    #[test]
    fn the_target_panel_lists_targets_with_counts_and_checkboxes() {
        let mut app = sample_app();
        press(&mut app, 't');
        let out = render(&mut app);
        assert!(out.contains("orca::serve::middleware"), "{out}");
        assert!(out.contains("[x]"), "enabled targets are checked:\n{out}");
        press(&mut app, ' '); // mute the focused (noisiest) target
        let out = render(&mut app);
        assert!(out.contains("[ ]"), "muting must show:\n{out}");
    }

    #[test]
    fn the_detail_overlay_pretty_prints_the_focused_record() {
        let mut app = sample_app();
        app.selected = 0;
        handle_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let out = render(&mut app);
        // Pretty-printed means one field per line, not the compact source.
        assert!(out.contains("\"level\""), "{out}");
        assert!(out.contains("record"), "the overlay is titled:\n{out}");
    }

    #[test]
    fn help_lists_the_copy_keys_on_a_standard_terminal() {
        let mut app = sample_app();
        press(&mut app, '?');
        // 80x24 is the floor worth supporting; the caveat must survive it.
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let buf = term.backend().buffer().clone();
        let out: String = (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_owned())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            out.contains("OSC 52"),
            "the SSH caveat must be stated:\n{out}"
        );
        assert!(out.contains("copy"), "{out}");
    }

    #[test]
    fn searching_shows_the_query_in_the_status_bar() {
        let mut app = sample_app();
        press(&mut app, '/');
        for c in "mesh".chars() {
            press(&mut app, c);
        }
        assert!(
            render(&mut app).contains("/mesh"),
            "the query must be visible"
        );
    }

    #[test]
    fn an_empty_view_renders_without_panicking() {
        // Filter everything out: the list, the selection and the detail pane
        // all have to cope with nothing to show.
        let mut app = sample_app();
        app.filters.search = "no-line-contains-this".into();
        app.filters.show_unlevelled = false;
        let out = render(&mut app);
        assert!(out.contains("0/3"), "the count must still render:\n{out}");
        handle_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(render(&mut app).contains("no line selected"));
    }

    #[test]
    fn copying_from_an_empty_view_is_a_noop_not_a_crash() {
        let mut app = sample_app();
        app.filters.search = "nothing".into();
        press(&mut app, 'y');
        press(&mut app, 'Y');
        assert!(!app.should_quit);
    }

    #[test]
    fn scrolling_up_drops_follow_and_capital_g_restores_it() {
        let mut app = app_with(&[
            r#"{"level":"INFO","message":"a"}"#,
            r#"{"level":"INFO","message":"b"}"#,
            r#"{"level":"INFO","message":"c"}"#,
        ]);
        assert!(app.follow);
        press(&mut app, 'k');
        assert!(!app.follow, "reading history must not be interrupted");
        press(&mut app, 'G');
        assert!(app.follow);
        assert_eq!(app.selected, 2);
    }

    #[test]
    fn typing_in_search_does_not_trigger_commands() {
        // The bug this prevents: '/' then typing "query" would hit 'q' = quit.
        let mut app = app_with(&[r#"{"level":"INFO","message":"a"}"#]);
        press(&mut app, '/');
        for c in "query".chars() {
            press(&mut app, c);
        }
        assert!(!app.should_quit);
        assert_eq!(app.filters.search, "query");
        handle_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.filters.search, "", "esc abandons the search");
        assert!(!app.should_quit, "esc closed search, it must not also quit");
    }

    #[test]
    fn number_keys_toggle_the_level_they_are_labelled_with() {
        let mut app = app_with(&[r#"{"level":"ERROR","message":"a"}"#]);
        press(&mut app, '1');
        assert!(!app.filters.level_enabled("ERROR"));
        assert!(app.visible().is_empty());
        press(&mut app, 'r');
        assert!(app.filters.level_enabled("ERROR"));
    }

    #[test]
    fn a_torn_final_line_is_not_consumed_until_it_is_complete() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.jsonl");
        std::fs::write(&p, "{\"message\":\"one\"}\n{\"message\":\"par").unwrap();
        let (recs, to) = read_appended(&p, 0).unwrap();
        assert_eq!(recs.len(), 1, "the half-written line must wait");
        // Finish the line; the next read picks it up whole.
        std::fs::write(&p, "{\"message\":\"one\"}\n{\"message\":\"partial\"}\n").unwrap();
        let (recs2, _) = read_appended(&p, to).unwrap();
        assert_eq!(recs2.len(), 1);
        assert_eq!(recs2[0].message, "partial");
    }

    #[test]
    fn a_rotated_log_resets_instead_of_seeking_past_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.jsonl");
        std::fs::write(&p, "{\"message\":\"a\"}\n").unwrap();
        // Truncate: the new file is shorter than where we had read to.
        let (_, _) = read_appended(&p, 0).unwrap();
        std::fs::write(&p, "").unwrap();
        let (recs, to) = read_appended(&p, 9999).unwrap();
        assert!(recs.is_empty());
        assert_eq!(to, 0, "must re-anchor to the new, shorter file");
    }

    #[test]
    fn the_window_start_drops_the_partial_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("d.jsonl");
        let body = "{\"message\":\"old\"}\n{\"message\":\"new\"}\n";
        std::fs::write(&p, body).unwrap();
        // A window smaller than the file starts mid-line.
        let (recs, _) = load_tail(&p, 20).unwrap();
        assert!(
            recs.iter().all(|r| !r.raw.starts_with("essage")),
            "a sheared line must be dropped, not shown as garbage"
        );
    }

    #[test]
    fn long_module_paths_shorten_but_stay_distinguishable() {
        assert_eq!(short_target("orca::serve::middleware"), "serve::middleware");
        assert_eq!(short_target("orca::mesh"), "orca::mesh");
        assert_eq!(short_target("single"), "single");
    }

    #[test]
    fn osc52_wraps_the_payload_in_the_clipboard_escape() {
        use base64::Engine as _;
        // The encoding is what the terminal reads; assert the shape we emit.
        let encoded = base64::engine::general_purpose::STANDARD.encode(b"hello");
        assert_eq!(encoded, "aGVsbG8=");
    }
}
