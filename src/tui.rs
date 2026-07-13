use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use ratatui::backend::Backend;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{backend::CrosstermBackend, Frame, Terminal};

use crate::author;
use crate::editor;
use crate::model::{Item, Kind, Note, Resolution, State};
use crate::store::Store;

const HELP: &str =
    "j/k move · / find · n new · e title · E desc · m note · t kind · c close · r reopen · d del · a all · q quit";

/// How long a transient status message shows before reverting to the hints.
const STATUS_TTL_SECS: u64 = 2;

/// What the UI is currently waiting for.
enum Mode {
    Normal,
    /// Typing a title for a brand-new item.
    NewTitle(String),
    /// Editing the selected item's title inline.
    EditTitle(String),
    /// Typing an incremental filter query (live-applied as you type).
    Search(String),
    /// Awaiting y/n to delete the item with this id.
    ConfirmDelete(u64),
}

/// A deferred action that needs the terminal (to suspend it around `$EDITOR`).
enum Effect {
    EditDescription(u64),
    AddComment(u64),
}

struct App {
    store: Store,
    cwd: PathBuf,
    items: Vec<Item>,
    selected: usize,
    show_all: bool,
    /// Committed filter query (empty = no filter).
    filter: String,
    mode: Mode,
    status: String,
    pending: Option<Effect>,
    quit: bool,
}

/// Entry point: set up the terminal, run the loop, and always restore it.
pub fn run(cwd: &Path) -> Result<(), String> {
    let store =
        Store::discover(cwd).ok_or_else(|| "no tracker found. Run `bugs init` first.".to_string())?;

    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    let mut app = App::new(store, cwd.to_path_buf());
    let result = app.event_loop(&mut terminal);

    // Restore the terminal no matter how we exited.
    disable_raw_mode().ok();
    execute!(terminal.backend_mut(), LeaveAlternateScreen).ok();
    terminal.show_cursor().ok();

    result
}

/// Leave the alternate screen + raw mode, run `$EDITOR`, then restore and repaint.
fn suspend_and_edit<B: Backend + Write>(
    terminal: &mut Terminal<B>,
    seed: &str,
    hint: &str,
) -> Result<String, String> {
    disable_raw_mode().map_err(|e| e.to_string())?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen).map_err(|e| e.to_string())?;

    let result = editor::edit_text(seed, hint);

    enable_raw_mode().map_err(|e| e.to_string())?;
    execute!(terminal.backend_mut(), EnterAlternateScreen).map_err(|e| e.to_string())?;
    terminal.clear().map_err(|e| e.to_string())?;
    result
}

impl App {
    fn new(store: Store, cwd: PathBuf) -> App {
        let mut app = App {
            store,
            cwd,
            items: Vec::new(),
            selected: 0,
            show_all: false,
            filter: String::new(),
            mode: Mode::Normal,
            status: HELP.into(),
            pending: None,
            quit: false,
        };
        app.refresh();
        app
    }

    /// The query currently shaping the list: the live buffer while searching,
    /// otherwise the committed filter.
    fn active_query(&self) -> &str {
        match &self.mode {
            Mode::Search(buf) => buf,
            _ => &self.filter,
        }
    }

    /// Reload items from disk, applying the open/all and text filters.
    fn reload(&mut self) -> Result<(), String> {
        let mut items = self.store.load_all().map_err(|e| e.to_string())?;
        if !self.show_all {
            items.retain(|i| i.state == State::Open);
        }
        let query = self.active_query().to_lowercase();
        if !query.is_empty() {
            items.retain(|i| item_matches(i, &query));
        }
        self.items = items;
        if self.selected >= self.items.len() {
            self.selected = self.items.len().saturating_sub(1);
        }
        Ok(())
    }

    /// Reload, surfacing any error in the status line instead of aborting.
    fn refresh(&mut self) {
        if let Err(e) = self.reload() {
            self.status = format!("error: {e}");
        }
    }

    fn selected_id(&self) -> Option<u64> {
        self.items.get(self.selected).map(|i| i.id)
    }

