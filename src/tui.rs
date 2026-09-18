use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use ratatui::backend::Backend;
use ratatui::crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::layout::{Constraint, Direction, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{backend::CrosstermBackend, Frame, Terminal};

use crate::author;
use crate::editor;
use crate::model::{Item, Kind, Note, Resolution, State};
use crate::store::{DirFingerprint, Store};

const HELP: &str =
    "j/k move · f/b page · g/G top/bottom · Tab/Enter open · Space single/split · v stack/side · / find · n new · e title · E desc · m note · t kind · c close · r reopen · R reload · d del · a all · q quit";

/// Hints shown while the detail pane holds focus.
const DETAIL_HELP: &str =
    "j/k scroll · f/b page · g/G top/bottom · Space single/split · v stack/side · Tab/Esc/Bksp/h back to list · q quit";

/// Accent marking the focused pane — its border and, for the list, the selected
/// row both wear this color so focus reads at a glance.
const FOCUS_COLOR: Color = Color::Blue;

/// How long a transient status message shows before reverting to the hints.
const STATUS_TTL_SECS: u64 = 2;

/// Rows the detail pane scrolls per wheel notch. The list moves one item per
/// notch instead, since there the wheel is moving a selection, not a viewport.
const WHEEL_ROWS: u16 = 3;

/// How often the event loop wakes, when otherwise idle, to check the tracker
/// directory for external changes and auto-reload. Short enough to feel live,
/// long enough that the poll cost stays invisible.
const REFRESH_POLL: Duration = Duration::from_millis(1000);

/// Which pane is accepting navigation keys.
#[derive(PartialEq)]
enum Focus {
    List,
    Detail,
}

/// Whether the panes share the screen or take it in turns — a session-level
/// preference, toggled with Space and deliberately not persisted between runs.
#[derive(PartialEq)]
enum ViewMode {
    /// Both panes on screen at once (the default).
    Split,
    /// One pane at a time, full width: whichever one has focus.
    Single,
}

/// Which way a split divides the screen. Kept separately from `ViewMode` so
/// single view remembers the split you'd chosen when you come back to it.
#[derive(PartialEq)]
enum SplitDir {
    /// List left, detail right (the default).
    SideBySide,
    /// List above, detail below — the vertical split, for wide-but-short
    /// terminals or long titles.
    Stacked,
}

/// What the UI is currently waiting for.
enum Mode {
    Normal,
    /// Typing a title for a brand-new item.
    NewTitle(TextInput),
    /// Editing the selected item's title inline.
    EditTitle(TextInput),
    /// Typing an incremental filter query (live-applied as you type).
    Search(TextInput),
    /// Awaiting y/n to delete the item with this id.
    ConfirmDelete(u64),
}

/// A single-line editable buffer with a movable insertion point, shared by the
/// title and search prompts so text can be revised anywhere, not just appended
/// to and backspaced from the end.
#[derive(Default)]
struct TextInput {
    text: String,
    /// Insertion point as a byte offset into `text`; always on a char boundary,
    /// and `text.len()` when parked past the last character.
    cursor: usize,
}

impl TextInput {
    /// A buffer seeded with `text`, cursor at the end — where you'd want it when
    /// opening an existing title for editing.
    fn new(text: String) -> TextInput {
        let cursor = text.len();
        TextInput { text, cursor }
    }

    /// The char boundary before `i`, or None at the start of the buffer.
    fn prev_boundary(&self, i: usize) -> Option<usize> {
        self.text[..i].char_indices().next_back().map(|(at, _)| at)
    }

    /// The char boundary after `i`, or None at the end of the buffer.
    fn next_boundary(&self, i: usize) -> Option<usize> {
        self.text[i..].chars().next().map(|c| i + c.len_utf8())
    }

    fn insert(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Delete the character before the cursor.
    fn backspace(&mut self) {
        if let Some(prev) = self.prev_boundary(self.cursor) {
            self.text.remove(prev);
            self.cursor = prev;
        }
    }

    /// Delete the character under the cursor, leaving the cursor put.
    fn delete(&mut self) {
        if self.cursor < self.text.len() {
            self.text.remove(self.cursor);
        }
    }

    fn left(&mut self) {
        if let Some(prev) = self.prev_boundary(self.cursor) {
            self.cursor = prev;
        }
    }

    fn right(&mut self) {
        if let Some(next) = self.next_boundary(self.cursor) {
            self.cursor = next;
        }
    }

    fn home(&mut self) {
        self.cursor = 0;
    }

    fn end(&mut self) {
        self.cursor = self.text.len();
    }

    /// Start of the word before the cursor: skip any whitespace, then the run of
    /// non-whitespace before it (readline's `Ctrl+W`/`Ctrl+Left` boundary).
    fn word_start(&self) -> usize {
        let mut at = self.cursor;
        while let Some(prev) = self.prev_boundary(at) {
            if !self.char_at(prev).is_whitespace() {
                break;
            }
            at = prev;
        }
        while let Some(prev) = self.prev_boundary(at) {
            if self.char_at(prev).is_whitespace() {
                break;
            }
            at = prev;
        }
        at
    }

    /// End of the word after the cursor — the mirror of `word_start`.
    fn word_end(&self) -> usize {
        let mut at = self.cursor;
        while at < self.text.len() && self.char_at(at).is_whitespace() {
            at += self.char_at(at).len_utf8();
        }
        while at < self.text.len() && !self.char_at(at).is_whitespace() {
            at += self.char_at(at).len_utf8();
        }
        at
    }

    fn prev_word(&mut self) {
        self.cursor = self.word_start();
    }

    fn next_word(&mut self) {
        self.cursor = self.word_end();
    }

    fn delete_word_before(&mut self) {
        let start = self.word_start();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    fn delete_to_start(&mut self) {
        self.text.replace_range(..self.cursor, "");
        self.cursor = 0;
    }

    fn delete_to_end(&mut self) {
        self.text.truncate(self.cursor);
    }

    /// The character starting at byte offset `at`, which callers only ask for on
    /// a known boundary inside the buffer.
    fn char_at(&self, at: usize) -> char {
        self.text[at..].chars().next().expect("cursor on a boundary")
    }
}

/// Apply the line-editing keys every text prompt shares. Returns whether the key
/// was consumed, leaving mode-specific keys (Enter, Esc) to the caller.
fn apply_edit(input: &mut TextInput, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    match key.code {
        KeyCode::Left if ctrl || alt => input.prev_word(),
        KeyCode::Right if ctrl || alt => input.next_word(),
        KeyCode::Left => input.left(),
        KeyCode::Right => input.right(),
        KeyCode::Home => input.home(),
        KeyCode::End => input.end(),
        KeyCode::Backspace if ctrl || alt => input.delete_word_before(),
        KeyCode::Backspace => input.backspace(),
        KeyCode::Delete => input.delete(),
        // Readline muscle memory, for terminals that swallow the arrow variants.
        KeyCode::Char('a') if ctrl => input.home(),
        KeyCode::Char('e') if ctrl => input.end(),
        KeyCode::Char('b') if ctrl => input.left(),
        KeyCode::Char('f') if ctrl => input.right(),
        KeyCode::Char('w') if ctrl => input.delete_word_before(),
        KeyCode::Char('u') if ctrl => input.delete_to_start(),
        KeyCode::Char('k') if ctrl => input.delete_to_end(),
        // Any other Ctrl/Alt chord is not ours — don't type it into the buffer.
        KeyCode::Char(_) if ctrl || alt => return false,
        KeyCode::Char(c) => input.insert(c),
        _ => return false,
    }
    true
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
    /// Which pane navigation keys drive.
    focus: Focus,
    /// Whether the panes share the screen or take it in turns.
    view: ViewMode,
    /// Which way the panes divide the screen while split.
    split: SplitDir,
    /// Rows the detail pane is scrolled down by (clamped during render).
    detail_scroll: u16,
    /// Visible height of the detail pane's inner area, set during render and
    /// used to page by a screenful.
    detail_viewport: u16,
    /// Visible height of the list's inner area, set during render and used to
    /// page the selection by a screenful.
    list_viewport: u16,
    /// Scroll offset of the list, owned across frames so the widget's view is
    /// stable and a click can be mapped back to the item under it.
    list_state: ListState,
    /// Where the two panes last rendered, so mouse events can be routed to
    /// whichever one they land in.
    list_area: Rect,
    detail_area: Rect,
    status: String,
    pending: Option<Effect>,
    /// Fingerprint of the items directory as of our last load, so the event
    /// loop can spot changes made outside this session and auto-reload.
    last_fingerprint: DirFingerprint,
    quit: bool,
}

/// Entry point: set up the terminal, run the loop, and always restore it.
pub fn run(cwd: &Path) -> Result<(), String> {
    let store =
        Store::discover(cwd).ok_or_else(|| "no tracker found. Run `bugs init` first.".to_string())?;

    enable_raw_mode().map_err(|e| e.to_string())?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableMouseCapture).map_err(|e| e.to_string())?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend).map_err(|e| e.to_string())?;

    let mut app = App::new(store, cwd.to_path_buf());
    let result = app.event_loop(&mut terminal);

    // Restore the terminal no matter how we exited.
    disable_raw_mode().ok();
    execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    )
    .ok();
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
    // Release the mouse too, so `$EDITOR` gets its own mouse handling back.
    execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen
    )
    .map_err(|e| e.to_string())?;

    let result = editor::edit_text(seed, hint);

    enable_raw_mode().map_err(|e| e.to_string())?;
    execute!(
        terminal.backend_mut(),
        EnterAlternateScreen,
        EnableMouseCapture
    )
    .map_err(|e| e.to_string())?;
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
            focus: Focus::List,
            view: ViewMode::Split,
            split: SplitDir::SideBySide,
            detail_scroll: 0,
            detail_viewport: 0,
            list_viewport: 0,
            list_state: ListState::default(),
            list_area: Rect::default(),
            detail_area: Rect::default(),
            status: HELP.into(),
            pending: None,
            last_fingerprint: DirFingerprint::default(),
            quit: false,
        };
        app.refresh();
        app
    }

    /// The query currently shaping the list: the live buffer while searching,
    /// otherwise the committed filter.
    fn active_query(&self) -> &str {
        match &self.mode {
            Mode::Search(buf) => &buf.text,
            _ => &self.filter,
        }
    }

    /// Reload items from disk, applying the open/all and text filters.
    fn reload(&mut self) -> Result<(), String> {
        // Snapshot the directory state we're about to read, so a later poll only
        // fires on changes that land *after* this load (including our own saves,
        // which must not read back as external edits). Captured before the read
        // so a change racing in mid-load is caught on the next tick, not missed.
        let fingerprint = self.store.fingerprint();
        let mut items = self.store.load_all().map_err(|e| e.to_string())?;
        // Commit the snapshot only now that the read has actually succeeded.
        // Committing it up front strands the TUI on any transient failure: the
        // CLI writes items non-atomically, so a poll landing inside another
        // process's write (or an agent's) reads a half-written file and the
        // whole load fails — yet the new on-disk state would already be marked
        // as seen, so the poll never looks at it again. The change is lost for
        // good, and the error message reverts to the hints after two seconds,
        // leaving no trace. Leaving the old fingerprint in place instead means
        // the next tick simply tries again.
        self.last_fingerprint = fingerprint;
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
        // With nothing to detail, the detail pane has nothing to say — and under
        // single view it would be the whole screen. Fall back to the list.
        if self.items.is_empty() {
            self.focus = Focus::List;
        }
        Ok(())
    }

    /// Reload, surfacing any error in the status line instead of aborting.
    fn refresh(&mut self) {
        if let Err(e) = self.reload() {
            self.status = format!("error: {e}");
        }
    }

    /// Reload but keep the cursor parked on the same item (by id) rather than on
    /// the same row, so a reload triggered by an external add/delete — where row
    /// positions may shift — doesn't yank the user's selection to a different
    /// item. Used by the manual `R` key and the auto-refresh poll.
    fn reload_keeping_place(&mut self) {
        let keep = self.selected_id();
        self.refresh();
        if let Some(id) = keep {
            if let Some(pos) = self.items.iter().position(|i| i.id == id) {
                self.selected = pos;
            }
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

            // Block until input, but wake at least every REFRESH_POLL so we can
            // pick up external changes, and sooner if a status is due to expire.
            let timeout = expires_at
                .map(|exp| exp.saturating_duration_since(Instant::now()))
                .map_or(REFRESH_POLL, |t| t.min(REFRESH_POLL));

            let had_input = event::poll(timeout).map_err(|e| e.to_string())?;
            if had_input {
                match event::read().map_err(|e| e.to_string())? {
                    Event::Key(key) if key.kind == KeyEventKind::Press => self.on_key(key),
                    Event::Mouse(mouse) => self.on_mouse(mouse),
                    _ => {}
                }
                // Actions that must suspend the terminal run here, outside draw.
                if let Some(effect) = self.pending.take() {
                    self.handle_effect(terminal, effect);
                }
            }

            // On every wake — keypress or tick — reload if the tracker directory
            // changed under us (a CLI edit, another TUI, a pull). Our own saves
            // already updated the fingerprint via reload(), so they don't match
            // here and won't cause a redundant reload.
            if self.store.fingerprint() != self.last_fingerprint {
                self.reload_keeping_place();
                self.status = "reloaded (external changes)".into();
            }

            // Timed out with no input and the status has expired: revert to hints.
            if !had_input && expires_at.is_some_and(|exp| Instant::now() >= exp) {
                self.status = HELP.into();
                armed = None;
                expires_at = None;
            }
        }
        Ok(())
    }

    fn on_key(&mut self, key: KeyEvent) {
        // Only the text prompts care about modifiers; the rest read the code.
        match &self.mode {
            Mode::Normal => match self.focus {
                Focus::List => self.on_key_normal(key.code),
                Focus::Detail => self.on_key_detail(key.code),
            },
            Mode::NewTitle(_) => self.on_key_new_title(key),
            Mode::EditTitle(_) => self.on_key_edit_title(key),
            Mode::Search(_) => self.on_key_search(key),
            Mode::ConfirmDelete(_) => self.on_key_confirm(key.code),
        }
    }

    /// Route a mouse event to whichever pane it landed in. Only Normal mode
    /// listens: while a prompt is open the keyboard owns the session, and a
    /// stray click shouldn't move the selection out from under it.
    fn on_mouse(&mut self, mouse: MouseEvent) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        // A folded pane is left zero-sized, which no position falls inside.
        let at = Position::new(mouse.column, mouse.row);
        let over_list = self.list_area.contains(at);
        let over_detail = self.detail_area.contains(at);

        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if over_list {
                    // Clicking a row selects it; clicking the pane's padding or
                    // its empty tail just moves focus.
                    if let Some(index) = self.item_at_row(mouse.row) {
                        self.select(index);
                    }
                    self.focus = Focus::List;
                } else if over_detail {
                    self.focus = Focus::Detail;
                }
            }
            // The wheel drives whichever pane it's hovering, focused or not —
            // that's what makes it feel like a mouse rather than a hotkey.
            MouseEventKind::ScrollDown if over_list => self.move_selection(1),
            MouseEventKind::ScrollUp if over_list => self.move_selection(-1),
            MouseEventKind::ScrollDown if over_detail => {
                self.detail_scroll = self.detail_scroll.saturating_add(WHEEL_ROWS);
            }
            MouseEventKind::ScrollUp if over_detail => {
                self.detail_scroll = self.detail_scroll.saturating_sub(WHEEL_ROWS);
            }
            _ => {}
        }
    }

    /// The item index drawn at screen row `row`, if that row holds one. Maps
    /// through the list's scroll offset, so it stays right once the list is
    /// long enough to scroll.
    fn item_at_row(&self, row: u16) -> Option<usize> {
        // Rows inside the block's borders: the first item sits one row below
        // the pane's top edge.
        let first_row = self.list_area.y + 1;
        let visible = row.checked_sub(first_row)? as usize;
        if visible >= self.list_viewport as usize {
            return None; // the bottom border
        }
        let index = self.list_state.offset() + visible;
        (index < self.items.len()).then_some(index)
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
            KeyCode::Char('j') | KeyCode::Down => self.move_selection(1),
            KeyCode::Char('k') | KeyCode::Up => self.move_selection(-1),
            // Page/top/bottom mirror the detail pane's keys, so the same
            // muscle memory drives both sides.
            KeyCode::Char('f') | KeyCode::PageDown => self.move_selection(self.list_page()),
            KeyCode::Char('b') | KeyCode::PageUp => self.move_selection(-self.list_page()),
            KeyCode::Char('g') | KeyCode::Home => self.select(0),
            KeyCode::Char('G') | KeyCode::End => self.select(usize::MAX),
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') | KeyCode::Enter => {
                // Enter the selected item — which in single view hands the whole
                // screen to the detail pane. Only worth it when there's an item.
                if self.selected_id().is_some() {
                    self.focus = Focus::Detail;
                }
            }
            KeyCode::Char(' ') => self.toggle_view(),
            KeyCode::Char('v') => self.toggle_split(),
            KeyCode::Char('a') => {
                self.show_all = !self.show_all;
                self.refresh();
                self.status = if self.show_all { "showing all" } else { "showing open" }.into();
            }
            KeyCode::Char('/') => {
                self.mode = Mode::Search(TextInput::default());
                self.refresh();
            }
            KeyCode::Char('c') => self.close_selected(),
            KeyCode::Char('r') => self.reopen_selected(),
            KeyCode::Char('R') => {
                self.reload_keeping_place();
                self.status = "reloaded".into();
            }
            KeyCode::Char('t') => self.cycle_kind(),
            KeyCode::Char('e') => {
                if let Some(item) = self.items.get(self.selected) {
                    self.mode = Mode::EditTitle(TextInput::new(item.title.clone()));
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
            KeyCode::Char('n') => self.mode = Mode::NewTitle(TextInput::default()),
            _ => {}
        }
    }

    /// Keys while the detail pane holds focus: scroll it, or hand focus back to
    /// the list. The scroll offset is clamped to the content during render, so
    /// the handlers can bump it freely (e.g. `G` just parks at `u16::MAX`).
    fn on_key_detail(&mut self, code: KeyCode) {
        // Page by a screenful, leaving one row of overlap for orientation.
        let page = self.detail_viewport.saturating_sub(1).max(1);
        match code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Tab | KeyCode::Esc | KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                self.focus = Focus::List;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.detail_scroll = self.detail_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.detail_scroll = self.detail_scroll.saturating_sub(1);
            }
            KeyCode::Char('f') | KeyCode::PageDown => {
                self.detail_scroll = self.detail_scroll.saturating_add(page);
            }
            KeyCode::Char('b') | KeyCode::PageUp => {
                self.detail_scroll = self.detail_scroll.saturating_sub(page);
            }
            KeyCode::Char('g') | KeyCode::Home => self.detail_scroll = 0,
            KeyCode::Char('G') | KeyCode::End => self.detail_scroll = u16::MAX,
            KeyCode::Char(' ') => self.toggle_view(),
            KeyCode::Char('v') => self.toggle_split(),
            _ => {}
        }
    }

    /// How far `f`/`b` jump in the list: a screenful less one row of overlap,
    /// the same rule the detail pane pages by.
    fn list_page(&self) -> i64 {
        self.list_viewport.saturating_sub(1).max(1) as i64
    }

    /// Move the selection `delta` rows, stopping at either end of the list.
    fn move_selection(&mut self, delta: i64) {
        if self.items.is_empty() {
            return;
        }
        let last = (self.items.len() - 1) as i64;
        self.select((self.selected as i64 + delta).clamp(0, last) as usize);
    }

    /// Select `index`, clamped to the list (so `usize::MAX` parks on the last
    /// item), and show the newly selected item's detail from its top.
    fn select(&mut self, index: usize) {
        let Some(last) = self.items.len().checked_sub(1) else {
            return;
        };
        self.selected = index.min(last);
        self.detail_scroll = 0;
    }

    /// Switch between the split and single view. Focus stays where it is: under
    /// single view it's what decides which pane you're looking at.
    fn toggle_view(&mut self) {
        self.view = match self.view {
            ViewMode::Split => ViewMode::Single,
            ViewMode::Single => ViewMode::Split,
        };
        self.status = match self.view {
            ViewMode::Split => "split view".into(),
            ViewMode::Single => "single view".into(),
        };
    }

    /// Flip the split between side-by-side and stacked. Asking for a split while
    /// in single view also brings the split back, so the key always shows its
    /// work rather than silently changing what Space will do later.
    fn toggle_split(&mut self) {
        self.split = match self.split {
            SplitDir::SideBySide => SplitDir::Stacked,
            SplitDir::Stacked => SplitDir::SideBySide,
        };
        self.view = ViewMode::Split;
        self.status = match self.split {
            SplitDir::SideBySide => "split: side by side".into(),
            SplitDir::Stacked => "split: stacked".into(),
        };
    }

    fn on_key_new_title(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = "cancelled".into();
            }
            KeyCode::Enter => {
                if let Mode::NewTitle(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    let title = buf.text.trim().to_string();
                    if title.is_empty() {
                        self.status = "empty title, nothing created".into();
                    } else {
                        self.create_item(title);
                    }
                }
            }
            _ => {
                if let Mode::NewTitle(buf) = &mut self.mode {
                    apply_edit(buf, key);
                }
            }
        }
    }

    fn on_key_edit_title(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.mode = Mode::Normal;
                self.status = "cancelled".into();
            }
            KeyCode::Enter => {
                if let Mode::EditTitle(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    let title = buf.text.trim().to_string();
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
            _ => {
                if let Mode::EditTitle(buf) = &mut self.mode {
                    apply_edit(buf, key);
                }
            }
        }
    }

    fn on_key_search(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                // Abandon this search; the committed filter (if any) is restored.
                self.mode = Mode::Normal;
                self.refresh();
                self.status = "search cancelled".into();
            }
            KeyCode::Enter => {
                if let Mode::Search(buf) = std::mem::replace(&mut self.mode, Mode::Normal) {
                    self.filter = buf.text.trim().to_string();
                }
                self.refresh();
                self.status = if self.filter.is_empty() {
                    "filter cleared".into()
                } else {
                    format!("filter: /{}", self.filter)
                };
            }
            _ => {
                // Only re-filter when the query itself changed — moving the
                // cursor leaves the list alone.
                let mut changed = false;
                if let Mode::Search(buf) = &mut self.mode {
                    let before = buf.text.clone();
                    apply_edit(buf, key);
                    changed = buf.text != before;
                }
                if changed {
                    self.refresh();
                }
            }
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
            remotes: Vec::new(),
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

    fn render(&mut self, f: &mut Frame) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(1), Constraint::Length(1)])
            .split(f.area());

        // Whichever pane isn't drawn has its rect zeroed, so mouse hit-testing
        // can't land on a pane that isn't on screen.
        match (&self.view, &self.focus) {
            (ViewMode::Split, _) => {
                // Side by side divides the columns; stacked divides the rows.
                // Either way the list takes the smaller share.
                let direction = match self.split {
                    SplitDir::SideBySide => Direction::Horizontal,
                    SplitDir::Stacked => Direction::Vertical,
                };
                let panes = Layout::default()
                    .direction(direction)
                    .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
                    .split(chunks[0]);

                self.render_list(f, panes[0]);
                self.render_detail(f, panes[1]);
            }
            // Single view: the focused pane owns the screen. Long titles get the
            // full width in the list, and the whole item does in the detail.
            (ViewMode::Single, Focus::List) => {
                self.render_list(f, chunks[0]);
                self.detail_area = Rect::default();
            }
            (ViewMode::Single, Focus::Detail) => {
                self.render_detail(f, chunks[0]);
                self.list_area = Rect::default();
            }
        }
        self.render_status(f, chunks[1]);
    }

    fn render_list(&mut self, f: &mut Frame, area: Rect) {
        // Usable text width per row = pane width, minus the two block borders
        // and the two-column highlight symbol reserved on every row.
        let text_width = (area.width as usize).saturating_sub(4);
        // Rows visible between the block's top and bottom borders — what `f`/`b`
        // page by, and what a click's row is measured against.
        self.list_viewport = area.height.saturating_sub(2);
        self.list_area = area;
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
                let refs = match i.remotes.split_first() {
                    None => String::new(),
                    Some((first, [])) => format!(" \u{2192}{first}"),
                    Some((first, rest)) => format!(" \u{2192}{first} +{}", rest.len()),
                };
                let left = format!("{mark} {id:<3} {kind:<4} {sev} {}{refs}", i.title);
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

        // The selected row is accented while the list has focus, and faded when
        // focus is in the detail pane so it's obvious which side is live.
        let focused = self.focus == Focus::List;
        let highlight = if focused {
            Style::default()
                .bg(FOCUS_COLOR)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(Color::DarkGray)
        };

        let list = List::new(rows)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(pane_border(focused))
                    .title(title),
            )
            .highlight_style(highlight)
            .highlight_symbol("▶ ");

        // The state is kept across frames: the widget scrolls it just far enough
        // to reveal the selection, and its offset is what turns a clicked screen
        // row back into an item index.
        let selection = (!self.items.is_empty()).then_some(self.selected);
        self.list_state.select(selection);
        f.render_stateful_widget(list, area, &mut self.list_state);
    }

    fn render_detail(&mut self, f: &mut Frame, area: Rect) {
        let text = match self.items.get(self.selected) {
            Some(item) => detail_text(item),
            None => Text::from("No items. Press 'n' to create one."),
        };

        // Inner area excludes the block's borders on all four sides.
        let inner_w = (area.width as usize).saturating_sub(2);
        let inner_h = area.height.saturating_sub(2);
        self.detail_viewport = inner_h;
        self.detail_area = area;

        // How many rows the (word-wrapped) content occupies, and thus how far
        // down we can scroll before the last line sits at the pane's bottom.
        let content_rows: usize = text
            .lines
            .iter()
            .map(|line| wrapped_rows(&line_string(line), inner_w))
            .sum();
        let max_scroll = (content_rows as u16).saturating_sub(inner_h);
        self.detail_scroll = self.detail_scroll.min(max_scroll);

        let focused = self.focus == Focus::Detail;
        // Surface scroll position only when there's something to scroll.
        let title = if max_scroll > 0 {
            format!(" detail  [{}/{}] ", self.detail_scroll, max_scroll)
        } else {
            " detail ".to_string()
        };

        let detail = Paragraph::new(text)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(pane_border(focused))
                    .title(title),
            )
            .wrap(Wrap { trim: false })
            .scroll((self.detail_scroll, 0));
        f.render_widget(detail, area);
    }

    fn render_status(&self, f: &mut Frame, area: Rect) {
        let line = match &self.mode {
            // The detail pane has its own navigation keys, so advertise those
            // while it holds focus instead of the list's hotkeys.
            Mode::Normal if self.focus == Focus::Detail => Line::from(DETAIL_HELP),
            Mode::Normal => Line::from(self.status.clone()),
            Mode::NewTitle(buf) => {
                prompt_line("new title: ", buf, "   (Enter to save, Esc to cancel)")
            }
            Mode::EditTitle(buf) => {
                prompt_line("edit title: ", buf, "   (Enter to save, Esc to cancel)")
            }
            Mode::Search(buf) => prompt_line("/", buf, "   (Enter to apply, Esc to cancel)"),
            Mode::ConfirmDelete(id) => Line::from(Span::styled(
                format!("delete #{id}? (y/n)"),
                Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            )),
        };
        f.render_widget(Paragraph::new(line), area);
    }
}