    fn event_loop<B: Backend + Write>(&mut self, terminal: &mut Terminal<B>) -> Result<(), String> {
        // The status message the current revert timer is counting down, and when
        // it should snap back to the hotkey hints.
        let mut armed: Option<String> = None;
        let mut expires_at: Option<Instant> = None;

        while !self.quit {
            // Arm a 2s countdown whenever a transient message appears; disarm
            // once we're back to the hints. Comparing the text (not re-arming on
            // every keypress) means navigation keys don't extend the message.
            if self.status == HELP {
                armed = None;
                expires_at = None;
            } else if armed.as_deref() != Some(self.status.as_str()) {
                armed = Some(self.status.clone());
                expires_at = Some(Instant::now() + Duration::from_secs(STATUS_TTL_SECS));
            }

            terminal
                .draw(|f| self.render(f))
                .map_err(|e| e.to_string())?;

            // Block until input, but wake up in time to expire the status.
            let timeout = expires_at
                .map(|exp| exp.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_secs(3600));

            if event::poll(timeout).map_err(|e| e.to_string())? {
                if let Event::Key(key) = event::read().map_err(|e| e.to_string())? {
                    if key.kind == KeyEventKind::Press {
                        self.on_key(key.code);
                    }
                }
                // Actions that must suspend the terminal run here, outside draw.
                if let Some(effect) = self.pending.take() {
                    self.handle_effect(terminal, effect);
                }
            } else if expires_at.map_or(false, |exp| Instant::now() >= exp) {
                // Timed out with no input: revert to the hotkey hints.
                self.status = HELP.into();
                armed = None;
                expires_at = None;
            }
        }
        Ok(())
    }

    fn on_key(&mut self, code: KeyCode) {
        match &self.mode {
            Mode::Normal => self.on_key_normal(code),
            Mode::NewTitle(_) => self.on_key_new_title(code),
            Mode::EditTitle(_) => self.on_key_edit_title(code),
            Mode::Search(_) => self.on_key_search(code),
            Mode::ConfirmDelete(_) => self.on_key_confirm(code),
        }
    }

    fn on_key_normal(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => {
                // Esc clears an active filter first; only quits when there is none.
                if self.filter.is_empty() {
                    self.quit = true;
                } else {
                    self.filter.clear();
                    self.refresh();
                    self.status = "filter cleared".into();
                }
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected + 1 < self.items.len() {
                    self.selected += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected = self.selected.saturating_sub(1);
            }
            KeyCode::Char('a') => {
                self.show_all = !self.show_all;
                self.refresh();
                self.status = if self.show_all { "showing all" } else { "showing open" }.into();
            }
            KeyCode::Char('/') => {
                self.mode = Mode::Search(String::new());
                self.refresh();
            }
            KeyCode::Char('c') => self.close_selected(),
            KeyCode::Char('r') => self.reopen_selected(),
            KeyCode::Char('t') => self.cycle_kind(),
            KeyCode::Char('e') => {
                if let Some(item) = self.items.get(self.selected) {
                    self.mode = Mode::EditTitle(item.title.clone());
                }
            }
            KeyCode::Char('E') => {
                if let Some(id) = self.selected_id() {
                    self.pending = Some(Effect::EditDescription(id));
                }
            }
            KeyCode::Char('m') => {
                if let Some(id) = self.selected_id() {
                    self.pending = Some(Effect::AddComment(id));
                }
            }
            KeyCode::Char('d') => {
                if let Some(id) = self.selected_id() {
                    self.mode = Mode::ConfirmDelete(id);
                }
            }
            KeyCode::Char('n') => self.mode = Mode::NewTitle(String::new()),
            _ => {}
        }
    }

    fn on_key_new_title(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = "cancelled".into();
            }
            KeyCode::Backspace => {
                if let Mode::NewTitle(buf) = &mut self.mode {
                    buf.pop();
                }
            }
            KeyCode::Char(c) => {
                if let Mode::NewTitle(buf) = &mut self.mode {
                    buf.push(c);
                }
            }
            KeyCode::Enter => {
                if let Mode::NewTitle(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    let title = buf.trim().to_string();
                    if title.is_empty() {
                        self.status = "empty title, nothing created".into();
                    } else {
                        self.create_item(title);
                    }
                }
            }
            _ => {}
        }
    }

    fn on_key_edit_title(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = "cancelled".into();
            }
            KeyCode::Backspace => {
                if let Mode::EditTitle(buf) = &mut self.mode {
                    buf.pop();
                }
            }
            KeyCode::Char(c) => {
                if let Mode::EditTitle(buf) = &mut self.mode {
                    buf.push(c);
                }
            }
            KeyCode::Enter => {
                if let Mode::EditTitle(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    let title = buf.trim().to_string();
                    if title.is_empty() {
                        self.status = "empty title, unchanged".into();
                    } else {
                        self.update_selected("title updated", |item| {
                            item.title = title;
                            Ok(())
                        });
                    }
                }
            }
            _ => {}
        }
    }

    fn on_key_search(&mut self, code: KeyCode) {
        match code {
            KeyCode::Esc => {
                // Abandon this search; the committed filter (if any) is restored.
                self.mode = Mode::Normal;
                self.refresh();
                self.status = "search cancelled".into();
            }
            KeyCode::Enter => {
                if let Mode::Search(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    self.filter = buf.trim().to_string();
                }
                self.refresh();
                self.status = if self.filter.is_empty() {
                    "filter cleared".into()
                } else {
                    format!("filter: /{}", self.filter)
                };
            }
            KeyCode::Backspace => {
                if let Mode::Search(buf) = &mut self.mode {
                    buf.pop();
                }
                self.refresh();
            }
            KeyCode::Char(c) => {
                if let Mode::Search(buf) = &mut self.mode {
                    buf.push(c);
                }
                self.refresh();
            }
            _ => {}
        }
    }

    fn on_key_confirm(&mut self, code: KeyCode) {
        let Mode::ConfirmDelete(id) = self.mode else {
            return;
        };
        self.mode = Mode::Normal;
        match code {
            KeyCode::Char('y') => match self.store.delete(id).map_err(|e| e.to_string()) {
                Ok(_) => {
                    self.refresh();
                    self.status = format!("deleted #{id}");
                }
                Err(e) => self.status = format!("error: {e}"),
            },
            _ => self.status = "delete cancelled".into(),
        }
    }

    /// Load the selected item, apply `f`, save, and reload — the shared path for
    /// mutations that don't need the terminal.
    fn update_selected<F>(&mut self, ok_msg: &str, f: F)
    where
        F: FnOnce(&mut Item) -> Result<(), String>,
    {
        let Some(id) = self.selected_id() else {
            return;
        };
        let mut item = match self.store.load(id).map_err(|e| e.to_string()) {
            Ok(Some(item)) => item,
            Ok(None) => {
                self.status = format!("#{id} no longer exists");
                return;
            }
            Err(e) => {
                self.status = format!("error: {e}");
                return;
            }
        };
        if let Err(e) = f(&mut item) {
            self.status = format!("error: {e}");
            return;
        }
        if let Err(e) = self.store.save(&mut item).map_err(|e| e.to_string()) {
            self.status = format!("error: {e}");
            return;
        }
        self.refresh();
        self.status = ok_msg.to_string();
    }

    fn close_selected(&mut self) {
        self.update_selected("closed (fixed)", |item| {
            item.state = State::Closed;
            item.resolution = Some(Resolution::Fixed);
            Ok(())
        });
    }

    fn reopen_selected(&mut self) {
        self.update_selected("reopened", |item| {
            item.state = State::Open;
            item.resolution = None;
            Ok(())
        });
    }

    fn cycle_kind(&mut self) {
        self.update_selected("kind changed", |item| {
            item.kind = match item.kind {
                Kind::Bug => Kind::Todo,
                Kind::Todo => Kind::Note,
                Kind::Note => Kind::Bug,
            };
            Ok(())
        });
    }

    fn create_item(&mut self, title: String) {
        let id = match self.store.next_id().map_err(|e| e.to_string()) {
            Ok(id) => id,
            Err(e) => {
                self.status = format!("error: {e}");
                return;
            }
        };
        let now = Utc::now();
        let mut item = Item {
            id,
            kind: Kind::default(),
            title,
            description: String::new(),
            author: author::resolve(&self.cwd).field,
            severity: None,
            state: State::Open,
            resolution: None,
            created_at: now,
            updated_at: now,
            notes: Vec::new(),
        };
        if let Err(e) = self.store.save(&mut item).map_err(|e| e.to_string()) {
            self.status = format!("error: {e}");
            return;
        }
        self.refresh();
        if let Some(pos) = self.items.iter().position(|i| i.id == id) {
            self.selected = pos;
        }
        self.status = format!("created #{id}");
    }

    fn handle_effect<B: Backend + Write>(&mut self, terminal: &mut Terminal<B>, effect: Effect) {
        match effect {
            Effect::EditDescription(id) => {
                let Some(mut item) = self.load_or_warn(id) else {
                    return;
                };
                let seed = format!(
                    "{}\n\n# Edit the description above. Lines starting with '#' are ignored.\n",
                    item.description
                );
                match suspend_and_edit(terminal, &seed, "description.md") {
                    Ok(text) => {
                        item.description = text;
                        self.save_item(&mut item, "description updated");
                    }
                    Err(e) => self.status = format!("error: {e}"),
                }
            }
            Effect::AddComment(id) => {
                let Some(mut item) = self.load_or_warn(id) else {
                    return;
                };
                let seed = "\n# Write your note above. Lines starting with '#' are ignored.\n";
                match suspend_and_edit(terminal, seed, "comment.md") {
                    Ok(text) if text.is_empty() => self.status = "empty note, nothing added".into(),
                    Ok(text) => {
                        item.notes.push(Note {
                            timestamp: Utc::now(),
                            author: author::resolve(&self.cwd).field,
                            body: text,
                        });
                        self.save_item(&mut item, "note added");
                    }
                    Err(e) => self.status = format!("error: {e}"),
                }
            }
        }
    }

    fn load_or_warn(&mut self, id: u64) -> Option<Item> {
        match self.store.load(id) {
            Ok(Some(item)) => Some(item),
            Ok(None) => {
                self.status = format!("#{id} no longer exists");
                None
            }
            Err(e) => {
                self.status = format!("error: {e}");
                None
            }
        }
    }

    fn save_item(&mut self, item: &mut Item, ok_msg: &str) {
        match self.store.save(item).map_err(|e| e.to_string()) {
            Ok(()) => {
                self.refresh();
                self.status = ok_msg.to_string();
            }
            Err(e) => self.status = format!("error: {e}"),
        }
    }

    fn render(&self, f: &mut Frame) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(f.area());

        let panes = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(chunks[0]);

        self.render_list(f, panes[0]);
        self.render_detail(f, panes[1]);
        self.render_status(f, chunks[1]);
    }

    fn render_list(&self, f: &mut Frame, area: Rect) {
        // Usable text width per row = pane width, minus the two block borders
        // and the two-column highlight symbol reserved on every row.
        let text_width = (area.width as usize).saturating_sub(4);
        let rows: Vec<ListItem> = self
            .items
            .iter()
            .map(|i| {
                let mark = if i.state == State::Open { "[ ]" } else { "[x]" };
                // Bind kind/id to Strings first — width specifiers are ignored by
                // custom Display impls that write straight to the formatter.
                let kind = i.kind.to_string();
                let id = format!("#{}", i.id);
                // Two-wide severity cell: "S3" when triaged, blank when not, so
                // titles stay column-aligned either way.
                let sev = match i.severity {
                    Some(s) => format!("S{s}"),
                    None => "  ".to_string(),
                };
                let left = format!("{mark} {id:<3} {kind:<4} {sev} {}", i.title);
                row_line(left, author::name_of(&i.author), text_width)
            })
            .collect();

        let base = if self.show_all { "all" } else { "open" };
        let query = self.active_query();
        let title = if query.is_empty() {
            format!(" items ({base}) ")
        } else {
            format!(" items ({base})  /{query} ")
        };

        let list = List::new(rows)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_style(
                Style::default()
                    .bg(Color::Blue)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD),
            )
            .highlight_symbol("▶ ");

        let mut state = ListState::default();
        if !self.items.is_empty() {
            state.select(Some(self.selected));
        }
        f.render_stateful_widget(list, area, &mut state);
    }

    fn render_detail(&self, f: &mut Frame, area: Rect) {
        let text = match self.items.get(self.selected) {
            Some(item) => detail_text(item),
            None => Text::from("No items. Press 'n' to create one."),
        };
        let detail = Paragraph::new(text)
            .block(Block::default().borders(Borders::ALL).title(" detail "))
            .wrap(Wrap { trim: false });
        f.render_widget(detail, area);
    }

    fn render_status(&self, f: &mut Frame, area: Rect) {
        let cursor = Span::styled("\u{2588}", Style::default().fg(Color::Yellow));
        let line = match &self.mode {
            Mode::Normal => Line::from(self.status.clone()),
            Mode::NewTitle(buf) => Line::from(vec![
                Span::styled("new title: ", Style::default().fg(Color::Yellow)),
                Span::raw(buf.clone()),
                cursor,
                Span::raw("   (Enter to save, Esc to cancel)"),
            ]),
            Mode::EditTitle(buf) => Line::from(vec![
                Span::styled("edit title: ", Style::default().fg(Color::Yellow)),
                Span::raw(buf.clone()),
                cursor,
                Span::raw("   (Enter to save, Esc to cancel)"),
            ]),
            Mode::Search(buf) => Line::from(vec![
                Span::styled("/", Style::default().fg(Color::Yellow)),
                Span::raw(buf.clone()),
                cursor,
                Span::raw("   (Enter to apply, Esc to cancel)"),
            ]),
            Mode::ConfirmDelete(id) => Line::from(Span::styled(
                format!("delete #{id}? (y/n)"),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )),
        };
        f.render_widget(Paragraph::new(line), area);
    }
}