/// Case-insensitive match of an already-lowercased `query` against an item's
/// id, kind, title, author, description, and remote references.
fn item_matches(i: &Item, query: &str) -> bool {
    let mut hay = format!(
        "#{} {} {} {} {}",
        i.id, i.kind, i.title, i.author, i.description
    );
    for r in &i.remotes {
        hay.push(' ');
        hay.push_str(&r.to_string());
    }
    hay.to_lowercase().contains(query)
}

/// Border style for a pane, accented with [`FOCUS_COLOR`] when it holds focus.
fn pane_border(focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(FOCUS_COLOR)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
    }
}

/// The plain text of a rendered line, for measuring how it word-wraps.
fn line_string(line: &Line) -> String {
    line.spans.iter().map(|s| s.content.as_ref()).collect()
}

/// How many rows `text` occupies when word-wrapped to `width` columns. A greedy
/// word wrap that mirrors ratatui's `Wrap { trim: false }` closely enough to
/// bound the detail pane's scroll offset (over- or under-counting by a row only
/// leaves a blank line or one unreachable row, never traps content).
fn wrapped_rows(text: &str, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    let mut rows = 1usize;
    let mut col = 0usize;
    for (i, word) in text.split(' ').enumerate() {
        let wlen = word.chars().count();
        // Every space but the leading one costs a column on the current row.
        let need = if i == 0 { wlen } else { wlen + 1 };
        if i > 0 && col + need > width {
            rows += 1;
            col = wlen;
        } else {
            col += need;
        }
        // A single word wider than the pane hard-wraps across several rows.
        while col > width {
            rows += 1;
            col -= width;
        }
    }
    rows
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
    for r in &item.remotes {
        lines.push(Line::from(format!("remote: {}", r.labeled())));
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

/// Render a text prompt as `label` + the buffer + `hint`, with a block cursor
/// drawn at the insertion point: highlighting the character it sits on, or a
/// solid block when parked past the end of the text.
fn prompt_line(label: &str, input: &TextInput, hint: &str) -> Line<'static> {
    let accent = Style::default().fg(Color::Yellow);
    let under_cursor = Style::default().bg(Color::Yellow).fg(Color::Black);

    let mut spans = vec![Span::styled(label.to_string(), accent)];
    spans.push(Span::raw(input.text[..input.cursor].to_string()));
    match input.next_boundary(input.cursor) {
        Some(next) => {
            spans.push(Span::styled(
                input.text[input.cursor..next].to_string(),
                under_cursor,
            ));
            spans.push(Span::raw(input.text[next..].to_string()));
        }
        None => spans.push(Span::styled("\u{2588}", accent)),
    }
    spans.push(Span::raw(hint.to_string()));
    Line::from(spans)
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

#[cfg(test)]
mod list_tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use std::env;
    use std::fs;

    fn item(id: u64) -> Item {
        let now = Utc::now();
        Item {
            id,
            kind: Kind::Bug,
            title: format!("item {id}"),
            description: String::new(),
            author: String::new(),
            severity: None,
            state: State::Open,
            resolution: None,
            created_at: now,
            updated_at: now,
            remotes: Vec::new(),
            notes: Vec::new(),
        }
    }

    /// An app over a throwaway tracker, holding `rows` items and rendering into
    /// a list `viewport` rows tall.
    fn app_with(tag: &str, rows: u64, viewport: u16) -> App {
        let dir = env::temp_dir().join(format!("bugcat-nav-{tag}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let store = Store::init(&dir).unwrap();
        let mut app = App::new(store, dir);
        app.items = (1..=rows).map(item).collect();
        app.list_viewport = viewport;
        app
    }

    fn done(app: &App) {
        fs::remove_dir_all(&app.cwd).ok();
    }

    /// A failed reload must not bank the fingerprint it was reading. The CLI
    /// writes items non-atomically, so a poll can land inside another process's
    /// write and fail to parse a half-written file; if that failure counted as
    /// having seen the new state, the poll would never revisit it and the
    /// change would be lost for the rest of the session.
    #[test]
    fn a_failed_reload_is_retried_rather_than_banked() {
        let dir = env::temp_dir().join(format!("bugcat-poison-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        let store = Store::init(&dir).unwrap();
        let items_dir = dir.join(crate::store::DATA_DIR).join("items");
        fs::write(items_dir.join("1.toml"), toml::to_string(&item(1)).unwrap()).unwrap();

        let mut app = App::new(store, dir.clone());
        assert_eq!(app.items.len(), 1);
        let seen = app.last_fingerprint.clone();

        // A half-written file: the directory has changed, but it won't parse.
        fs::write(items_dir.join("2.toml"), "id = 2\nkind = \"bug\"\ntitl").unwrap();
        app.refresh();
        assert!(app.status.starts_with("error:"), "the failure must surface");
        assert_eq!(
            app.last_fingerprint, seen,
            "a failed read must leave the fingerprint alone so the poll retries"
        );

        // The writer finishes; the very next poll has to pick the item up.
        let mut second = item(2);
        second.title = "finished writing".into();
        fs::write(items_dir.join("2.toml"), toml::to_string(&second).unwrap()).unwrap();
        assert_ne!(
            app.store.fingerprint(),
            app.last_fingerprint,
            "the completed write must still look like a change"
        );
        app.reload_keeping_place();
        assert_eq!(app.items.len(), 2, "the recovered item must appear");

        done(&app);
    }

    #[test]
    fn pages_by_a_screenful_and_stops_at_the_ends() {
        // Viewport 5 pages by 4, keeping a row of overlap.
        let mut app = app_with("page", 10, 5);
        app.on_key_normal(KeyCode::Char('f'));
        assert_eq!(app.selected, 4);
        app.on_key_normal(KeyCode::PageDown);
        assert_eq!(app.selected, 8);
        app.on_key_normal(KeyCode::Char('f'));
        assert_eq!(app.selected, 9, "paging past the end parks on the last item");
        app.on_key_normal(KeyCode::Char('b'));
        assert_eq!(app.selected, 5);
        app.on_key_normal(KeyCode::PageUp);
        assert_eq!(app.selected, 1);
        app.on_key_normal(KeyCode::Char('b'));
        assert_eq!(app.selected, 0, "paging past the start parks on the first item");
        done(&app);
    }

    #[test]
    fn jumps_to_top_and_bottom() {
        let mut app = app_with("ends", 10, 5);
        app.on_key_normal(KeyCode::Char('G'));
        assert_eq!(app.selected, 9);
        app.on_key_normal(KeyCode::Char('g'));
        assert_eq!(app.selected, 0);
        app.on_key_normal(KeyCode::End);
        assert_eq!(app.selected, 9);
        app.on_key_normal(KeyCode::Home);
        assert_eq!(app.selected, 0);
        done(&app);
    }

    #[test]
    fn moving_resets_the_detail_scroll() {
        let mut app = app_with("scroll", 10, 5);
        for code in [
            KeyCode::Char('j'),
            KeyCode::Char('k'),
            KeyCode::Char('f'),
            KeyCode::Char('b'),
            KeyCode::Char('G'),
            KeyCode::Char('g'),
        ] {
            app.detail_scroll = 7;
            app.on_key_normal(code);
            assert_eq!(app.detail_scroll, 0, "{code:?} should reset the detail scroll");
        }
        done(&app);
    }

    #[test]
    fn navigating_an_empty_list_is_a_no_op() {
        let mut app = app_with("empty", 0, 5);
        for code in [
            KeyCode::Char('j'),
            KeyCode::Char('f'),
            KeyCode::Char('G'),
            KeyCode::Char('g'),
        ] {
            app.on_key_normal(code);
            assert_eq!(app.selected, 0);
        }
        done(&app);
    }

    #[test]
    fn a_viewport_too_small_to_page_still_advances() {
        // Before the first render the viewport is 0; `f` must still move.
        let mut app = app_with("tiny", 10, 0);
        app.on_key_normal(KeyCode::Char('f'));
        assert_eq!(app.selected, 1);
        done(&app);
    }

    /// An app laid out as the renderer would leave it: a 10-row list pane on the
    /// left (8 rows of items between its borders) and a detail pane to its right.
    fn laid_out(tag: &str, rows: u64) -> App {
        let mut app = app_with(tag, rows, 8);
        app.list_area = Rect::new(0, 0, 40, 10);
        app.detail_area = Rect::new(40, 0, 40, 10);
        app
    }

    fn click(app: &mut App, column: u16, row: u16) {
        app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    fn wheel(app: &mut App, kind: MouseEventKind, column: u16, row: u16) {
        app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }

    #[test]
    fn clicking_a_row_selects_it() {
        let mut app = laid_out("click", 10);
        app.focus = Focus::Detail;
        click(&mut app, 5, 1); // first row, just inside the top border
        assert_eq!(app.selected, 0);
        assert!(app.focus == Focus::List, "a click moves focus to the list");
        click(&mut app, 5, 4);
        assert_eq!(app.selected, 3);
        done(&app);
    }

    #[test]
    fn clicking_maps_through_the_scroll_offset() {
        let mut app = laid_out("offset", 50);
        *app.list_state.offset_mut() = 20;
        click(&mut app, 5, 1);
        assert_eq!(app.selected, 20, "the top row is the first visible item");
        click(&mut app, 5, 8);
        assert_eq!(app.selected, 27);
        done(&app);
    }

    #[test]
    fn clicking_off_a_row_keeps_the_selection() {
        let mut app = laid_out("chrome", 3);
        app.selected = 1;
        app.focus = Focus::Detail;
        for (col, row) in [(5, 0), (5, 9), (5, 6)] {
            // top border, bottom border, and the empty tail below item #3
            click(&mut app, col, row);
            assert_eq!(app.selected, 1, "click at ({col},{row}) moved the selection");
            assert!(app.focus == Focus::List);
            app.focus = Focus::Detail;
        }
        done(&app);
    }

    #[test]
    fn clicking_the_detail_pane_focuses_it() {
        let mut app = laid_out("focus", 10);
        click(&mut app, 60, 5);
        assert!(app.focus == Focus::Detail);
        assert_eq!(app.selected, 0, "the detail pane doesn't change the selection");
        done(&app);
    }

    #[test]
    fn the_wheel_drives_the_pane_it_hovers() {
        let mut app = laid_out("wheel", 10);
        // Over the list: one item per notch, regardless of which pane has focus.
        app.focus = Focus::Detail;
        wheel(&mut app, MouseEventKind::ScrollDown, 5, 5);
        wheel(&mut app, MouseEventKind::ScrollDown, 5, 5);
        assert_eq!(app.selected, 2);
        assert!(app.focus == Focus::Detail, "the wheel doesn't steal focus");
        wheel(&mut app, MouseEventKind::ScrollUp, 5, 5);
        assert_eq!(app.selected, 1);

        // Over the detail pane: rows of text, and the selection stays put.
        wheel(&mut app, MouseEventKind::ScrollDown, 60, 5);
        assert_eq!(app.detail_scroll, WHEEL_ROWS);
        assert_eq!(app.selected, 1);
        wheel(&mut app, MouseEventKind::ScrollUp, 60, 5);
        assert_eq!(app.detail_scroll, 0);
        done(&app);
    }

    #[test]
    fn a_single_view_list_owns_the_whole_row() {
        let mut app = laid_out("single", 10);
        // Single view over the list: it spans the full width and the detail
        // rect is cleared, so a click on the right half still hits a row.
        app.list_area = Rect::new(0, 0, 80, 10);
        app.detail_area = Rect::default();
        click(&mut app, 60, 3);
        assert_eq!(app.selected, 2, "the wide list owns the whole row");
        assert!(app.focus == Focus::List);
        done(&app);
    }

    #[test]
    fn prompts_ignore_the_mouse() {
        let mut app = laid_out("prompt", 10);
        app.mode = Mode::NewTitle(TextInput::default());
        click(&mut app, 5, 4);
        wheel(&mut app, MouseEventKind::ScrollDown, 5, 4);
        assert_eq!(app.selected, 0, "a click must not disturb an open prompt");
        done(&app);
    }

    /// Draw a frame into an 80x24 test terminal, leaving the pane rects on the
    /// app exactly as a real render would.
    fn draw(app: &mut App) {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| app.render(f)).unwrap();
    }

    #[test]
    fn split_view_draws_both_panes() {
        let mut app = app_with("split-draw", 10, 0);
        draw(&mut app);
        assert_eq!(app.list_area.width, 36, "45% of 80 columns");
        assert_eq!(app.detail_area.width, 44);
        done(&app);
    }

    #[test]
    fn a_stacked_split_divides_the_rows() {
        let mut app = app_with("stacked", 10, 0);
        app.split = SplitDir::Stacked;
        draw(&mut app);
        // Both panes span the width; the list takes the top 45% of the 23 rows
        // left over once the status line has its own.
        assert_eq!(app.list_area.width, 80);
        assert_eq!(app.detail_area.width, 80);
        assert_eq!(app.list_area.y, 0);
        assert_eq!(app.list_area.height, 10);
        assert_eq!(app.detail_area.y, 10, "the detail sits directly below");
        assert_eq!(app.detail_area.height, 13);
        done(&app);
    }

    #[test]
    fn v_flips_the_split_and_restores_it_from_single_view() {
        let mut app = app_with("flip", 10, 0);
        app.on_key_normal(KeyCode::Char('v'));
        assert!(app.split == SplitDir::Stacked);
        app.on_key_normal(KeyCode::Char('v'));
        assert!(app.split == SplitDir::SideBySide);

        // Asking for a split from single view brings the split back.
        app.view = ViewMode::Single;
        app.on_key_normal(KeyCode::Char('v'));
        assert!(app.view == ViewMode::Split);
        assert!(app.split == SplitDir::Stacked);
        done(&app);
    }

    #[test]
    fn single_view_remembers_the_split_it_came_from() {
        let mut app = app_with("remember", 10, 0);
        app.split = SplitDir::Stacked;
        app.on_key_normal(KeyCode::Char(' ')); // to single
        draw(&mut app);
        assert_eq!(app.list_area.width, 80, "single view ignores the split");
        assert_eq!(app.detail_area, Rect::default());

        app.on_key_normal(KeyCode::Char(' ')); // back to split
        draw(&mut app);
        assert_eq!(app.list_area.height, 10, "still stacked, as we left it");
        assert_eq!(app.detail_area.y, 10);
        done(&app);
    }

    #[test]
    fn clicking_the_lower_pane_of_a_stack_focuses_the_detail() {
        let mut app = app_with("stack-click", 10, 0);
        app.split = SplitDir::Stacked;
        draw(&mut app);

        // Row 3 is inside the list at the top; row 15 is in the detail below.
        click(&mut app, 40, 3);
        assert_eq!(app.selected, 2);
        assert!(app.focus == Focus::List);
        click(&mut app, 40, 15);
        assert!(app.focus == Focus::Detail);
        assert_eq!(app.selected, 2, "the detail pane doesn't move the selection");
        done(&app);
    }

    #[test]
    fn single_view_gives_the_screen_to_the_focused_pane() {
        let mut app = app_with("single-draw", 10, 0);
        app.view = ViewMode::Single;

        draw(&mut app);
        assert_eq!(app.list_area.width, 80, "the list takes the full width");
        assert_eq!(app.detail_area, Rect::default(), "no detail pane on screen");

        app.focus = Focus::Detail;
        draw(&mut app);
        assert_eq!(app.detail_area.width, 80, "the detail takes over the screen");
        assert_eq!(app.list_area, Rect::default(), "no list on screen");
        done(&app);
    }

    #[test]
    fn entering_an_item_swaps_the_pane_and_leaving_swaps_back() {
        let mut app = app_with("swap", 10, 0);
        app.view = ViewMode::Single;
        draw(&mut app);

        app.on_key_normal(KeyCode::Tab);
        draw(&mut app);
        assert_eq!(app.detail_area.width, 80);
        assert_eq!(app.list_area, Rect::default());
        assert!(app.view == ViewMode::Single, "entering must not restore split");

        app.on_key_detail(KeyCode::Esc);
        draw(&mut app);
        assert_eq!(app.list_area.width, 80);
        assert_eq!(app.detail_area, Rect::default());
        assert!(app.view == ViewMode::Single, "leaving must not restore split");
        done(&app);
    }

    #[test]
    fn every_back_key_leaves_the_detail_pane() {
        let mut app = app_with("back", 10, 0);
        for code in [
            KeyCode::Tab,
            KeyCode::Esc,
            KeyCode::Backspace,
            KeyCode::Left,
            KeyCode::Char('h'),
        ] {
            app.focus = Focus::Detail;
            app.on_key_detail(code);
            assert!(app.focus == Focus::List, "{code:?} should go back to the list");
        }
        done(&app);
    }

    #[test]
    fn enter_opens_the_selected_item() {
        let mut app = app_with("enter", 10, 0);
        app.on_key_normal(KeyCode::Enter);
        assert!(app.focus == Focus::Detail);
        done(&app);
    }

    #[test]
    fn space_toggles_the_mode_without_moving_focus() {
        let mut app = app_with("toggle", 10, 0);
        app.focus = Focus::Detail;

        app.on_key_detail(KeyCode::Char(' '));
        assert!(app.view == ViewMode::Single);
        assert!(app.focus == Focus::Detail, "toggling must not steal focus");

        app.on_key_detail(KeyCode::Char(' '));
        assert!(app.view == ViewMode::Split);
        assert!(app.focus == Focus::Detail);
        done(&app);
    }

    #[test]
    fn an_empty_list_takes_focus_back() {
        let mut app = app_with("empty-focus", 0, 0);
        app.view = ViewMode::Single;
        app.focus = Focus::Detail;
        // Any reload re-checks this: with nothing to show, the detail pane must
        // not be left owning the screen.
        app.refresh();
        assert!(app.focus == Focus::List);
        draw(&mut app);
        assert_eq!(app.list_area.width, 80);
        done(&app);
    }

    #[test]
    fn an_empty_list_cannot_be_entered() {
        let mut app = app_with("empty-enter", 0, 0);
        app.on_key_normal(KeyCode::Tab);
        app.on_key_normal(KeyCode::Enter);
        assert!(app.focus == Focus::List);
        done(&app);
    }
}

#[cfg(test)]
mod input_tests {
    use super::{apply_edit, TextInput};
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// Drive the buffer with a key, as the event loop would.
    fn press(input: &mut TextInput, code: KeyCode, mods: KeyModifiers) -> bool {
        apply_edit(input, KeyEvent::new(code, mods))
    }

    fn plain(input: &mut TextInput, code: KeyCode) -> bool {
        press(input, code, KeyModifiers::NONE)
    }

    fn ctrl(input: &mut TextInput, code: KeyCode) -> bool {
        press(input, code, KeyModifiers::CONTROL)
    }

    #[test]
    fn types_at_the_cursor() {
        let mut input = TextInput::new("hello world".into());
        plain(&mut input, KeyCode::Home);
        for c in "say: ".chars() {
            plain(&mut input, KeyCode::Char(c));
        }
        assert_eq!(input.text, "say: hello world");
        assert_eq!(input.cursor, 5);
    }

    #[test]
    fn backspace_and_delete_straddle_the_cursor() {
        let mut input = TextInput::new("abcd".into());
        plain(&mut input, KeyCode::Left);
        plain(&mut input, KeyCode::Left); // between "ab" and "cd"
        plain(&mut input, KeyCode::Backspace);
        assert_eq!(input.text, "acd");
        plain(&mut input, KeyCode::Delete);
        assert_eq!(input.text, "ad");
        assert_eq!(input.cursor, 1);
    }

    #[test]
    fn motion_stops_at_the_edges() {
        let mut input = TextInput::new("ab".into());
        plain(&mut input, KeyCode::End);
        plain(&mut input, KeyCode::Right);
        assert_eq!(input.cursor, 2);
        plain(&mut input, KeyCode::Home);
        plain(&mut input, KeyCode::Left);
        assert_eq!(input.cursor, 0);
        // Deleting past either edge is a no-op, not a panic.
        plain(&mut input, KeyCode::Backspace);
        plain(&mut input, KeyCode::End);
        plain(&mut input, KeyCode::Delete);
        assert_eq!(input.text, "ab");
    }

    #[test]
    fn word_motion_and_deletion() {
        let mut input = TextInput::new("one two three".into());
        ctrl(&mut input, KeyCode::Left);
        assert_eq!(input.cursor, 8); // start of "three"
        ctrl(&mut input, KeyCode::Left);
        assert_eq!(input.cursor, 4); // start of "two"
        ctrl(&mut input, KeyCode::Right);
        assert_eq!(input.cursor, 7); // end of "two"
        ctrl(&mut input, KeyCode::Char('w'));
        assert_eq!(input.text, "one  three");
        assert_eq!(input.cursor, 4);
    }

    #[test]
    fn kills_to_either_end() {
        let mut input = TextInput::new("keep this drop this".into());
        input.cursor = 10;
        ctrl(&mut input, KeyCode::Char('k'));
        assert_eq!(input.text, "keep this ");
        ctrl(&mut input, KeyCode::Char('u'));
        assert_eq!(input.text, "");
        assert_eq!(input.cursor, 0);
    }

    #[test]
    fn multibyte_chars_move_whole() {
        let mut input = TextInput::new("héllo → ok".into());
        plain(&mut input, KeyCode::Home);
        plain(&mut input, KeyCode::Right);
        plain(&mut input, KeyCode::Right);
        assert_eq!(input.cursor, 3); // past 'h' and the two-byte 'é'
        plain(&mut input, KeyCode::Backspace);
        assert_eq!(input.text, "hllo → ok");
        plain(&mut input, KeyCode::End);
        ctrl(&mut input, KeyCode::Char('w'));
        ctrl(&mut input, KeyCode::Char('w'));
        assert_eq!(input.text, "hllo ");
    }

    #[test]
    fn unhandled_chords_are_not_typed() {
        let mut input = TextInput::new(String::new());
        assert!(!ctrl(&mut input, KeyCode::Char('c')));
        assert!(!plain(&mut input, KeyCode::Enter));
        assert!(!plain(&mut input, KeyCode::Esc));
        assert_eq!(input.text, "");
        // Shifted characters still type — SHIFT is not a chord.
        assert!(press(&mut input, KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert_eq!(input.text, "A");
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::wrapped_rows;

    #[test]
    fn wrapping_math() {
        assert_eq!(wrapped_rows("", 10), 1);
        assert_eq!(wrapped_rows("short", 10), 1);
        // exactly fills one row
        assert_eq!(wrapped_rows("0123456789", 10), 1);
        // "hello world" = 11 chars at width 10 -> "hello" / "world"
        assert_eq!(wrapped_rows("hello world", 10), 2);
        // three words, each wraps
        assert_eq!(wrapped_rows("aaaa bbbb cccc", 5), 3);
        // a single word longer than the pane hard-wraps
        assert_eq!(wrapped_rows("abcdefghijkl", 5), 3); // 12 chars / 5 = 3 rows
    }
}