/// Case-insensitive match of an already-lowercased `query` against an item's
/// id, kind, title, author, and description.
fn item_matches(i: &Item, query: &str) -> bool {
    let hay = format!(
        "#{} {} {} {} {}",
        i.id, i.kind, i.title, i.author, i.description
    )
    .to_lowercase();
    hay.contains(query)
}

/// Build the multi-line detail view for one item.
fn detail_text(item: &Item) -> Text<'static> {
    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            format!("#{} ", item.id),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            item.title.clone(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Span::raw(format!("  [{}]", item.state)),
    ]));
    lines.push(Line::from(format!("kind:   {}", item.kind)));
    if !item.author.is_empty() {
        lines.push(Line::from(format!("author: {}", item.author)));
    }
    if let Some(s) = item.severity {
        lines.push(Line::from(format!("severity: {s}  (0 = most important, 5 = least)")));
    }
    if let Some(r) = item.resolution {
        lines.push(Line::from(format!("resolution: {r}")));
    }
    lines.push(Line::from(format!(
        "created: {}   updated: {}",
        item.created_at.format("%Y-%m-%d %H:%M"),
        item.updated_at.format("%Y-%m-%d %H:%M"),
    )));

    if !item.description.is_empty() {
        lines.push(Line::from(""));
        for l in item.description.lines() {
            lines.push(Line::from(l.to_string()));
        }
    }

    if !item.notes.is_empty() {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("--- thread ({}) ---", item.notes.len()),
            Style::default().fg(Color::DarkGray),
        )));
        for note in &item.notes {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                note_header(note),
                Style::default().fg(Color::Cyan),
            )));
            for l in note.body.lines() {
                lines.push(Line::from(l.to_string()));
            }
        }
    }

    Text::from(lines)
}

fn note_header(note: &Note) -> String {
    let ts = note.timestamp.format("%Y-%m-%d %H:%M");
    if note.author.is_empty() {
        format!("[{ts}]")
    } else {
        format!("[{ts}] — {}", note.author)
    }
}

/// Build a list row with `left` (mark/id/kind/title) on the left and the dimmed
/// `author` right-aligned to `width`. The title is truncated before the author
/// so the author is never clipped off the right edge.
fn row_line(left: String, author: &str, width: usize) -> ListItem<'static> {
    let dim = Style::default().fg(Color::DarkGray);
    let who = truncate(author, 16);
    let who_len = who.chars().count();

    // No author, or no room for one: just the (possibly truncated) left side.
    if who_len == 0 || width <= who_len + 1 {
        return ListItem::new(Line::from(truncate(&left, width)));
    }

    let left_budget = width - who_len - 1; // reserve 1+ space of gap
    let left = if left.chars().count() > left_budget {
        truncate(&left, left_budget)
    } else {
        left
    };
    let pad = width - left.chars().count() - who_len;
    ListItem::new(Line::from(vec![
        Span::raw(left),
        Span::raw(" ".repeat(pad)),
        Span::styled(who, dim),
    ]))
}

/// Truncate `s` to at most `max` characters, adding an ellipsis if shortened.
fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}
