use crate::backend::{Backend, RemoteOp};
use crate::model::*;
use crate::theme;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};
use ratatui::style::Color;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub enum Msg {
    Loaded(Result<Project, String>),
    Comments(String, Result<Vec<Comment>, String>),
    OpDone(Result<(), String>),
    MilestoneCreated(String, Result<Milestone, String>),
    /// A new issue exists on GitHub: (placeholder item id, result)
    Created(String, Result<crate::backend::Created, String>),
    /// Result of an incremental refresh, and when it was started.
    Polled(Result<Option<crate::backend::Delta>, String>, Instant),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Focus {
    Milestones,
    Status,
    State,
    Labels,
    Type,
    List,
    Detail,
}

/// Sidebar panels, top to bottom (their number keys 1–5). Labels last: it takes the room
/// the others leave.
pub const SIDEBAR: [Focus; 5] = [Focus::Milestones, Focus::Status, Focus::State, Focus::Type, Focus::Labels];
const CYCLE: [Focus; 7] = [
    Focus::Milestones,
    Focus::Status,
    Focus::State,
    Focus::Type,
    Focus::Labels,
    Focus::List,
    Focus::Detail,
];

#[derive(Clone, PartialEq, Debug)]
pub enum Filt {
    Any,
    Missing,
    Is(String),
}

#[derive(Clone)]
pub struct Entry {
    pub label: String,
    pub filter: Filt,
    pub color: Color,
    #[allow(dead_code)] // sidebar is icon-free now; kept for a possible compact mode
    pub icon: &'static str,
    pub dim: bool,
    /// The "show N more…" line of a shortened list (no filter of its own).
    pub more: bool,
}

/// Milestones (versions) shown before "show N more…".
pub const MILESTONES_SHOWN: usize = 4;
/// Most frequent labels shown before "show N more…" (plus those of the focused issue).
pub const LABELS_SHOWN: usize = 8;
/// Labels in the label popup before "show all N…" (most used, sorted by name).
pub const POPUP_LABELS: usize = 15;

#[derive(Clone, Debug)]
pub enum Change {
    Status { item: String, to: Option<String> },
    Size { item: String, to: Option<String> },
    Milestone { item: String, to: Option<String> },
    /// The milestone as one of several versions (Jira Fix Versions): the milestone shown
    /// and the complete version list. Built from `Milestone` by `expand_versions`.
    Versions { item: String, milestone: Option<String>, to: Vec<String> },
    IssueType { item: String, to: Option<String> },
    Labels { item: String, to: Vec<String> },
    /// The (single) assignee, by display name; None: nobody.
    Assignee { item: String, to: Option<String> },
    /// Close (with reason) or reopen an issue / PR.
    Closed { item: String, closed: bool, not_planned: bool },
    Move { item: String, after: Option<String> },
    Text { item: String, title: String, body: String },
    MilestoneOpen { title: String, open: bool },
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum PopupKind {
    /// Pick a milestone, then mark as done (D)
    MilestoneDone,
    /// Organization issue type (T)
    Type,
    Status,
    Size,
    Milestone,
    Labels,
    CloseMilestone,
    /// Assign to a person (A)
    Assignee,
}

pub struct PopOpt {
    pub name: String,
    pub value: Option<String>,
    pub color: Color,
    pub checked: bool,
}

pub struct Popup {
    pub kind: PopupKind,
    pub title: String,
    pub options: Vec<PopOpt>,
    pub filter: String,
    pub cursor: usize,
    pub targets: Vec<String>,
    pub initial: HashSet<String>,
    /// Milestone popup: 0 = milestone column, 1 = group column
    pub col: u8,
    /// Milestone popup: 0 = keep position, 1 + n = group n
    pub gcursor: usize,
    /// Shortened list (option indices), while not filtering; empty: all options.
    pub top: Vec<usize>,
    /// The "show all N…" option (no value), shown below a shortened list.
    pub more: Option<usize>,
    /// Multi-select: options some of the targets have (not all) when the popup opened,
    /// and those still in that state (untouched: applying leaves them as they are).
    pub mixed_initial: HashSet<usize>,
    pub mixed: HashSet<usize>,
}

impl Popup {
    pub fn multi(&self) -> bool {
        self.kind == PopupKind::Labels
    }
    /// Space / click on a checkbox: on, off; an option some targets had cycles
    /// partly → all → none → partly.
    pub fn toggle(&mut self, i: usize) {
        if self.mixed.remove(&i) {
            self.options[i].checked = true;
        } else if self.options[i].checked {
            self.options[i].checked = false;
        } else if self.mixed_initial.contains(&i) {
            self.mixed.insert(i);
        } else {
            self.options[i].checked = true;
        }
    }

    /// Is option `i` the "show all N…" line?
    pub fn is_more(&self, i: usize) -> bool {
        self.more == Some(i)
    }
    /// Show all options (after "show all N…"); the cursor goes to the first one that
    /// was hidden.
    pub fn expand(&mut self) {
        let first_new = (0..self.options.len()).find(|i| !self.top.contains(i) && !self.is_more(*i));
        self.top.clear(); // `more` stays: that option is never shown again
        if let Some(i) = first_new {
            self.cursor = self.visible().iter().position(|&v| v == i).unwrap_or(0);
        }
    }
    /// Substring matches first, then looser fuzzy (subsequence) matches. Without a
    /// filter, a shortened list shows its top options and "show all N…".
    pub fn visible(&self) -> Vec<usize> {
        if self.filter.is_empty() && !self.top.is_empty() {
            return self.top.iter().copied().chain(self.more).collect();
        }
        let f = self.filter.to_lowercase();
        let (mut exact, mut loose) = (Vec::new(), Vec::new());
        for (i, o) in self.options.iter().enumerate() {
            if self.is_more(i) {
                continue;
            }
            if o.name.to_lowercase().contains(&f) {
                exact.push(i);
            } else if fuzzy(&f, &o.name) {
                loose.push(i);
            }
        }
        exact.extend(loose);
        exact
    }
}

/// Screen regions from the last frame, for mouse hit-testing.
#[derive(Default, Clone)]
pub struct Hits {
    /// (panel, whole section, entry list area, scroll offset)
    pub sidebar: Vec<(Focus, Rect, Rect, usize)>,
    pub list: Rect,
    pub search: Rect,
    pub table: Rect,
    pub detail: Rect,
    /// Links in the detail panel: (where, what a click does)
    pub links: Vec<(Rect, LinkAction)>,
    pub popup: Rect,
    pub popup_list: Rect,
}

/// What a click on a link in the detail panel does.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkAction {
    /// open in the browser
    Open(String),
    /// copy the URL
    Copy(String),
    /// show this issue (item id) in the list
    Reveal(String),
}

/// Issues gliding from their old screen row to their new one after a move.
/// Split text into displayed rows of at most `width` columns, at word boundaries:
/// (start, end, ends_logical_line). A wrapped row's `end` is the next row's start; it
/// ends after a space (a space at the very edge hangs into the cursor column). Only a
/// word longer than a row is split.
pub fn wrap_rows(chars: &[char], width: usize) -> Vec<(usize, usize, bool)> {
    let width = width.max(1);
    let cw = |c: char| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
    let mut out = Vec::new();
    let mut start = 0;
    while start <= chars.len() {
        let end = (start..chars.len()).find(|&i| chars[i] == '\n').unwrap_or(chars.len());
        let (mut s, mut w) = (start, 0);
        for i in start..end {
            if w + cw(chars[i]) > width && i > s {
                if chars[i] == ' ' {
                    // the space ends this row
                    out.push((s, i + 1, false));
                    s = i + 1;
                    w = 0;
                    continue;
                }
                match (s..i).rev().find(|&b| chars[b] == ' ') {
                    // break after the last space: the started word moves down
                    Some(b) => {
                        out.push((s, b + 1, false));
                        s = b + 1;
                        w = chars[s..i].iter().map(|&c| cw(c)).sum();
                    }
                    // one word longer than the row: split it
                    None => {
                        out.push((s, i, false));
                        s = i;
                        w = 0;
                    }
                }
            }
            w += cw(chars[i]);
        }
        out.push((s, end, true));
        start = end + 1;
    }
    out
}

pub struct MoveAnim {
    pub start: Instant,
    /// (item id, old row on screen relative to the list's first visible row)
    pub items: Vec<(String, i32)>,
}

pub const ANIM_DURATION: Duration = Duration::from_millis(250);
/// After landing, moved issues stay highlighted and fade out over this time.
pub const LAND_FADE: Duration = Duration::from_millis(1500);
pub const FLASH_DURATION: Duration = Duration::from_millis(1500);
/// One action on more issues than this asks first (read-only backends with writes).
pub const CONFIRM_OVER: usize = 3;
/// Rows changed from outside light up this long.
pub const REMOTE_FLASH: Duration = Duration::from_millis(2000);
/// Incremental refresh: changed issues every POLL_EVERY, all keys every KEYS_EVERY.
/// The refresh spinner shows at least this long.
const SPIN_MIN: Duration = Duration::from_millis(800);
pub const POLL_EVERY: Duration = Duration::from_secs(10);
pub const KEYS_EVERY: Duration = Duration::from_secs(120);

pub struct Drag {
    pub from_row: usize,
    pub over: Option<usize>,
}

/// Minimal single-buffer text editor (cursor in chars).
#[derive(Default)]
pub struct TextInput {
    pub chars: Vec<char>,
    pub cursor: usize,
    /// Column kept by up/down: (the cursor and text length it belongs to, column).
    /// Any other move or edit changes one of them and so forgets it.
    goal: Option<(usize, usize, usize)>,
}

impl TextInput {
    pub fn new(s: &str) -> Self {
        let chars: Vec<char> = s.chars().collect();
        Self { cursor: chars.len(), chars, goal: None }
    }
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
    /// Returns true if the key was consumed.
    fn key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            KeyCode::Home => self.cursor = self.line_start(self.cursor),
            KeyCode::Char('a') if ctrl => self.cursor = self.line_start(self.cursor),
            KeyCode::End => self.cursor = self.line_end(self.cursor),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            KeyCode::Char('w') if ctrl => {
                let mut i = self.cursor;
                while i > 0 && self.chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !self.chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                self.chars.drain(i..self.cursor);
                self.cursor = i;
            }
            KeyCode::Char('u') if ctrl => {
                let ls = self.line_start(self.cursor);
                self.chars.drain(ls..self.cursor);
                self.cursor = ls;
            }
            KeyCode::Char(c) if !ctrl => {
                self.chars.insert(self.cursor, c);
                self.cursor += 1;
            }
            _ => return false,
        }
        true
    }
    pub fn line_start(&self, pos: usize) -> usize {
        (0..pos).rev().find(|&i| self.chars[i] == '\n').map_or(0, |i| i + 1)
    }
    pub fn line_end(&self, pos: usize) -> usize {
        (pos..self.chars.len()).find(|&i| self.chars[i] == '\n').unwrap_or(self.chars.len())
    }
    /// Row (index into `wrap_rows`) that holds the cursor.
    fn visual_row(&self, rows: &[(usize, usize, bool)]) -> usize {
        let c = self.cursor;
        rows.iter().position(|&(s, e, last)| s <= c && (c < e || (c == e && last))).unwrap_or(0)
    }
    fn col_to_pos(&self, (s, e, last): (usize, usize, bool), col: usize) -> usize {
        let max = if last { e } else { e - 1 };
        let mut w = 0;
        for i in s..max {
            let cw = unicode_width::UnicodeWidthChar::width(self.chars[i]).unwrap_or(0);
            if w + cw > col {
                return i;
            }
            w += cw;
        }
        max
    }
    fn col_of(&self, s: usize) -> usize {
        self.chars[s..self.cursor].iter().map(|&c| unicode_width::UnicodeWidthChar::width(c).unwrap_or(0)).sum()
    }
    /// Up/down by displayed (wrapped) line, keeping the screen column: also across
    /// shorter lines in between. Past the first / last line: start / end of the text.
    pub fn up_visual(&mut self, width: usize) {
        self.move_visual(width, false)
    }
    pub fn down_visual(&mut self, width: usize) {
        self.move_visual(width, true)
    }
    fn move_visual(&mut self, width: usize, down: bool) {
        let rows = wrap_rows(&self.chars, width);
        let r = self.visual_row(&rows);
        let col = match self.goal {
            Some((c, n, col)) if c == self.cursor && n == self.chars.len() => col,
            _ => self.col_of(rows[r].0),
        };
        self.cursor = match (down, r) {
            (false, 0) => 0,
            (false, r) => self.col_to_pos(rows[r - 1], col),
            (true, r) if r + 1 >= rows.len() => self.chars.len(),
            (true, r) => self.col_to_pos(rows[r + 1], col),
        };
        self.goal = Some((self.cursor, self.chars.len(), col));
    }
    fn newline(&mut self) {
        self.chars.insert(self.cursor, '\n');
        self.cursor += 1;
    }
    /// Replace the line `ls..le` (cursor at its end).
    fn set_line(&mut self, ls: usize, le: usize, text: &str) {
        self.chars.splice(ls..le, text.chars());
        self.cursor = ls + text.chars().count();
    }
    pub fn insert(&mut self, text: &str) {
        for c in text.chars() {
            self.chars.insert(self.cursor, c);
            self.cursor += 1;
        }
    }
    /// Is the cursor on the first / last displayed row?
    fn on_edge_row(&self, width: usize, last: bool) -> bool {
        let rows = wrap_rows(&self.chars, width);
        let r = self.visual_row(&rows);
        if last { r + 1 >= rows.len() } else { r == 0 }
    }
}

/// Which lines of a new-issue list are descriptions: indented deeper than the first
/// line (a line of only spaces counts by its spaces: a fresh description line).
pub fn issue_list_desc_lines(title: &str) -> Vec<bool> {
    let indent = |l: &str| l.chars().take_while(|c| c.is_whitespace()).count();
    let base = title.lines().next().map_or(0, indent);
    title.lines().enumerate().map(|(i, l)| i > 0 && indent(l) > base).collect()
}

/// Lines without their common indentation, blank lines at both ends dropped.
fn dedent(lines: &[&str]) -> String {
    let indent = |l: &str| l.chars().take_while(|c| c.is_whitespace()).count();
    let min = lines.iter().filter(|l| !l.trim().is_empty()).map(|l| indent(l)).min().unwrap_or(0);
    let body: Vec<String> = lines.iter().map(|l| l.chars().skip(min.min(indent(l))).collect::<String>().trim_end().to_string()).collect();
    body.join("\n").trim_matches('\n').to_string()
}

/// A new-issue title starting with `- ` (or `* `): a list, one issue per line.
pub fn is_issue_list(title: &str) -> bool {
    let t = title.trim_start();
    t.starts_with("- ") || t.starts_with("* ") || t == "-" || t == "*"
}

/// Paste into the new-issue box: into the description when it has focus; into the
/// title, several lines either stay a list (a title starting with `- `) or are split
/// into the title (first line) and the description (the rest).
fn paste_new_issue(ip: &mut InputPopup, text: &str) {
    if ip.in_body {
        return ip.body.insert(text);
    }
    let mut joined = ip.input.chars.clone();
    joined.splice(ip.input.cursor..ip.input.cursor, text.chars());
    let joined: String = joined.into_iter().collect();
    if is_issue_list(&joined) || !text.contains('\n') {
        return ip.input.insert(text);
    }
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    ip.input.insert(first.trim_end());
    let rest = rest.trim_start_matches('\n');
    if !ip.body.chars.is_empty() && !rest.is_empty() {
        ip.body.cursor = ip.body.chars.len();
        ip.body.insert("\n");
    }
    ip.body.insert(rest);
    ip.in_body = !rest.is_empty();
}

#[derive(Clone, Copy, PartialEq)]
pub enum InputKind {
    Rename,
    Comment,
    /// New milestone title
    NewMilestone,
    /// Due date for the new milestone (title kept in `item_id`)
    MilestoneDue,
    /// New separator (item_id empty) or rename (item_id = separator id)
    Separator,
    /// Inline description editor
    Body,
    /// Title of a new issue
    NewIssue,
}

pub struct InputPopup {
    pub kind: InputKind,
    pub item_id: String,
    pub title: String,
    pub input: TextInput,
    /// New issue: the description (below the title in `input`) and whether it has focus
    pub body: TextInput,
    pub in_body: bool,
}

/// A row of the issue list: an item (index into project.items) or a separator id.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RowRef {
    Item(usize),
    Sep(u64),
    /// Line between the filtered list and search matches outside the filters.
    Divider,
    /// A search match that the sidebar filters hide (shown below the divider).
    Extra(usize),
    /// Header of a status section: (column index in `Project::columns`, issue count).
    Section(usize, usize),
}

/// Stable identity of a row across reorders.
#[derive(Clone, PartialEq, Debug)]
enum RowKey {
    Item(String),
    Sep(u64),
    Section(usize),
}

pub enum CommentState {
    Loading,
    Loaded(Vec<Comment>),
    Failed(String),
}

pub struct App {
    /// The tracker, e.g. `example-org/projects/3` (shown while loading).
    pub name: String,
    /// Base name of this project's cache files.
    cache_key: String,
    pub project: Option<Project>,
    pub loading: bool,
    pub load_error: Option<String>,
    pub last_loaded: Option<Instant>,
    need_reload: bool,

    pub focus: Focus,
    last_sidebar: Focus,
    pub cursors: HashMap<Focus, usize>,
    pub list_cursor: usize,
    pub list_height: usize,
    pub selected: HashSet<String>,
    pub search: String,
    pub search_active: bool,
    pub detail_scroll: u16,
    pub popup: Option<Popup>,
    pub help: bool,
    pub message: Option<(String, bool, Instant)>,
    pub pending: usize,
    undo: Vec<Vec<Change>>,
    pub comments: HashMap<String, CommentState>,
    last_focus_id: Option<String>,
    focus_since: Instant,
    pub quit: bool,
    quit_armed: bool,
    pub editor_for: Option<String>,
    pub input: Option<InputPopup>,
    /// Main loop should open $EDITOR on the input popup's text.
    pub compose_external: bool,
    clipboard: Option<arboard::Clipboard>,
    pub hits: Hits,
    pub list_offset: usize,
    /// Scrolled with the mouse wheel while the cursor was on this row: the view stays
    /// where it was scrolled to. Any cursor move ends it (the view follows the cursor).
    pub list_free: Option<usize>,
    pub sidebar_offsets: HashMap<Focus, usize>,
    /// Panels scrolled with the mouse wheel: the view stays where it was scrolled to,
    /// even if that hides the active entry. Moving the cursor ends it.
    pub sidebar_free: HashSet<Focus>,
    pub popup_offset: usize,
    pub drag: Option<Drag>,
    pub anim: Option<MoveAnim>,
    /// Counter for placeholder ids of issues being created.
    temp_counter: u64,
    /// Sidebar entries (panel, label) an edit just moved issues into, and when.
    pub flash: Vec<(Focus, String)>,
    pub flash_start: Option<Instant>,
    /// Inline editor scroll position / visible height (set by the renderer).
    pub editor_scroll: usize,
    /// Wrap width of the multi-line input currently shown (set by the renderer).
    pub input_wrap: usize,
    pub editor_height: usize,
    /// Esc pressed once on a modified editor.
    editor_esc_armed: bool,
    /// Original text of the body being edited (to detect changes).
    editor_original: String,
    /// `,` was pressed; the next digit (or j/k + Enter) picks a group.
    pub group_prefix: bool,
    pub group_cursor: usize,
    pub seps: SeparatorFile,
    /// mtime of the separators file as last read/written by us
    seps_mtime: Option<std::time::SystemTime>,
    seps_checked: Instant,
    /// separator ids we have seen (to tell "deleted here" from "added elsewhere")
    known_sep_ids: HashSet<u64>,
    /// Saved filters/focus waiting for project data to be applied.
    restore: Option<UiState>,

    rt: tokio::runtime::Handle,
    pub backend: Arc<dyn Backend>,
    /// Set when the backend can't change anything (Jira for now): every edit is refused.
    pub read_only: Option<&'static str>,
    /// When the allowed writes of a read-only backend were sent (for its rate limit).
    write_times: Vec<Instant>,
    /// An edit waiting for "y" (rate limit, many issues): the question and the changes.
    pub confirm: Option<(String, Vec<Change>, bool)>,
    /// The user answered "y": the next `apply_group` doesn't ask again.
    confirmed: bool,
    /// The sync worker stopped after an error: later changes are not sent until the
    /// next reload (shared with the worker).
    pub sync_stopped: Arc<std::sync::atomic::AtomicBool>,
    /// Changes the stopped worker didn't send.
    not_sent: usize,
    /// Incremental refresh: still supported by the backend, running, last try, last
    /// success (start time of that request), last key check.
    poll_supported: bool,
    poll_running: bool,
    last_poll_try: Option<Instant>,
    last_poll_ok: Option<Instant>,
    last_keys: Option<Instant>,
    poll_failed: bool,
    /// Issues changed from outside, and when they arrived (rows flash).
    pub remote_flash: HashMap<String, Instant>,
    /// No connection to the tracker since then (cleared by the next success).
    pub offline_since: Option<Instant>,
    /// The tracker answered the last request with an error (e.g. an expired token).
    pub sync_error: bool,
    /// The milestone panel shows all milestones (the user moved onto "show N more…").
    ms_more: bool,
    /// The label panel shows all labels (the user moved onto "show N more…").
    pub labels_more: bool,
    /// The label filter, kept by value: the label list reorders itself (by count, the
    /// focused issue's labels), so a position would silently switch the filter.
    label_filter: Filt,
    /// Folded status sections (column names); None until the user folds one: then the
    /// default applies (muted and closed sections folded).
    folded: Option<HashSet<String>>,
    /// Collapsed sidebar panels: one title line, open only while focused.
    pub collapsed: HashSet<Focus>,
    /// List columns, people aliases, type icons (from the config file).
    pub display: crate::config::Display,
    msg_tx: UnboundedSender<Msg>,
    op_tx: UnboundedSender<RemoteOp>,
}

pub fn fuzzy(pattern: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let mut it = text.chars();
    pattern
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .all(|pc| it.any(|tc| tc == pc))
}

impl App {
    pub fn new(
        backend: Arc<dyn Backend>,
        display: crate::config::Display,
        rt: tokio::runtime::Handle,
        msg_tx: UnboundedSender<Msg>,
        op_tx: UnboundedSender<RemoteOp>,
    ) -> Self {
        let cache_key = backend.cache_key();
        let project = crate::cache::load(&cache_key);
        let seps = crate::cache::load_separators(&cache_key);
        let mut app = Self {
            name: backend.name(),
            project,
            loading: false,
            load_error: None,
            last_loaded: None,
            need_reload: false,
            focus: Focus::List,
            last_sidebar: Focus::Milestones,
            cursors: HashMap::new(),
            list_cursor: 0,
            list_height: 20,
            selected: HashSet::new(),
            search: String::new(),
            search_active: false,
            detail_scroll: 0,
            popup: None,
            help: false,
            message: None,
            pending: 0,
            undo: Vec::new(),
            comments: HashMap::new(),
            last_focus_id: None,
            focus_since: Instant::now(),
            quit: false,
            quit_armed: false,
            editor_for: None,
            input: None,
            compose_external: false,
            clipboard: None,
            hits: Hits::default(),
            list_offset: 0,
            list_free: None,
            sidebar_offsets: HashMap::new(),
            sidebar_free: HashSet::new(),
            popup_offset: 0,
            drag: None,
            anim: None,
            temp_counter: 0,
            flash: Vec::new(),
            flash_start: None,
            editor_scroll: 0,
            input_wrap: 60,
            editor_height: 20,
            editor_esc_armed: false,
            editor_original: String::new(),
            group_prefix: false,
            group_cursor: 0,
            seps,
            restore: crate::cache::load_state(&cache_key),
            seps_mtime: crate::cache::separators_mtime(&cache_key),
            cache_key,
            seps_checked: Instant::now(),
            known_sep_ids: HashSet::new(),
            rt,
            read_only: backend.read_only(),
            write_times: Vec::new(),
            confirm: None,
            confirmed: false,
            sync_stopped: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            not_sent: 0,
            poll_supported: true,
            poll_running: false,
            last_poll_try: None,
            last_poll_ok: None,
            last_keys: None,
            poll_failed: false,
            remote_flash: HashMap::new(),
            offline_since: None,
            sync_error: false,
            ms_more: false,
            labels_more: false,
            label_filter: Filt::Any,
            folded: None,
            collapsed: HashSet::new(),
            display,
            backend,
            msg_tx,
            op_tx,
        };
        app.known_sep_ids = app.seps.list.iter().map(|s| s.id).collect();
        if app.project.is_some() {
            if let Some(st) = app.restore.take() {
                app.apply_state(st);
            }
        }
        app
    }

    fn panel_name(f: Focus) -> &'static str {
        match f {
            Focus::Milestones => "milestones",
            Focus::Status => "status",
            Focus::State => "state",
            Focus::Type => "types",
            _ => "labels",
        }
    }

    fn apply_state(&mut self, st: UiState) {
        if let Some(f) = st.folded {
            self.folded = Some(f.into_iter().collect());
        }
        self.collapsed = SIDEBAR.iter().copied().filter(|&f| st.collapsed.iter().any(|n| n == Self::panel_name(f))).collect();
        for &f in &SIDEBAR {
            if let Some(label) = st.filters.get(Self::panel_name(f)) {
                if let Some(e) = self.entries_with(f, false).into_iter().find(|e| &e.label == label) {
                    if f == Focus::Labels {
                        self.label_filter = e.filter;
                    }
                }
                if let Some(i) = self.entries_with(f, false).iter().position(|e| &e.label == label) {
                    if f != Focus::Labels {
                        self.cursors.insert(f, i);
                    }
                }
            }
        }
        self.list_cursor = st
            .focused
            .and_then(|id| self.row_index(&RowKey::Item(id)))
            .unwrap_or(0);
        self.clamp_cursor();
    }

    /// Persist sidebar filters and the focused issue (called on quit).
    pub fn save_state(&self) {
        if self.project.is_none() {
            return;
        }
        let filters = SIDEBAR
            .iter()
            .filter_map(|&f| {
                let label = self.entries(f).get(self.cursor(f))?.label.clone();
                Some((Self::panel_name(f).to_string(), label))
            })
            .collect();
        let folded = self.folded.as_ref().map(|f| {
            let mut v: Vec<String> = f.iter().cloned().collect();
            v.sort();
            v
        });
        let collapsed = SIDEBAR.iter().filter(|f| self.collapsed.contains(f)).map(|&f| Self::panel_name(f).to_string()).collect();
        crate::cache::save_state(&self.cache_key, &UiState { filters, focused: self.focused_id(), folded, collapsed });
    }

    // ───────────────────────── messages / background ─────────────────────────

    pub fn info(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), false, Instant::now()));
    }
    pub fn error(&mut self, m: impl Into<String>) {
        self.message = Some((m.into(), true, Instant::now()));
    }

    pub fn reload(&mut self) {
        if self.loading {
            return;
        }
        self.loading = true;
        let (backend, tx) = (self.backend.clone(), self.msg_tx.clone());
        self.rt.spawn(async move {
            let r = backend.load().await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Loaded(r));
        });
    }

    fn send_op(&mut self, op: RemoteOp) {
        if let Some(why) = self.read_only {
            // Only the allowed writes pass (checked before the local change; a safety net).
            let allowed = match &op {
                RemoteOp::UpdateText { content_id, .. } => self.backend.check_write(content_id, "title").is_ok(),
                RemoteOp::SetVersions { content_id, .. } => self.backend.check_write(content_id, "milestone").is_ok(),
                RemoteOp::AddLabels { content_id, .. } | RemoteOp::RemoveLabels { content_id, .. } => {
                    self.backend.check_write(content_id, "labels").is_ok()
                }
                RemoteOp::AddComment { content_id, .. } => self.backend.check_write(content_id, "comments").is_ok(),
                RemoteOp::SetAssignee { content_id, .. } => self.backend.check_write(content_id, "assignee").is_ok(),
                RemoteOp::Transition { content_id, .. } => self.backend.check_write(content_id, "status").is_ok(),
                RemoteOp::CreateIssue { .. } => self.backend.check_write("", "create").is_ok(),
                RemoteOp::Move { item_id, .. } => {
                    // the allowlist holds content ids (Jira: the issue key)
                    let cid = self.project.as_ref().and_then(|p| p.items.iter().find(|i| &i.id == item_id)).and_then(|i| i.content_id.clone());
                    cid.is_some_and(|c| self.backend.check_write(&c, "rank").is_ok())
                }
                _ => false,
            };
            if !allowed {
                self.error(format!("{why}: change not sent, reloading"));
                self.need_reload = true;
                return;
            }
            self.write_times.push(Instant::now());
        }
        self.pending += 1;
        let _ = self.op_tx.send(op);
    }

    pub fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Loaded(Ok(mut p)) => {
                self.loading = false;
                self.load_error = None;
                self.note_success();
                if self.pending == 0 {
                    // fresh state from the tracker: the stopped queue may run again
                    self.sync_stopped.store(false, std::sync::atomic::Ordering::SeqCst);
                    self.not_sent = 0;
                }
                if self.pending > 0 {
                    // Local edits still in flight; fetch again once they're done.
                    self.need_reload = true;
                    return;
                }
                let focused = self.focused_id();
                let labels: Vec<(Focus, Option<String>)> = SIDEBAR
                    .iter()
                    .map(|&f| (f, self.entries(f).get(self.cursor(f)).map(|e| e.label.clone())))
                    .collect();
                let warnings = std::mem::take(&mut p.warnings);
                if !warnings.is_empty() {
                    self.error(warnings.join(" · "));
                }
                crate::cache::save(&self.cache_key, &p);
                // rows that differ from what was shown (changed from outside, or new)
                if let Some(old) = &self.project {
                    let before: HashMap<&str, &Item> = old.items.iter().map(|i| (i.id.as_str(), i)).collect();
                    let now = Instant::now();
                    for it in &p.items {
                        if before.get(it.id.as_str()).is_none_or(|b| visibly_different(b, it)) && !old.items.is_empty() {
                            self.remote_flash.insert(it.id.clone(), now);
                        }
                    }
                }
                self.last_poll_ok = None; // a full load is the newest state
                self.last_keys = None;
                self.project = Some(p);
                if let Some(st) = self.restore.take() {
                    self.apply_state(st);
                    self.comments.clear();
                    self.last_loaded = Some(Instant::now());
                    return;
                }
                // a label filter that no longer exists falls back to "All"
                if let Filt::Is(t) = &self.label_filter {
                    if !self.project.as_ref().unwrap().labels().iter().any(|l| &l.name == t) {
                        self.label_filter = Filt::Any;
                    }
                }
                for (f, label) in labels {
                    if f == Focus::Labels {
                        continue;
                    }
                    let entries = self.entries(f);
                    let idx = label
                        .and_then(|l| entries.iter().position(|e| e.label == l))
                        .unwrap_or(0);
                    self.cursors.insert(f, idx);
                }
                if let Some(id) = focused {
                    if let Some(pos) = self.row_index(&RowKey::Item(id)) {
                        self.list_cursor = pos;
                    }
                }
                self.comments.clear();
                self.last_loaded = Some(Instant::now());
                self.clamp_cursor();
            }
            Msg::Loaded(Err(e)) => {
                self.loading = false;
                self.last_loaded = Some(Instant::now());
                self.load_error = Some(e.clone());
                self.note_failure(&e);
                self.error(format!("Load failed: {e}"));
            }
            Msg::Comments(id, r) => {
                let st = match r {
                    Ok(c) => CommentState::Loaded(c),
                    Err(e) => CommentState::Failed(e),
                };
                self.comments.insert(id, st);
            }
            Msg::MilestoneCreated(repo, r) => match r {
                Ok(m) => {
                    let title = m.title.clone();
                    if let Some(r) = self.project.as_mut().and_then(|p| p.repos.iter_mut().find(|r| r.name == repo)) {
                        r.milestones.push(m);
                    }
                    if let Some(i) = self.entries(Focus::Milestones).iter().position(|e| e.label == title) {
                        self.cursors.insert(Focus::Milestones, i);
                        self.list_cursor = 0;
                    }
                    self.info(format!("Created milestone {title}"));
                }
                Err(e) => self.error(format!("Creating milestone failed: {e}")),
            },
            Msg::Created(temp, Ok(c)) => {
                self.rename_item(&temp, &c.item_id, Some(&c.content_id));
                let mut intended = None;
                if let Some(it) = self.project.as_mut().and_then(|p| p.items.iter_mut().find(|i| i.id == c.item_id)) {
                    intended = it.status.clone();
                    it.number = Some(c.number);
                    it.url = Some(c.url.clone());
                    it.key = c.key.clone();
                    // the tracker's version of it (status, rank, …), in the same place
                    if let Some(real) = &c.item {
                        *it = real.clone();
                    }
                }
                let name = c.key.clone().unwrap_or_else(|| format!("#{}", c.number));
                let landed = c.item.as_ref().and_then(|i| i.status.clone());
                self.info(match (&landed, &intended) {
                    (Some(l), Some(i)) if l != i => {
                        if self.backend.check_write(&c.content_id, "status").is_err() {
                            format!("Created {name} in {l}, the tracker's starting status (\"status\" on the write allowlist moves new issues into their section)")
                        } else {
                            format!("Created {name} in {l}")
                        }
                    }
                    _ => format!("Created {name}"),
                });
                self.clamp_cursor();
            }
            Msg::Created(_, Err(_)) => {} // reported by OpDone (→ reload removes the placeholder)
            Msg::Polled(r, started) => {
                self.poll_running = false;
                match r {
                    Ok(None) => self.poll_supported = false,
                    Ok(Some(d)) => {
                        let keys = d.keys.is_some();
                        if self.merge_delta(d) {
                            self.last_poll_ok = Some(started);
                            if keys {
                                self.last_keys = Some(started);
                            }
                        }
                        self.poll_failed = false;
                        self.note_success();
                    }
                    Err(e) => {
                        if !self.poll_failed {
                            self.error(format!("Refresh failed: {e}"));
                        }
                        self.poll_failed = true;
                        self.note_failure(&e);
                    }
                }
            }
            Msg::OpDone(r) => {
                self.pending = self.pending.saturating_sub(1);
                match r {
                    Err(e) if e == crate::backend::NOT_SENT => {
                        self.not_sent += 1;
                        self.error(format!("Sync stopped after an error: {} later change(s) not sent — reloading", self.not_sent));
                    }
                    Err(e) => {
                        self.error(format!("Sync failed: {e} — reloading"));
                        self.need_reload = true;
                        self.note_failure(&e);
                    }
                    Ok(()) => {}
                }
            }
        }
    }

    /// Does the tracker have the live refresh (Jira)?
    pub fn poll_supported(&self) -> bool {
        self.poll_supported
    }

    /// Frame of the refresh spinner while a refresh runs (shown at least `SPIN_MIN`, so
    /// a quick one is visible), else None.
    pub fn refresh_spin(&self) -> Option<usize> {
        let t = self.last_poll_try?.elapsed();
        (self.poll_running || t < SPIN_MIN).then(|| (t.as_millis() / 80) as usize)
    }

    pub fn animating(&self) -> bool {
        self.refresh_spin().is_some() || self.anim.as_ref().is_some_and(|a| a.start.elapsed() < ANIM_DURATION + LAND_FADE)
            || self.flash_t().is_some()
            || self.remote_flash.values().any(|t| t.elapsed() < REMOTE_FLASH)
    }

    /// Progress 0..1 of a row's "changed from outside" flash, if it is running.
    pub fn remote_flash_t(&self, id: &str) -> Option<f32> {
        let t = self.remote_flash.get(id)?.elapsed().as_secs_f32() / REMOTE_FLASH.as_secs_f32();
        (t < 1.0).then_some(t)
    }

    /// A request to the tracker failed: offline (no connection) or an error answer.
    fn note_failure(&mut self, e: &str) {
        if is_offline_error(e) {
            self.offline_since.get_or_insert_with(Instant::now);
            self.sync_error = false;
        } else {
            self.sync_error = true;
        }
    }

    /// A request to the tracker worked: online, no error.
    fn note_success(&mut self) {
        if self.offline_since.take().is_some() {
            self.info("Back online");
        }
        self.sync_error = false;
    }

    /// Start the incremental refresh when it is due (not while loading or sending).
    fn maybe_poll(&mut self) {
        if !self.poll_supported || self.poll_running || self.loading || self.pending > 0 || self.project.is_none() {
            return;
        }
        if self.last_poll_try.is_some_and(|t| t.elapsed() < POLL_EVERY) {
            return;
        }
        let Some(since) = self.last_poll_ok.or(self.last_loaded) else { return };
        if since.elapsed() < POLL_EVERY {
            return;
        }
        // Paused for long (sleep, no network): a full reload is simpler and safe.
        if since.elapsed() > Duration::from_secs(600) {
            self.need_reload = true;
            return;
        }
        // the window: since the last success, rounded up, plus a minute of margin
        let minutes = (since.elapsed().as_secs() / 60) as u32 + 2;
        let keys = self.last_keys.or(self.last_loaded).is_none_or(|t| t.elapsed() >= KEYS_EVERY);
        self.poll_running = true;
        let started = Instant::now();
        self.last_poll_try = Some(started);
        let (backend, tx) = (self.backend.clone(), self.msg_tx.clone());
        self.rt.spawn(async move {
            let r = backend.poll(minutes, keys).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Polled(r, started));
        });
    }

    /// Merge an incremental refresh: changed issues are replaced in place (their position
    /// stays), the cursor stays on its issue, changed rows flash. New or vanished issues,
    /// or too many changes, lead to a full reload (the rank position is unknown).
    fn merge_delta(&mut self, d: crate::backend::Delta) -> bool {
        if self.pending > 0 || self.loading {
            return false; // own changes in flight: try again with the next refresh
        }
        let focused = self.focused_id();
        let Some(p) = self.project.as_mut() else { return false };
        if d.too_many {
            self.need_reload = true;
        }
        let mut merged = Vec::new();
        for it in d.changed {
            match p.items.iter().position(|x| x.id == it.id) {
                None => self.need_reload = true, // new in scope
                Some(i) if p.items[i].updated_at == it.updated_at => {}
                Some(i) => {
                    if visibly_different(&p.items[i], &it) {
                        self.remote_flash.insert(it.id.clone(), Instant::now());
                    }
                    self.comments.remove(&it.id); // reloaded when looked at
                    p.items[i] = it.clone();
                    merged.push(it);
                }
            }
        }
        // Moves: all rank values are fresh, so the list is sorted by them (the list is in
        // rank order). Changed issues that got another neighbour above flash; own moves
        // are already in place.
        if let Some(ranks) = d.ranks {
            let rank: HashMap<String, String> = ranks.into_iter().collect();
            let above = |p: &Project| -> HashMap<String, Option<String>> {
                p.items.iter().enumerate().map(|(k, it)| (it.id.clone(), k.checked_sub(1).map(|j| p.items[j].id.clone()))).collect()
            };
            let was = above(p);
            for it in p.items.iter_mut() {
                if let Some(r) = rank.get(&it.id) {
                    it.rank = Some(r.clone());
                }
            }
            p.items.sort_by(|a, b| (a.rank.is_none(), &a.rank).cmp(&(b.rank.is_none(), &b.rank)));
            let now = above(p);
            for it in &merged {
                if was.get(&it.id) != now.get(&it.id) {
                    self.remote_flash.insert(it.id.clone(), Instant::now());
                }
            }
        }
        if let Some(keys) = d.keys {
            let remote: HashSet<&str> = keys.iter().map(String::as_str).collect();
            let local: HashSet<&str> = p.items.iter().map(|i| i.id.as_str()).collect();
            if remote != local {
                self.need_reload = true;
            }
        }
        self.backend.merged(&merged);
        if !merged.is_empty() {
            if let Some(i) = focused.and_then(|id| self.row_index(&RowKey::Item(id))) {
                self.list_cursor = i;
            }
            self.clamp_cursor();
        }
        true
    }

    /// Progress 0..1 of the sidebar flash, if one is running.
    pub fn flash_t(&self) -> Option<f32> {
        let t = self.flash_start?.elapsed().as_secs_f32() / FLASH_DURATION.as_secs_f32();
        (t < 1.0).then_some(t)
    }

    /// Sidebar entries (excluding "All"-style ones) that match the given items.
    fn matched_entries(&self, ids: &[String]) -> HashSet<(Focus, String)> {
        let mut out = HashSet::new();
        let Some(p) = &self.project else { return out };
        for id in ids {
            let Some(it) = p.items.iter().find(|i| &i.id == id) else { continue };
            for f in SIDEBAR {
                for e in self.entries(f) {
                    if e.filter != Filt::Any && Self::panel_match(f, &e.filter, it) {
                        out.insert((f, e.label.clone()));
                    }
                }
            }
        }
        out
    }

    /// Reaching "show N more…" opens the full milestone list; leaving the panel closes it.
    fn update_more(&mut self) {
        if self.focus != Focus::Labels {
            self.labels_more = false;
        }
        if self.focus != Focus::Milestones {
            self.ms_more = false;
        } else if self.entries(Focus::Milestones).get(self.cursor(Focus::Milestones)).is_some_and(|e| e.more) {
            self.ms_more = true;
        }
    }

    pub fn tick(&mut self) {
        self.update_more();
        self.maybe_poll();
        self.remote_flash.retain(|_, t| t.elapsed() < REMOTE_FLASH);
        if self.anim.is_some() && !self.animating() {
            self.anim = None;
        }
        self.sync_seps_from_disk();
        // Lazily load comments for the focused item once the cursor rests on it.
        let fid = self.focused_id();
        if fid != self.last_focus_id {
            self.last_focus_id = fid;
            self.focus_since = Instant::now();
            self.detail_scroll = 0;
        } else if let Some(id) = fid {
            if self.focus_since.elapsed() > Duration::from_millis(250) && !self.comments.contains_key(&id) {
                let cid = self
                    .project
                    .as_ref()
                    .and_then(|p| p.items.iter().find(|i| i.id == id))
                    .filter(|i| i.comment_count > 0)
                    .and_then(|i| i.content_id.clone());
                if let Some(cid) = cid {
                    self.comments.insert(id.clone(), CommentState::Loading);
                    let (backend, tx) = (self.backend.clone(), self.msg_tx.clone());
                    self.rt.spawn(async move {
                        let r = backend.comments(&cid).await.map_err(|e| format!("{e:#}"));
                        let _ = tx.send(Msg::Comments(id, r));
                    });
                }
            }
        }
        if self.pending == 0 && !self.loading {
            let stale = self
                .last_loaded
                .map_or(true, |t| t.elapsed() > Duration::from_secs(300));
            if self.need_reload || stale {
                self.need_reload = false;
                self.reload();
            }
        }
        if let Some((_, err, t)) = &self.message {
            if t.elapsed() > Duration::from_secs(if *err { 6 } else { 3 }) {
                self.message = None;
            }
        }
    }

    // ───────────────────────── filtering ─────────────────────────

    pub fn cursor(&self, f: Focus) -> usize {
        if f == Focus::Labels {
            return self.entries(f).iter().position(|e| !e.more && e.filter == self.label_filter).unwrap_or(0);
        }
        *self.cursors.get(&f).unwrap_or(&0)
    }

    /// Move a panel's cursor. Labels: the entry's filter is remembered; "show N more…"
    /// opens the full list (alphabetical) and keeps the filter.
    pub fn set_cursor(&mut self, f: Focus, i: usize) {
        self.sidebar_free.remove(&f);
        if f != Focus::Labels {
            self.cursors.insert(f, i);
            return;
        }
        let entries = self.entries(f);
        if entries.get(i).is_some_and(|e| e.more) {
            // the whole list opens (alphabetical); the filter stays as it is
            self.labels_more = true;
            return;
        }
        if let Some(e) = entries.get(i.min(entries.len().saturating_sub(1))) {
            self.label_filter = e.filter.clone();
        }
    }

    /// The issues the sidebar describes: the selected ones, else those of the
    /// separator group under the cursor, else the focused issue.
    pub fn described_items(&self) -> Vec<&Item> {
        let Some(p) = &self.project else { return vec![] };
        if !self.selected.is_empty() {
            return p.items.iter().filter(|i| self.selected.contains(&i.id)).collect();
        }
        match self.focused_sep() {
            Some(_) => {
                let ids = self.group_ids_at_cursor();
                p.items.iter().filter(|i| ids.contains(&i.id)).collect()
            }
            None => self.focused().into_iter().collect(),
        }
    }

    pub fn entries(&self, f: Focus) -> Vec<Entry> {
        self.entries_with(f, true)
    }

    /// Entries of a sidebar panel; `shorten`: the milestone list may end in "show N more…".
    fn entries_with(&self, f: Focus, shorten: bool) -> Vec<Entry> {
        let ic = theme::icons();
        let Some(p) = &self.project else { return vec![] };
        let e = |label: &str, filter: Filt, color: Color, icon: &'static str| Entry {
            label: label.to_string(),
            filter,
            color,
            icon,
            dim: false,
            more: false,
        };
        match f {
            Focus::Milestones => {
                let mut v = vec![
                    e("All", Filt::Any, theme::TEXT, ic.all),
                    e(self.no_milestone_label(), Filt::Missing, theme::PEACH, ic.inbox),
                ];
                // latest first
                let ms: Vec<(String, bool)> = p.milestones().into_iter().rev().collect();
                // Shortened unless the user opened the rest, or a hidden one is the filter.
                let fixed = v.len();
                let expanded = !shorten
                    || (self.ms_more && self.focus == Focus::Milestones)
                    || self.cursor(Focus::Milestones) >= fixed + MILESTONES_SHOWN;
                let shown = if expanded { ms.len() } else { ms.len().min(MILESTONES_SHOWN) };
                for (t, open) in &ms[..shown] {
                    v.push(Entry {
                        dim: !open,
                        ..e(t, Filt::Is(t.clone()), theme::BLUE, ic.milestone)
                    });
                }
                if shown < ms.len() {
                    v.push(Entry {
                        dim: true,
                        more: true,
                        ..e(&format!("show {} more…", ms.len() - shown), Filt::Any, theme::OVERLAY0, ic.all)
                    });
                }
                v
            }
            Focus::Status => {
                let mut v = vec![e("All", Filt::Any, theme::TEXT, ic.all)];
                if !p.columns.is_empty() {
                    for c in &p.columns {
                        v.push(Entry {
                            dim: c.role == Role::Closed,
                            ..e(&c.name, Filt::Is(c.name.clone()), theme::role_color(c.role), "●")
                        });
                    }
                    return v;
                }
                if let Some(sf) = &p.status_field {
                    for n in sf.names() {
                        v.push(e(&n, Filt::Is(n.clone()), theme::status_color(Some(&n)), "●"));
                    }
                }
                v.push(e("No status", Filt::Missing, theme::OVERLAY0, "○"));
                v
            }
            Focus::State => {
                let mut v = vec![
                    e("Open", Filt::Is("open".into()), theme::GREEN, ic.open),
                    e("Closed", Filt::Is("closed".into()), theme::MAUVE, ic.closed),
                    e("All", Filt::Any, theme::TEXT, ic.all),
                ];
                // Jira: resolution vs. status is too inconsistent to be useful
                if !p.jira {
                    v.push(e("Mismatch", Filt::Is("mismatch".into()), theme::PEACH, ic.warn));
                }
                v
            }
            Focus::Labels => {
                let mut v = vec![
                    e("All", Filt::Any, theme::TEXT, ic.all),
                    e("No labels", Filt::Missing, theme::OVERLAY0, ic.tag),
                ];
                // most frequent in the current list first (other filters and search apply)
                let filters = self.active_filters();
                let mut count: HashMap<&str, usize> = HashMap::new();
                for it in p.items.iter().filter(|it| self.matches(it, Some(Focus::Labels), &filters)) {
                    for l in &it.labels {
                        *count.entry(l.name.as_str()).or_default() += 1;
                    }
                }
                let mut labels = p.labels();
                labels.sort_by_key(|l| std::cmp::Reverse(count.get(l.name.as_str()).copied().unwrap_or(0)));
                // Shortened: the most frequent, the focused / selected issues' labels and
                // the active filter.
                let expanded = !shorten || (self.labels_more && self.focus == Focus::Labels);
                // the whole list (opened with "show N more…"): alphabetical, to find a label
                if self.labels_more && self.focus == Focus::Labels {
                    labels.sort_by(|a, b| crate::model::natural_cmp(&a.name.to_lowercase(), &b.name.to_lowercase()));
                }
                let keep: HashSet<String> = if expanded {
                    HashSet::new()
                } else {
                    let mut k: HashSet<String> = self
                        .described_items()
                        .into_iter()
                        .chain(self.focused())
                        .flat_map(|it| it.labels.iter().map(|l| l.name.clone()))
                        .collect();
                    if let Filt::Is(t) = &self.label_filter {
                        k.insert(t.clone());
                    }
                    k
                };
                // hidden: (used by some issue, used by none: e.g. a repository's defaults)
                let (mut hidden, mut unused) = (0, 0);
                for (k, l) in labels.iter().enumerate() {
                    let used = count.get(l.name.as_str()).is_some_and(|&n| n > 0);
                    if expanded || (k < LABELS_SHOWN && used) || keep.contains(&l.name) {
                        v.push(e(&l.name, Filt::Is(l.name.clone()), theme::label_color(&l.color), ic.tag));
                    } else if used {
                        hidden += 1;
                    } else {
                        unused += 1;
                    }
                }
                let more = match (hidden, unused) {
                    (0, 0) => None,
                    (h, 0) => Some(format!("show {h} more…")),
                    (0, u) => Some(format!("show {u} unused…")),
                    (h, u) => Some(format!("show {h} more, {u} unused…")),
                };
                if let Some(more) = more {
                    v.push(Entry { dim: true, more: true, ..e(&more, Filt::Any, theme::OVERLAY0, ic.all) });
                }
                v
            }
            Focus::Type => {
                let mut v = vec![e("All", Filt::Any, theme::TEXT, ic.all)];
                for t in &p.issue_types {
                    v.push(e(&t.name, Filt::Is(t.name.clone()), theme::type_color(&t.color), ic.tag));
                }
                v.push(e("No type", Filt::Missing, theme::OVERLAY0, ic.tag));
                v
            }
            _ => vec![],
        }
    }

    pub fn filter_of(&self, f: Focus) -> Filt {
        if f == Focus::Labels {
            return self.label_filter.clone();
        }
        self.entries(f)
            .get(self.cursor(f))
            .map(|e| e.filter.clone())
            .unwrap_or(Filt::Any)
    }

    pub fn panel_match(f: Focus, filt: &Filt, it: &Item) -> bool {
        match (f, filt) {
            (_, Filt::Any) => true,
            (Focus::Milestones, Filt::Missing) => it.milestone.is_none(),
            (Focus::Milestones, Filt::Is(t)) => it.milestone.as_deref() == Some(t),
            (Focus::Status, Filt::Missing) => it.status.is_none(),
            (Focus::Status, Filt::Is(t)) => it.status.as_deref() == Some(t),
            (Focus::Labels, Filt::Missing) => it.labels.is_empty(),
            (Focus::Labels, Filt::Is(t)) => it.labels.iter().any(|l| &l.name == t),
            // PRs and drafts have no type: not "untyped"
            (Focus::Type, Filt::Missing) => it.issue_type.is_none() && it.kind == Kind::Issue,
            (Focus::Type, Filt::Is(t)) => it.issue_type.as_deref() == Some(t),
            (Focus::State, Filt::Is(t)) => match t.as_str() {
                "open" => !it.closed,
                "closed" => it.closed,
                _ => is_mismatch(it),
            },
            _ => true,
        }
    }

    fn search_match(&self, it: &Item) -> bool {
        if self.search.trim().is_empty() {
            return true;
        }
        let hay = format!(
            "#{} {} {} {} {} {} {}",
            it.number.unwrap_or(0),
            it.key.as_deref().unwrap_or(""),
            it.title,
            it.body,
            it.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(" "),
            it.assignees.join(" "),
            it.author.clone().unwrap_or_default()
        )
        .to_lowercase();
        self.search
            .to_lowercase()
            .split_whitespace()
            .all(|t| hay.contains(t))
    }

    /// Does the item pass all filters, except the one of panel `skip`?
    pub fn matches(&self, it: &Item, skip: Option<Focus>, filters: &[(Focus, Filt)]) -> bool {
        filters
            .iter()
            .filter(|(f, _)| Some(*f) != skip)
            .all(|(f, filt)| Self::panel_match(*f, filt, it))
            && self.search_match(it)
    }

    /// (closed, total) issues in a milestone entry, regardless of other filters
    /// (like GitHub's milestone progress).
    /// The milestone panel's entry for issues without one.
    pub fn no_milestone_label(&self) -> &'static str {
        if self.is_jira() { "No version" } else { "No milestone" }
    }

    pub fn is_jira(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.jira)
    }

    pub fn active_filters(&self) -> Vec<(Focus, Filt)> {
        SIDEBAR.iter().map(|&f| (f, self.filter_of(f))).collect()
    }

    pub fn visible(&self) -> Vec<usize> {
        let Some(p) = &self.project else { return vec![] };
        let filters = self.active_filters();
        (0..p.items.len())
            .filter(|&i| self.matches(&p.items[i], None, &filters))
            .collect()
    }

    /// Count per sidebar entry (respecting the other panels' filters).
    pub fn counts(&self, f: Focus, entries: &[Entry]) -> Vec<usize> {
        let Some(p) = &self.project else { return vec![0; entries.len()] };
        let filters = self.active_filters();
        let base: Vec<&Item> = p
            .items
            .iter()
            .filter(|it| self.matches(it, Some(f), &filters))
            .collect();
        entries
            .iter()
            .map(|e| base.iter().filter(|it| Self::panel_match(f, &e.filter, it)).count())
            .collect()
    }

    pub fn item(&self, idx: usize) -> &Item {
        &self.project.as_ref().unwrap().items[idx]
    }

    /// List rows: visible items with separators interleaved.
    pub fn rows(&self) -> Vec<RowRef> {
        self.rows_for(&self.active_filters(), &[])
    }

    /// Rows (issues + separators) for the given filters, leaving out `exclude`d items.
    /// A reorder that would move an issue into another status section: why it is refused.
    fn crosses_section(&self, rows: &[RowRef], moved: &HashSet<String>) -> Option<String> {
        let p = self.project.as_ref()?;
        let mut section: Option<usize> = None;
        for r in rows {
            match *r {
                RowRef::Section(c, _) => section = Some(c),
                RowRef::Item(i) if moved.contains(&p.items[i].id) => {
                    let own = p.items[i].status.as_deref().and_then(|s| p.columns.iter().position(|c| c.name == s));
                    if section.is_some() && own.is_some() && own != section {
                        return Some("That would move the issue into another status: change the status instead".into());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Is the list split into status sections? With board columns and Status "All".
    pub fn sections_active(&self, filters: &[(Focus, Filt)]) -> bool {
        self.project.as_ref().is_some_and(|p| !p.columns.is_empty())
            && filters.iter().any(|(f, x)| *f == Focus::Status && *x == Filt::Any)
    }

    /// Is a status section folded? Never while searching: matches must stay visible.
    pub fn is_folded(&self, column: &Column) -> bool {
        if !self.search.trim().is_empty() {
            return false;
        }
        match &self.folded {
            Some(f) => f.contains(&column.name),
            None => matches!(column.role, Role::Muted | Role::Closed),
        }
    }

    fn toggle_section(&mut self, c: usize) {
        let Some(col) = self.project.as_ref().and_then(|p| p.columns.get(c)).cloned() else { return };
        if !self.search.trim().is_empty() {
            return self.info("Sections stay open while searching");
        }
        let mut f: HashSet<String> = match &self.folded {
            Some(f) => f.clone(),
            None => self.project.as_ref().unwrap().columns.iter().filter(|c| self.is_folded(c)).map(|c| c.name.clone()).collect(),
        };
        if !f.remove(&col.name) {
            f.insert(col.name.clone());
        }
        self.folded = Some(f);
        if let Some(i) = self.row_index(&RowKey::Section(c)) {
            self.list_cursor = i;
        }
        self.clamp_cursor();
    }

    pub fn rows_for(&self, filters: &[(Focus, Filt)], exclude: &[String]) -> Vec<RowRef> {
        let Some(p) = &self.project else { return vec![] };
        let vis: Vec<usize> = (0..p.items.len())
            .filter(|&i| self.matches(&p.items[i], None, filters) && !exclude.contains(&p.items[i].id))
            .collect();
        if self.sections_active(filters) {
            return self.section_rows(p, &vis);
        }
        let mut out = Vec::with_capacity(vis.len() + self.seps.list.len());
        let mut seen = HashSet::new();
        for &i in &vis {
            let id = &p.items[i].id;
            if !seen.insert(id.as_str()) {
                continue; // never show an item (and its separators) twice
            }
            for s in &self.seps.list {
                if s.before.as_deref() == Some(id.as_str()) {
                    out.push(RowRef::Sep(s.id));
                }
            }
            out.push(RowRef::Item(i));
        }
        for s in &self.seps.list {
            if s.before.is_none() {
                out.push(RowRef::Sep(s.id));
            }
        }
        out
    }

    /// Rows split into one section per board column (in `columns` order). Each section
    /// keeps the rank order; separators show inside the section of the issue they are
    /// attached to. Folded sections show only their header.
    fn section_rows(&self, p: &Project, vis: &[usize]) -> Vec<RowRef> {
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); p.columns.len() + 1];
        let mut seen = HashSet::new();
        for &i in vis {
            if !seen.insert(p.items[i].id.as_str()) {
                continue;
            }
            let c = p.items[i].status.as_deref().and_then(|s| p.columns.iter().position(|c| c.name == s));
            buckets[c.unwrap_or(p.columns.len())].push(i);
        }
        let mut out = Vec::new();
        for (c, items) in buckets.iter().enumerate() {
            if items.is_empty() {
                continue;
            }
            // issues without a known column: at the end, without a header
            if let Some(col) = p.columns.get(c) {
                out.push(RowRef::Section(c, items.len()));
                if self.is_folded(col) {
                    continue;
                }
            }
            for &i in items {
                let id = p.items[i].id.as_str();
                for s in &self.seps.list {
                    if s.before.as_deref() == Some(id) {
                        out.push(RowRef::Sep(s.id));
                    }
                }
                out.push(RowRef::Item(i));
            }
        }
        for s in &self.seps.list {
            if s.before.is_none() {
                out.push(RowRef::Sep(s.id));
            }
        }
        out
    }

    fn key(&self, r: RowRef) -> RowKey {
        match r {
            RowRef::Item(i) | RowRef::Extra(i) => RowKey::Item(self.item(i).id.clone()),
            RowRef::Sep(s) => RowKey::Sep(s),
            RowRef::Divider => RowKey::Sep(u64::MAX), // never stored; just a stable key
            RowRef::Section(c, _) => RowKey::Section(c),
        }
    }

    /// Issues of the group whose separator is under the cursor (empty otherwise).
    pub fn group_ids_at_cursor(&self) -> Vec<String> {
        if self.focused_sep().is_none() {
            return vec![];
        }
        self.rows()
            .iter()
            .skip(self.list_cursor + 1)
            .map_while(|&r| if let RowRef::Item(i) = r { Some(self.item(i).id.clone()) } else { None })
            .collect()
    }

    /// `n` (or `a`): ask for the title of a new issue (inserted below the cursor).
    fn open_new_issue(&mut self) {
        if self.project.as_ref().is_none_or(|p| p.repos.is_empty()) {
            return self.error("No repository known yet — wait for the project to load");
        }
        let where_ = match self.focused_sep().and_then(|s| self.sep(s)) {
            Some(s) if !s.name.is_empty() => format!(" (top of \"{}\")", s.name),
            Some(_) => " (top of this group)".into(),
            None => String::new(),
        };
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false,
            kind: InputKind::NewIssue,
            item_id: String::new(),
            title: format!("New issue{where_}"),
            input: TextInput::new(""),
        });
    }

    /// Insert a placeholder issue below the cursor (or at the top of the group when
    /// on a separator) with milestone / status / label from the active filters, and
    /// queue its creation on GitHub.
    fn create_issue(&mut self, title: &str, body: &str) {
        if title.is_empty() {
            return;
        }
        let rows = self.rows();
        let cur = self.list_cursor.min(rows.len().saturating_sub(1));
        let Some(p) = self.project.as_ref() else { return };
        let id_at = |r: &RowRef| if let RowRef::Item(i) = r { Some(p.items[*i].id.clone()) } else { None };
        // position: after which project item (global order), and separator to re-anchor
        let (after, reanchor): (Option<String>, Option<u64>) = match rows.get(cur) {
            Some(RowRef::Item(i)) | Some(RowRef::Extra(i)) => (Some(p.items[*i].id.clone()), None),
            Some(RowRef::Divider) | Some(RowRef::Section(..)) => (p.items.last().map(|i| i.id.clone()), None),
            Some(RowRef::Sep(sid)) => {
                let anchor = self.sep(*sid).and_then(|s| s.before.clone());
                let after = match &anchor {
                    Some(x) => p.index_of(x).and_then(|k| k.checked_sub(1)).map(|k| p.items[k].id.clone()),
                    None => rows.iter().rev().find_map(id_at).or_else(|| p.items.last().map(|i| i.id.clone())),
                };
                (after, Some(*sid))
            }
            None => (p.items.last().map(|i| i.id.clone()), None),
        };
        // repo: that of the nearest issue, else the first
        // (an empty project has no rows at all)
        let repo_name = rows[..(cur + 1).min(rows.len())]
            .iter()
            .rev()
            .chain(rows.iter())
            .find_map(|r| if let RowRef::Item(i) = r { p.items[*i].repo.clone() } else { None })
            .or_else(|| p.repos.first().map(|r| r.name.clone()));
        let Some(repo) = p.repo(repo_name.as_deref()) else { return self.error("No repository for the new issue") };
        let milestone = match self.filter_of(Focus::Milestones) {
            Filt::Is(m) => Some(m),
            _ => None,
        };
        let milestone_id = milestone.as_ref().and_then(|m| repo.milestones.iter().find(|x| &x.title == m)).map(|m| m.id.clone());
        let issue_type = match self.filter_of(Focus::Type) {
            Filt::Is(t) => p.issue_types.iter().find(|x| x.name == t),
            _ => None,
        };
        let labels: Vec<&LabelDef> = match self.filter_of(Focus::Labels) {
            Filt::Is(l) => repo.labels.iter().filter(|x| x.name == l).collect(),
            _ => vec![],
        };
        let status_name = match self.filter_of(Focus::Status) {
            Filt::Is(s) => Some(s),
            Filt::Missing => None, // "No status" view: keep it visible there
            Filt::Any => Some("Todo".to_string()),
        };
        let status = status_name.as_ref().and_then(|s| {
            let f = p.status_field.as_ref()?;
            Some((f.id.clone(), f.option_id(s)?, s.clone()))
        });
        // the section the issue is created in: the status section around the cursor
        // (its header above), else the status of the issue it goes after
        let section = rows[..(cur + 1).min(rows.len())]
            .iter()
            .rev()
            .find_map(|r| match r {
                RowRef::Section(c, _) => p.columns.get(*c).map(|c| c.name.clone()),
                _ => None,
            })
            .or_else(|| after.as_ref().and_then(|a| p.items.iter().find(|i| &i.id == a)).and_then(|i| i.status.clone()));
        self.temp_counter += 1;
        let (temp_item, temp_content) = (format!("tmp:item:{}", self.temp_counter), format!("tmp:content:{}", self.temp_counter));
        let item = Item {
            id: temp_item.clone(),
            content_id: Some(temp_content.clone()),
            kind: Kind::Issue,
            number: None,
            title: title.to_string(),
            body: body.to_string(),
            url: None,
            repo: Some(repo.name.clone()),
            closed: false,
            state_reason: None,
            milestone: milestone_id.as_ref().and(milestone.clone()),
            issue_type: issue_type.map(|t| t.name.clone()),
            labels: labels.iter().map(|l| Label { name: l.name.clone(), color: l.color.clone() }).collect(),
            assignees: vec![],
            author: Some(p.viewer.clone()).filter(|v| !v.is_empty()),
            // without a status field (Jira) the status follows later (a transition)
            status: status.as_ref().map(|s| s.2.clone()).or_else(|| p.status_field.is_none().then(|| section.clone()).flatten()),
            size: None,
            parent: None,
            sub_issues: None,
            comment_count: 0,
            updated_at: String::new(),
            created_at: String::new(),
            key: None,
            priority: None,
            versions: Vec::new(),
            status_name: None,
            rank: None,
        };
        let op = RemoteOp::CreateIssue {
            temp_item: temp_item.clone(),
            temp_content,
            repo_id: repo.id.clone(),
            title: title.to_string(),
            body: body.to_string(),
            milestone_id,
            issue_type_id: issue_type.map(|t| t.id.clone()),
            label_ids: labels.iter().map(|l| l.id.clone()).collect(),
            project_id: p.id.clone(),
            status: status.map(|s| (s.0, s.1)),
            after_id: after.clone(),
            section,
        };
        let p = self.project.as_mut().unwrap();
        let pos = after.as_ref().and_then(|a| p.index_of(a)).map_or(0, |k| k + 1);
        p.items.insert(pos, item);
        if let Some(sid) = reanchor {
            if let Some(s) = self.seps.list.iter_mut().find(|s| s.id == sid) {
                s.before = Some(temp_item.clone());
            }
            self.save_seps();
        }
        self.send_op(op);
        if let Some(k) = self.row_index(&RowKey::Item(temp_item)) {
            self.list_cursor = k;
        }
        self.info("Creating issue… (e to add a description)");
    }

    /// What the new-issue box creates: Ok((title, description) per issue) = a title
    /// starting with `- ` is a list: each item line is an issue, the indented lines under
    /// it its description (markdown, indentation kept relative). Err((title, body)) =
    /// one issue.
    pub fn new_issue_plan(title: &str, body: &str) -> Result<Vec<(String, String)>, (String, String)> {
        fn bullet(l: &str) -> Option<&str> {
            l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")).or_else(|| (l == "-" || l == "*").then_some("")).map(str::trim)
        }
        if is_issue_list(title) {
            let desc = issue_list_desc_lines(title);
            let mut items: Vec<(String, Vec<&str>)> = Vec::new();
            for (l, &is_desc) in title.lines().zip(&desc) {
                match items.last_mut() {
                    Some(last) if is_desc || (l.trim().is_empty() && !last.1.is_empty()) => last.1.push(l),
                    _ if l.trim().is_empty() => {}
                    _ => items.push((bullet(l.trim()).unwrap_or(l.trim()).to_string(), Vec::new())),
                }
            }
            Ok(items.into_iter().filter(|(t, _)| !t.is_empty()).map(|(t, d)| (t, dedent(&d))).collect())
        } else {
            let title = title.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
            Err((title, body.trim().to_string()))
        }
    }

    /// Limited writes (Jira): a few new issues at a time, within the rate limit.
    fn create_refused(&mut self, title: &str, body: &str) -> Option<String> {
        self.read_only?;
        let n = Self::new_issue_plan(title, body).map_or(1, |t| t.len());
        // (each new issue is one write; a description goes with it)
        if n > CONFIRM_OVER {
            return Some(format!("Create at most {CONFIRM_OVER} issues at once here ({n} given)"));
        }
        let max = self.backend.writes_per_minute()?;
        self.write_times.retain(|t| t.elapsed() < Duration::from_secs(60));
        (self.write_times.len() + n > max).then(|| format!("{} writes in the last minute; try again in a moment", self.write_times.len()))
    }

    fn submit_new_issues(&mut self, title: &str, body: &str) {
        match Self::new_issue_plan(title, body) {
            Ok(items) if items.is_empty() => {}
            Ok(items) => {
                for (t, body) in &items {
                    // each new issue gets focused, so the next one goes right below it
                    self.create_issue(t, body);
                }
                self.info(format!("Creating {} issues…", items.len()));
            }
            Err((title, body)) => self.create_issue(&title, &body),
        }
    }

    /// Text pasted into the terminal (bracketed paste): goes into the open input.
    pub fn on_paste(&mut self, text: &str) {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        if let Some(ip) = self.input.as_mut() {
            if ip.kind == InputKind::NewIssue {
                return paste_new_issue(ip, &text);
            }
            let multi = matches!(ip.kind, InputKind::Comment | InputKind::Body);
            let text = if multi { text } else { text.lines().map(str::trim).collect::<Vec<_>>().join(" ") };
            ip.input.insert(&text);
        } else if self.search_active {
            self.search.push_str(text.lines().next().unwrap_or(""));
        } else if let Some(pp) = self.popup.as_mut() {
            pp.filter.push_str(text.lines().next().unwrap_or(""));
            pp.cursor = 0;
        }
    }

    /// Replace a placeholder id everywhere (items, separators, selection, undo).
    fn rename_item(&mut self, from: &str, to: &str, content: Option<&str>) {
        if let Some(it) = self.project.as_mut().and_then(|p| p.items.iter_mut().find(|i| i.id == from)) {
            it.id = to.to_string();
            if let Some(c) = content {
                it.content_id = Some(c.to_string());
            }
        }
        let mut seps_changed = false;
        for s in self.seps.list.iter_mut() {
            if s.before.as_deref() == Some(from) {
                s.before = Some(to.to_string());
                seps_changed = true;
            }
        }
        if seps_changed {
            self.save_seps();
        }
        if self.selected.remove(from) {
            self.selected.insert(to.to_string());
        }
        let ren = |x: &mut String| {
            if x == from {
                *x = to.to_string();
            }
        };
        for group in self.undo.iter_mut() {
            for c in group.iter_mut() {
                match c {
                    Change::Status { item, .. }
                    | Change::Size { item, .. }
                    | Change::Milestone { item, .. }
                    | Change::Versions { item, .. }
                    | Change::IssueType { item, .. }
                    | Change::Labels { item, .. }
                    | Change::Assignee { item, .. }
                    | Change::Closed { item, .. }
                    | Change::Text { item, .. } => ren(item),
                    Change::Move { item, after } => {
                        ren(item);
                        if let Some(a) = after {
                            ren(a);
                        }
                    }
                    Change::MilestoneOpen { .. } => {}
                }
            }
        }
    }

    /// Clear the search but keep the cursor on the issue it was on.
    fn clear_search(&mut self) {
        let focused = self.rows().get(self.list_cursor).map(|&r| self.key(r));
        self.search.clear();
        self.list_cursor = focused.and_then(|k| self.row_index(&k)).unwrap_or(0);
        self.list_offset = self.list_cursor.saturating_sub(self.list_height / 2);
    }

    fn row_index(&self, k: &RowKey) -> Option<usize> {
        self.rows().iter().position(|&r| self.key(r) == *k)
    }

    pub fn sep(&self, id: u64) -> Option<&Separator> {
        self.seps.list.iter().find(|s| s.id == id)
    }

    /// Search matches hidden by the sidebar filters (project order).
    pub fn extra_matches(&self) -> Vec<usize> {
        let Some(p) = &self.project else { return vec![] };
        if self.search.trim().is_empty() {
            return vec![];
        }
        let filters = self.active_filters();
        (0..p.items.len())
            .filter(|&i| {
                let it = &p.items[i];
                self.search_match(it) && !filters.iter().all(|(f, filt)| Self::panel_match(*f, filt, it))
            })
            .collect()
    }

    /// What the list shows: the filtered rows, then (while searching) a divider and
    /// the matches outside the filters. Reordering only ever uses `rows()`.
    pub fn view_rows(&self) -> Vec<RowRef> {
        let mut v = self.rows();
        let extra = self.extra_matches();
        if !extra.is_empty() {
            v.push(RowRef::Divider);
            v.extend(extra.into_iter().map(RowRef::Extra));
        }
        v
    }

    /// Cursor is below the divider (on a match outside the filters).
    pub fn cursor_in_extras(&self) -> bool {
        self.list_cursor >= self.rows().len() && !self.search.trim().is_empty()
    }

    pub fn focused_sep(&self) -> Option<u64> {
        match self.rows().get(self.list_cursor) {
            Some(RowRef::Sep(s)) => Some(*s),
            _ => None,
        }
    }

    pub fn focused_id(&self) -> Option<String> {
        self.focused().map(|i| i.id.clone())
    }

    pub fn focused(&self) -> Option<&Item> {
        match self.view_rows().get(self.list_cursor) {
            Some(RowRef::Item(i)) | Some(RowRef::Extra(i)) => Some(self.item(*i)),
            _ => None,
        }
    }

    fn save_seps(&mut self) {
        // Merge-safe-ish: if another instance changed the file since we read it,
        // keep its separators that we don't know about.
        let disk_mtime = crate::cache::separators_mtime(&self.cache_key);
        if disk_mtime.is_some() && disk_mtime != self.seps_mtime {
            let disk = crate::cache::load_separators(&self.cache_key);
            for s in disk.list {
                if s.id > self.seps.next_id || !self.known_sep_ids.contains(&s.id) {
                    if !self.seps.list.iter().any(|x| x.id == s.id) {
                        self.seps.list.push(s);
                    }
                }
            }
            self.seps.next_id = self.seps.next_id.max(disk.next_id);
        }
        crate::cache::save_separators(&self.cache_key, &self.seps);
        self.seps_mtime = crate::cache::separators_mtime(&self.cache_key);
        self.known_sep_ids = self.seps.list.iter().map(|s| s.id).collect();
    }

    /// Pick up separator changes made by another running instance.
    fn sync_seps_from_disk(&mut self) {
        if self.seps_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.seps_checked = Instant::now();
        let m = crate::cache::separators_mtime(&self.cache_key);
        if m.is_some() && m != self.seps_mtime {
            self.seps = crate::cache::load_separators(&self.cache_key);
            self.seps_mtime = m;
            self.known_sep_ids = self.seps.list.iter().map(|s| s.id).collect();
            self.clamp_cursor();
        }
    }

    /// After a change, separators whose anchor item left the list are re-anchored
    /// to the next item that is still visible, so they stay where they were.
    fn fix_anchors(&mut self, before: &[RowKey]) {
        let visible: HashSet<String> = self.rows().iter().filter_map(|&r| match r {
            RowRef::Item(i) => Some(self.item(i).id.clone()),
            _ => None,
        }).collect();
        let mut changed = false;
        for (k, key) in before.iter().enumerate() {
            let RowKey::Sep(sid) = key else { continue };
            let Some(s) = self.seps.list.iter().find(|s| s.id == *sid) else { continue };
            if s.before.as_ref().is_none_or(|a| visible.contains(a)) {
                continue;
            }
            let anchor = before[k + 1..].iter().find_map(|r| match r {
                RowKey::Item(id) if visible.contains(id) => Some(id.clone()),
                _ => None,
            });
            if let Some(s) = self.seps.list.iter_mut().find(|s| s.id == *sid) {
                s.before = anchor;
                changed = true;
            }
        }
        if changed {
            self.save_seps();
        }
    }

    /// Rearrange list rows: re-anchor separators to the new order and send
    /// GitHub moves for the items in `moved` (only if item order changed).
    fn apply_sequence(&mut self, new_rows: Vec<RowRef>, moved: &HashSet<String>, focus: Option<RowKey>) {
        let Some(p) = &self.project else { return };
        let id_of = |r: &RowRef| match r {
            RowRef::Item(i) => Some(p.items[*i].id.clone()),
            _ => None,
        };
        // separators: anchor to the next item below them
        let mut new_list: Vec<Separator> = Vec::new();
        for (k, r) in new_rows.iter().enumerate() {
            if let RowRef::Sep(sid) = r {
                if let Some(mut s) = self.seps.list.iter().find(|s| s.id == *sid).cloned() {
                    s.before = new_rows[k + 1..].iter().find_map(id_of);
                    new_list.push(s);
                }
            }
        }
        for s in &self.seps.list {
            if !new_list.iter().any(|x| x.id == s.id) {
                new_list.push(s.clone());
            }
        }
        // remember where moved items are on screen now (for the glide animation)
        let old_rows = self.rows();
        let old_screen: Vec<(String, i32)> = old_rows
            .iter()
            .enumerate()
            .filter_map(|(k, r)| id_of(r).filter(|id| moved.contains(id)).map(|id| (id, k as i32 - self.list_offset as i32)))
            .collect();
        // items
        let old_items: Vec<String> = old_rows.iter().filter_map(id_of).collect();
        let new_items: Vec<String> = new_rows.iter().filter_map(id_of).collect();
        let mut changes = Vec::new();
        // Status sections: an issue can't leave its section (that would be a status
        // change), and its neighbours come from its own section only.
        if let Some(why) = self.crosses_section(&new_rows, moved) {
            return self.info(why);
        }
        if old_items != new_items {
            match placements(p, &new_rows, moved) {
                Ok(c) => changes = c,
                Err(e) => return self.info(e),
            }
        }
        self.seps.list = new_list;
        self.save_seps();
        if !changes.is_empty() {
            self.apply_group(changes, true);
        }
        if let Some(i) = focus.and_then(|f| self.row_index(&f)) {
            self.list_cursor = i;
        }
        // Animate items that travelled more than one row.
        let rows = self.rows();
        let far: Vec<(String, i32)> = old_screen
            .into_iter()
            .filter(|(id, old)| {
                rows.iter()
                    .position(|&r| self.key(r) == RowKey::Item(id.clone()))
                    .is_some_and(|k| (k as i32 - self.list_offset as i32 - old).abs() > 1)
            })
            .collect();
        if !far.is_empty() {
            self.anim = Some(MoveAnim { start: Instant::now(), items: far });
        }
    }

    fn clamp_cursor(&mut self) {
        let n = self.view_rows().len();
        if self.list_cursor >= n {
            self.list_cursor = n.saturating_sub(1);
        }
    }

    /// Selected items (in project order), or the focused one.
    fn targets(&self) -> Vec<String> {
        let Some(p) = &self.project else { return vec![] };
        if !self.selected.is_empty() {
            return p
                .items
                .iter()
                .filter(|i| self.selected.contains(&i.id))
                .map(|i| i.id.clone())
                .collect();
        }
        self.focused_id().into_iter().collect()
    }

    // ───────────────────────── changes ─────────────────────────

    /// Milestone changes on trackers where the milestone is one of several versions
    /// become `Versions` changes with the complete new list (e.g. with a paired version).
    fn expand_versions(&self, changes: Vec<Change>) -> Result<Vec<Change>, String> {
        let Some(p) = self.project.as_ref() else { return Ok(changes) };
        let mut out = Vec::with_capacity(changes.len());
        for c in changes {
            if let Change::Milestone { item, to } = &c {
                if let Some(it) = p.items.iter().find(|i| &i.id == item) {
                    let cid = it.content_id.clone().unwrap_or_default();
                    if let Some(list) = self.backend.versions_after(&cid, &it.versions, to.as_deref())? {
                        out.push(Change::Versions { item: item.clone(), milestone: to.clone(), to: list });
                        continue;
                    }
                }
            }
            out.push(c);
        }
        Ok(out)
    }

    fn apply_group(&mut self, changes: Vec<Change>, record_undo: bool) -> usize {
        let changes = match self.expand_versions(changes) {
            Ok(c) => c,
            Err(e) => {
                self.info(e);
                return 0;
            }
        };
        if self.read_only.is_some() {
            if let Err(e) = self.limited_writes_ok(&changes) {
                self.info(e);
                return 0;
            }
            // one action on many issues: ask, and name them
            let issues = self.changed_keys(&changes);
            if issues.len() > CONFIRM_OVER && !self.confirmed {
                let shown: Vec<&str> = issues.iter().take(6).map(String::as_str).collect();
                let more = if issues.len() > 6 { format!(" and {} more", issues.len() - 6) } else { String::new() };
                let q = format!("Change {} issues in the tracker ({}{more})?", issues.len(), shown.join(", "));
                self.confirm = Some((q, changes, record_undo));
                return 0;
            }
            // rate limit: ask before going on
            if let Some(max) = self.backend.writes_per_minute().filter(|_| !self.confirmed) {
                self.write_times.retain(|t| t.elapsed() < Duration::from_secs(60));
                if self.write_times.len() >= max {
                    let q = format!("{} writes in the last minute. Send this one too?", self.write_times.len());
                    self.confirm = Some((q, changes, record_undo));
                    return 0;
                }
            }
        }
        let before: Vec<RowKey> = self.rows().into_iter().map(|r| self.key(r)).collect();
        // Remember which filter entries the edited issues matched, to flash new ones.
        let ids: Vec<String> = changes
            .iter()
            .filter_map(|c| match c {
                Change::Status { item, .. }
                | Change::Milestone { item, .. }
                | Change::Versions { item, .. }
                | Change::IssueType { item, .. }
                | Change::Labels { item, .. }
                | Change::Assignee { item, .. }
                | Change::Closed { item, .. } => Some(item.clone()),
                _ => None,
            })
            .collect();
        let was = self.matched_entries(&ids);
        let n = self.apply_group_inner(changes, record_undo);
        if !ids.is_empty() {
            let now = self.matched_entries(&ids);
            let new: Vec<(Focus, String)> = now.difference(&was).cloned().collect();
            if !new.is_empty() {
                self.flash = new;
                self.flash_start = Some(Instant::now());
            }
        }
        self.fix_anchors(&before);
        self.clamp_cursor();
        n
    }

    fn apply_group_inner(&mut self, changes: Vec<Change>, record_undo: bool) -> usize {
        let mut inverses = Vec::new();
        for c in changes {
            let Some(p) = self.project.as_mut() else { return 0 };
            match apply_change(p, c) {
                Ok(Some((inv, ops))) => {
                    inverses.push(inv);
                    for op in ops {
                        self.send_op(op);
                    }
                }
                Ok(None) => {}
                Err(e) => self.error(e),
            }
        }
        let n = inverses.len();
        if record_undo && n > 0 {
            inverses.reverse();
            self.undo.push(inverses);
        }
        self.clamp_cursor();
        n
    }

    fn undo(&mut self) {
        match self.undo.pop() {
            Some(group) => {
                let n = self.apply_group(group, false);
                self.info(format!("Undone ({n} change{})", if n == 1 { "" } else { "s" }));
            }
            None => self.info("Nothing to undo"),
        }
    }

    /// `d` (not_planned=false) / `x` (not_planned=true): make the targets fully
    /// resolved — closed with that reason AND matching Status (Done / Closed).
    /// If they all already are, reopen them (Status Todo).
    fn resolve(&mut self, not_planned: bool) {
        if self.board_columns() {
            return self.resolve_on_board(not_planned);
        }
        let targets = self.targets();
        let Some((changes, reopen)) = self.resolve_changes(&targets, not_planned) else { return };
        let subject = self.subject(&targets);
        if self.apply_group(changes, true) > 0 {
            self.info(match (reopen, not_planned) {
                (true, _) => format!("Reopened {subject}"),
                (false, false) => format!("Done: {subject}"),
                (false, true) => format!("Closed {subject} as not planned"),
            });
        }
    }

    /// A board without a status field (Jira): columns are moved into with transitions.
    fn board_columns(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.status_field.is_none() && !p.columns.is_empty())
    }

    /// The column `d` moves to: in the board's order, the first with the role done,
    /// else the first with the role closed.
    pub fn done_column(&self) -> Option<String> {
        let p = self.project.as_ref()?;
        let role = |n: &String| p.columns.iter().find(|c| &c.name == n).map(|c| c.role);
        let order: Vec<&String> = if p.board_order.is_empty() { p.columns.iter().map(|c| &c.name).collect() } else { p.board_order.iter().collect() };
        [Role::Done, Role::Closed]
            .iter()
            .find_map(|want| order.iter().find(|n| role(n) == Some(*want) && n.as_str() != crate::jira::OFF_BOARD))
            .map(|n| n.to_string())
    }

    /// `d` / `x` on a board: done = into the done column; not planned needs a
    /// resolution, which lazyissue can't set yet.
    fn resolve_on_board(&mut self, not_planned: bool) {
        if not_planned {
            return self.info("Not planned needs a resolution in Jira, which lazyissue can't set yet; use s to pick a column");
        }
        let Some(done) = self.done_column() else { return self.info("The board has no done or closed column") };
        let targets = self.targets();
        let Some(p) = &self.project else { return };
        let finished = |i: &Item| {
            p.columns.iter().find(|c| Some(&c.name) == i.status.as_ref()).is_some_and(|c| matches!(c.role, Role::Done | Role::Closed))
        };
        let changes: Vec<Change> = p
            .items
            .iter()
            .filter(|i| targets.contains(&i.id) && !finished(i))
            .map(|i| Change::Status { item: i.id.clone(), to: Some(done.clone()) })
            .collect();
        if changes.is_empty() {
            return self.info("Already done; s picks another column");
        }
        let subject = self.subject(&targets);
        if self.apply_group(changes, true) > 0 {
            self.info(format!("Moving {subject} to {done}"));
        }
    }

    /// Changes that close `targets` as done / not planned — or reopen them if they
    /// all already are. Returns (changes, reopen).
    fn resolve_changes(&self, targets: &[String], not_planned: bool) -> Option<(Vec<Change>, bool)> {
        let p = self.project.as_ref()?;
        let status = if not_planned { "Closed" } else { "Done" };
        let has_status = p.status_field.as_ref().is_some_and(|f| f.option_id(status).is_some());
        let items: Vec<&Item> = p.items.iter().filter(|i| targets.contains(&i.id)).collect();
        let reason = if not_planned { "NOT_PLANNED" } else { "COMPLETED" };
        let resolved = |i: &Item| {
            i.closed
                && (i.kind == Kind::PullRequest || i.state_reason.as_deref() == Some(reason))
                && (!has_status || i.status.as_deref() == Some(status))
        };
        let reopen = !items.is_empty() && items.iter().all(|i| resolved(i));
        let mut changes = Vec::new();
        for it in &items {
            if matches!(it.kind, Kind::Draft | Kind::Other) {
                continue;
            }
            // A different close reason on GitHub needs reopen + close.
            if !reopen && it.closed && it.kind == Kind::Issue && it.state_reason.as_deref() != Some(reason) {
                changes.push(Change::Closed { item: it.id.clone(), closed: false, not_planned: false });
            }
            changes.push(Change::Closed { item: it.id.clone(), closed: !reopen, not_planned });
            if has_status || reopen {
                changes.push(Change::Status {
                    item: it.id.clone(),
                    to: Some(if reopen { "Todo" } else { status }.into()),
                });
            }
        }
        Some((changes, reopen))
    }

    /// "#1162" for one item, "3 issues" for several.
    fn subject(&self, ids: &[String]) -> String {
        match ids {
            [one] => self
                .project
                .as_ref()
                .and_then(|p| p.items.iter().find(|i| &i.id == one))
                .and_then(|i| i.number)
                .map(|n| format!("#{n}"))
                .unwrap_or_else(|| "1 item".into()),
            _ => format!("{} issues", ids.len()),
        }
    }

    /// `A`: assign the targets to me; if they all are mine already, unassign them.
    fn assign_to_me(&mut self) {
        let Some(p) = &self.project else { return };
        if p.viewer.is_empty() {
            return self.info("Unknown who you are in this tracker");
        }
        let me = p.viewer.clone();
        let targets = self.targets();
        let mine = targets.iter().all(|id| p.items.iter().find(|i| &i.id == id).is_some_and(|i| i.assignees == [me.clone()]));
        let to = if mine { None } else { Some(me.clone()) };
        let changes: Vec<Change> = targets.iter().map(|id| Change::Assignee { item: id.clone(), to: to.clone() }).collect();
        let subj = self.subject(&targets);
        if self.apply_group(changes, true) > 0 {
            self.info(if mine { format!("Unassigned {subj}") } else { format!("Assigned {subj} to you") });
        }
    }

    fn step_milestone(&mut self, dir: i32) {
        let Some(p) = &self.project else { return };
        let ms = p.milestones();
        let mut changes = Vec::new();
        for id in self.targets() {
            let Some(it) = p.items.iter().find(|i| i.id == id) else { continue };
            let cur = it.milestone.as_ref().and_then(|m| ms.iter().position(|(t, _)| t == m));
            let next = match (cur, dir > 0) {
                (None, true) => ms.iter().position(|(_, o)| *o),
                (None, false) => ms.iter().rposition(|(_, o)| *o),
                (Some(c), true) => (c + 1..ms.len()).find(|&i| ms[i].1),
                (Some(c), false) => (0..c).rev().find(|&i| ms[i].1),
            };
            if let Some(n) = next {
                changes.push(Change::Milestone { item: id, to: Some(ms[n].0.clone()) });
            }
        }
        let ids: Vec<String> = changes
            .iter()
            .filter_map(|c| if let Change::Milestone { item, .. } = c { Some(item.clone()) } else { None })
            .collect();
        let mut dests: Vec<String> = changes
            .iter()
            .filter_map(|c| if let Change::Milestone { to, .. } = c { to.clone() } else { None })
            .collect();
        dests.dedup();
        let subject = self.subject(&ids);
        let n = self.apply_group(changes, true);
        match (n, dests.as_slice()) {
            (0, _) => self.info(format!("No {} open milestone", if dir > 0 { "later" } else { "earlier" })),
            (_, [d]) => self.info(format!("Moved {subject} to {d}")),
            _ => self.info(format!("Moved {subject} to their {} milestone", if dir > 0 { "next" } else { "previous" })),
        }
    }

    /// Move the item at visible row `from` to visible row `to` (drag & drop).
    fn move_row(&mut self, from: usize, to: usize) {
        let mut rows = self.rows();
        if from == to || from >= rows.len() || to >= rows.len() {
            return;
        }
        let r = rows.remove(from);
        rows.insert(to, r);
        let key = self.key(r);
        let moved: HashSet<String> = match &key {
            RowKey::Item(id) => [id.clone()].into(),
            _ => HashSet::new(),
        };
        self.apply_sequence(rows, &moved, Some(key));
    }

    // ───────────────────────── mouse ─────────────────────────

    pub fn on_mouse(&mut self, m: MouseEvent) {
        self.on_mouse_inner(m);
        self.update_more();
    }

    fn on_mouse_inner(&mut self, m: MouseEvent) {
        let pos = Position::new(m.column, m.row);
        let row_in = |r: Rect, offset: usize| -> Option<usize> {
            r.contains(pos).then(|| offset + (pos.y - r.y) as usize)
        };
        let down = matches!(m.kind, MouseEventKind::Down(MouseButton::Left));
        let scroll = match m.kind {
            MouseEventKind::ScrollDown => 1i32,
            MouseEventKind::ScrollUp => -1,
            _ => 0,
        };

        if self.help {
            if down {
                self.help = false;
            }
            return;
        }
        if self.input.is_some() {
            return; // don't lose typed text to a stray click
        }

        // Popup is modal: clicks outside close it.
        if let Some(pp) = self.popup.as_mut() {
            let n = pp.visible().len();
            if scroll != 0 && self.hits.popup.contains(pos) {
                pp.cursor = (pp.cursor as i32 + scroll).clamp(0, n.saturating_sub(1) as i32) as usize;
            } else if down {
                if let Some(row) = row_in(self.hits.popup_list, self.popup_offset).filter(|&r| r < n) {
                    pp.cursor = row;
                    let i = pp.visible()[row];
                    if pp.is_more(i) {
                        pp.expand();
                    } else if pp.multi() {
                        pp.toggle(i);
                    } else {
                        self.confirm_popup();
                    }
                } else if !self.hits.popup.contains(pos) {
                    self.popup = None;
                }
            }
            return;
        }

        // Dragging list rows to reorder.
        if self.drag.is_some() {
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    let n = self.rows().len();
                    let t = self.hits.table;
                    // Clamp to the list; auto-scroll at the edges.
                    let row = if pos.y < t.y {
                        self.list_offset.saturating_sub(1)
                    } else if pos.y >= t.y + t.height {
                        self.list_offset + t.height as usize
                    } else {
                        self.list_offset + (pos.y - t.y) as usize
                    };
                    self.drag.as_mut().unwrap().over = Some(row.min(n.saturating_sub(1)));
                    return;
                }
                MouseEventKind::Up(MouseButton::Left) => {
                    let d = self.drag.take().unwrap();
                    match d.over {
                        Some(to) if to != d.from_row => self.move_row(d.from_row, to),
                        _ => {}
                    }
                    return;
                }
                _ => {}
            }
        }

        // Sidebar sections
        for (panel, section, list, offset) in self.hits.sidebar.clone() {
            if !section.contains(pos) {
                continue;
            }
            let n = self.entries(panel).len();
            if scroll != 0 {
                // the wheel scrolls the panel; the filter stays (clamped when drawn)
                let o = self.sidebar_offsets.get(&panel).copied().unwrap_or(0) as i32;
                let height = list.height as usize;
                let max = n.saturating_sub(height) as i32;
                self.sidebar_offsets.insert(panel, (o + scroll * 3).clamp(0, max.max(0)) as usize);
                self.sidebar_free.insert(panel);
            } else if down && pos.y == section.y {
                // the title line folds / unfolds the panel
                if self.collapsed.remove(&panel) {
                    self.focus = panel;
                    self.last_sidebar = panel;
                } else {
                    self.collapsed.insert(panel);
                    if self.focus == panel {
                        self.focus = Focus::List;
                    }
                }
            } else if down {
                self.focus = panel;
                self.last_sidebar = panel;
                if let Some(row) = row_in(list, offset).filter(|&r| r < n) {
                    if row != self.cursor(panel) {
                        self.set_cursor(panel, row);
                        self.list_cursor = 0;
                    }
                }
            }
            return;
        }

        // Issue list
        if self.hits.list.contains(pos) {
            let n = self.view_rows().len();
            if scroll != 0 {
                // the wheel scrolls the view; the focused issue stays
                let height = self.hits.table.height as usize;
                let max = n.saturating_sub(height) as i32;
                self.list_offset = (self.list_offset as i32 + scroll * 3).clamp(0, max.max(0)) as usize;
                self.list_free = Some(self.list_cursor);
            } else if down {
                self.focus = Focus::List;
                if self.hits.search.contains(pos) {
                    self.search_active = true;
                } else if let Some(row) = row_in(self.hits.table, self.list_offset).filter(|&r| r < n) {
                    self.search_active = false;
                    // Clicking the marker column (or ctrl-click) toggles selection.
                    if pos.x <= self.hits.table.x + 1 || m.modifiers.contains(KeyModifiers::CONTROL) {
                        if let Some(&(RowRef::Item(i) | RowRef::Extra(i))) = self.view_rows().get(row) {
                            let id = self.item(i).id.clone();
                            if !self.selected.remove(&id) {
                                self.selected.insert(id);
                            }
                        }
                    }
                    self.list_cursor = row;
                    // a click on a section header folds / unfolds it
                    if let Some(RowRef::Section(c, _)) = self.view_rows().get(row).copied() {
                        return self.toggle_section(c);
                    }
                    // only the filtered list can be reordered by dragging
                    // read-only: separators may still be dragged (they are local)
                    let sep = matches!(self.rows().get(row), Some(RowRef::Sep(_)));
                    if row < self.rows().len() && (self.read_only.is_none() || sep || self.may_rank().is_ok()) {
                        self.drag = Some(Drag { from_row: row, over: None });
                    }
                }
            }
            return;
        }

        // Detail
        if self.hits.detail.contains(pos) {
            if scroll > 0 {
                self.detail_scroll += 3;
            } else if scroll < 0 {
                self.detail_scroll = self.detail_scroll.saturating_sub(3);
            } else if down {
                let hit = self.hits.links.iter().find(|(r, _)| r.contains(pos)).map(|(_, a)| a.clone());
                match hit {
                    Some(LinkAction::Open(url)) => self.open_url(&url),
                    Some(LinkAction::Copy(url)) => self.copy(url, "link"),
                    Some(LinkAction::Reveal(id)) => self.reveal(&id),
                    None => self.focus = Focus::Detail,
                }
            }
        }
    }

    /// Put the cursor on an issue (a link in the detail panel): its section unfolds;
    /// an issue the filters hide is named, not shown.
    pub fn reveal(&mut self, id: &str) {
        let Some(p) = &self.project else { return };
        let Some(it) = p.items.iter().find(|i| i.id == id) else { return };
        let name = it.display_id();
        let col = it.status.as_deref().and_then(|s| p.columns.iter().find(|c| c.name == s)).cloned();
        if let Some(col) = col {
            if self.is_folded(&col) {
                let mut f: HashSet<String> = match &self.folded {
                    Some(f) => f.clone(),
                    None => p.columns.iter().filter(|c| self.is_folded(c)).map(|c| c.name.clone()).collect(),
                };
                f.remove(&col.name);
                self.folded = Some(f);
            }
        }
        let at = self
            .view_rows()
            .iter()
            .position(|&r| matches!(r, RowRef::Item(i) | RowRef::Extra(i) if self.item(i).id == id));
        match at {
            Some(i) => {
                self.list_cursor = i;
                self.list_free = None;
                self.focus = Focus::List;
                self.info(format!("Showing {name}"));
            }
            None => self.info(format!("{name} is hidden by the filters")),
        }
    }

    /// Ctrl+K / Ctrl+J: move the focused issue, or all selected visible issues
    /// as a block, to the top / bottom of the cursor's group (between separators).
    fn move_to_group_edge(&mut self, bottom: bool) {
        if self.selected.is_empty() {
            if let Some(sid) = self.focused_sep() {
                return self.move_group(sid, bottom);
            }
        }
        let rows = self.rows();
        let cur = self.list_cursor;
        if rows.is_empty() {
            return;
        }
        let ids: HashSet<String> = if self.selected.is_empty() {
            self.focused_id().into_iter().collect()
        } else {
            self.selected.clone()
        };
        let block: Vec<RowRef> = rows
            .iter()
            .copied()
            .filter(|r| matches!(r, RowRef::Item(i) if ids.contains(&self.item(*i).id)))
            .collect();
        if block.is_empty() {
            return;
        }
        let sep_above = (0..=cur.min(rows.len() - 1)).rev().find_map(|k| match rows[k] {
            RowRef::Sep(s) => Some(s),
            _ => None,
        });
        let sep_below = (cur + 1..rows.len()).find_map(|k| match rows[k] {
            RowRef::Sep(s) => Some(s),
            _ => None,
        });
        let mut rest: Vec<RowRef> = rows.iter().copied().filter(|r| !block.contains(r)).collect();
        let pos = if bottom {
            sep_below
                .and_then(|s| rest.iter().position(|r| *r == RowRef::Sep(s)))
                .unwrap_or(rest.len())
        } else {
            sep_above
                .and_then(|s| rest.iter().position(|r| *r == RowRef::Sep(s)))
                .map_or(0, |p| p + 1)
        };
        let moved_ids: Vec<String> = block.iter().filter_map(|&r| match r {
            RowRef::Item(i) => Some(self.item(i).id.clone()),
            _ => None,
        }).collect();
        // the cursor goes along with the moved issue (scrolled into view): moving on to
        // the next one made a second press move the wrong issue
        let focus = Some(self.key(rows[cur.min(rows.len() - 1)]));
        for (k, r) in block.into_iter().enumerate() {
            rest.insert(pos + k, r);
        }
        let group = if bottom { sep_below } else { sep_above }
            .and_then(|s| self.sep(s))
            .map(|s| if s.name.is_empty() { "group".to_string() } else { format!("\"{}\"", s.name) });
        let subject = self.subject(&moved_ids);
        let moved: HashSet<String> = moved_ids.into_iter().collect();
        self.apply_sequence(rest, &moved, focus);
        let edge = if bottom { "bottom" } else { "top" };
        let has_group = if bottom { sep_below.is_some() } else { sep_above.is_some() };
        self.info(match group {
            Some(g) if has_group => format!("Moved {subject} to the {edge} of {g}"),
            _ => format!("Moved {subject} to the {edge}"),
        });
    }

    /// Shift+digit (US symbols) or `,` + digit: move the focused issue / selection
    /// to the top of group `n` (below the n-th visible separator; 0 = top of list).
    /// The cursor stays on the same row so you can keep triaging downwards.
    fn move_to_group(&mut self, n: usize) {
        let rows = self.rows();
        let ids: HashSet<String> = if self.selected.is_empty() {
            self.focused_id().into_iter().collect()
        } else {
            self.selected.clone()
        };
        let block: Vec<RowRef> = rows
            .iter()
            .copied()
            .filter(|r| matches!(r, RowRef::Item(i) if ids.contains(&self.item(*i).id)))
            .collect();
        if block.is_empty() {
            return;
        }
        let seps: Vec<u64> = rows.iter().filter_map(|r| if let RowRef::Sep(s) = r { Some(*s) } else { None }).collect();
        if n > seps.len() {
            return self.info(format!("No group {n} — add separators with -"));
        }
        let sep = if n == 0 { None } else { Some(seps[n - 1]) };
        // Group of the (first) moved issue = number of separators above it.
        let first_row = rows.iter().position(|r| *r == block[0]).unwrap_or(0);
        let current = rows[..first_row].iter().filter(|r| matches!(r, RowRef::Sep(_))).count();
        if n == current && block.len() == 1 {
            return self.info(format!("Already in group {n}"));
        }
        let from_below = n < current;
        let mut rest: Vec<RowRef> = rows.iter().copied().filter(|r| !block.contains(r)).collect();
        let pos = if from_below {
            // target is above: append at its end (just above the next separator)
            seps.get(n)
                .and_then(|s| rest.iter().position(|r| *r == RowRef::Sep(*s)))
                .unwrap_or(rest.len())
        } else {
            // target is below (or same): insert at its top (just below its separator)
            sep.and_then(|s| rest.iter().position(|r| *r == RowRef::Sep(s)))
                .map_or(0, |p| p + 1)
        };
        let moved_ids: Vec<String> = block
            .iter()
            .filter_map(|&r| if let RowRef::Item(i) = r { Some(self.item(i).id.clone()) } else { None })
            .collect();
        for (k, r) in block.into_iter().enumerate() {
            rest.insert(pos + k, r);
        }
        let subject = self.subject(&moved_ids);
        let edge = if from_below { "end" } else { "top" };
        let target = match sep.and_then(|s| self.sep(s)) {
            Some(s) if !s.name.is_empty() => format!("the {edge} of group {n} \"{}\"", s.name),
            Some(_) => format!("the {edge} of group {n}"),
            None => format!("the {edge} of the ungrouped issues"),
        };
        let focus = self.sift_focus(&rows, &ids);
        let moved: HashSet<String> = moved_ids.into_iter().collect();
        self.apply_sequence(rest, &moved, focus);
        self.info(format!("Moved {subject} to {target}"));
    }

    /// Where the cursor should go after moving `moved` away: if the focused issue
    /// is being moved, the next issue below that stays (else the previous one);
    /// otherwise the cursor keeps its row. Makes "move away" a sifting action.
    fn sift_focus(&self, rows: &[RowRef], moved: &HashSet<String>) -> Option<RowKey> {
        let cur = self.list_cursor.min(rows.len().checked_sub(1)?);
        let key = self.key(rows[cur]);
        let is_moved = matches!(&key, RowKey::Item(id) if moved.contains(id));
        if !is_moved {
            return Some(key);
        }
        let stays = |r: &&RowRef| matches!(**r, RowRef::Item(i) if !moved.contains(&self.item(i).id));
        rows[cur + 1..]
            .iter()
            .find(stays)
            .or_else(|| rows[..cur].iter().rev().find(stays))
            .map(|r| self.key(*r))
    }

    /// Ctrl+J / Ctrl+K on a separator: swap its whole group (separator + issues up to
    /// the next separator) with the group below / above.
    fn move_group(&mut self, sid: u64, down: bool) {
        let rows = self.rows();
        let Some(cur) = rows.iter().position(|r| *r == RowRef::Sep(sid)) else { return };
        let len = rows.len();
        let group_end = |start: usize| (start + 1..len).find(|&k| matches!(rows[k], RowRef::Sep(_))).unwrap_or(len);
        let this = cur..group_end(cur);
        let other = if down {
            if this.end == len {
                return self.info("Group is already at the bottom");
            }
            this.end..group_end(this.end)
        } else {
            if cur == 0 {
                return self.info("Group is already at the top");
            }
            let start = (0..cur).rev().find(|&k| matches!(rows[k], RowRef::Sep(_))).unwrap_or(0);
            start..cur
        };
        let (first, second) = if down { (this.clone(), other.clone()) } else { (other.clone(), this.clone()) };
        let mut new_rows: Vec<RowRef> = rows[..first.start].to_vec();
        new_rows.extend_from_slice(&rows[second.clone()]);
        new_rows.extend_from_slice(&rows[first.clone()]);
        new_rows.extend_from_slice(&rows[second.end..]);
        // Move whichever group has fewer issues; the result is the same order.
        let items_in = |r: &std::ops::Range<usize>| -> Vec<String> {
            rows[r.clone()]
                .iter()
                .filter_map(|&x| if let RowRef::Item(i) = x { Some(self.item(i).id.clone()) } else { None })
                .collect()
        };
        let (a, b) = (items_in(&this), items_in(&other));
        let moved: HashSet<String> = if a.len() <= b.len() { a } else { b }.into_iter().collect();
        let name = self.sep(sid).map(|s| s.name.clone()).unwrap_or_default();
        self.apply_sequence(new_rows, &moved, Some(RowKey::Sep(sid)));
        let what = if name.is_empty() { "group".to_string() } else { format!("group \"{name}\"") };
        self.info(format!("Moved {what} {}", if down { "down" } else { "up" }));
    }

    /// Groups of the current list: (number, name, issue count). Group 0 is
    /// everything above the first separator.
    pub fn groups(&self) -> Vec<(usize, String, usize)> {
        let mut out = vec![(0, String::new(), 0)];
        for r in self.rows() {
            match r {
                RowRef::Sep(s) => {
                    let name = self.sep(s).map(|x| x.name.clone()).unwrap_or_default();
                    out.push((out.len(), name, 0));
                }
                RowRef::Item(_) => out.last_mut().unwrap().2 += 1,
                RowRef::Divider | RowRef::Extra(_) | RowRef::Section(..) => {}
            }
        }
        out
    }

    /// J / K: swap the focused row (issue or separator) with its neighbour.
    fn move_focused(&mut self, down: bool) {
        if !self.selected.is_empty() {
            return self.move_selection(down);
        }
        let rows = self.rows();
        let cur = self.list_cursor;
        if rows.is_empty() || (down && cur + 1 >= rows.len()) || (!down && cur == 0) {
            return;
        }
        let to = if down { cur + 1 } else { cur - 1 };
        self.move_row(cur, to);
    }

    /// J/K with a selection: gather scattered selected issues into one block at the
    /// cursor; once they form a block, move the block one row down / up.
    fn move_selection(&mut self, down: bool) {
        let rows = self.rows();
        if rows.is_empty() {
            return;
        }
        let is_sel = |r: &RowRef| matches!(r, RowRef::Item(i) if self.selected.contains(&self.item(*i).id));
        let pos: Vec<usize> = (0..rows.len()).filter(|&k| is_sel(&rows[k])).collect();
        let Some(&first) = pos.first() else {
            return self.info("Selected issues are not in this list");
        };
        let last = *pos.last().unwrap();
        let cur = self.list_cursor.min(rows.len() - 1);
        let block: Vec<RowRef> = pos.iter().map(|&k| rows[k]).collect();
        let mut rest: Vec<RowRef> = rows.iter().copied().filter(|r| !is_sel(r)).collect();
        let contiguous = last - first + 1 == pos.len();
        let at = if !contiguous {
            // gather at the cursor: as many non-selected rows above it as now
            (0..cur).filter(|&k| !is_sel(&rows[k])).count()
        } else if down {
            if last + 1 >= rows.len() {
                return;
            }
            first + 1
        } else {
            if first == 0 {
                return;
            }
            first - 1
        };
        for (k, r) in block.into_iter().enumerate() {
            rest.insert(at + k, r);
        }
        let moved: HashSet<String> = pos.iter().filter_map(|&k| match rows[k] {
            RowRef::Item(i) => Some(self.item(i).id.clone()),
            _ => None,
        }).collect();
        // keep the cursor on the same row (if it was on the block, it moves along)
        let focus = Some(self.key(rows[cur]));
        self.apply_sequence(rest, &moved, focus);
        if !contiguous {
            self.info(format!("Gathered {} issues", moved.len()));
        }
    }

    // ───────────────────────── separators ─────────────────────────

    /// `-`: insert a separator above the focused row (or delete the focused separator).
    fn separator_key(&mut self) {
        if let Some(sid) = self.focused_sep() {
            return self.delete_separator(sid);
        }
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false,
            kind: InputKind::Separator,
            item_id: String::new(),
            title: "New separator (name optional)".into(),
            input: TextInput::default(),
        });
    }

    fn delete_separator(&mut self, sid: u64) {
        let name = self.sep(sid).map(|s| s.name.clone()).unwrap_or_default();
        self.seps.list.retain(|s| s.id != sid);
        self.save_seps();
        self.clamp_cursor();
        self.info(if name.is_empty() { "Removed separator".to_string() } else { format!("Removed separator \"{name}\"") });
    }

    fn rename_separator(&mut self, sid: u64) {
        let name = self.sep(sid).map(|s| s.name.clone()).unwrap_or_default();
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false,
            kind: InputKind::Separator,
            item_id: sid.to_string(),
            title: "Rename separator".into(),
            input: TextInput::new(&name),
        });
    }

    fn submit_separator(&mut self, ip: InputPopup) {
        let name = ip.input.text().trim().to_string();
        if let Ok(sid) = ip.item_id.parse::<u64>() {
            if let Some(s) = self.seps.list.iter_mut().find(|s| s.id == sid) {
                s.name = name;
            }
            self.save_seps();
            return;
        }
        let rows = self.rows();
        let (before, insert_at) = match rows.get(self.list_cursor) {
            Some(RowRef::Item(i)) => (Some(self.item(*i).id.clone()), self.seps.list.len()),
            Some(RowRef::Sep(s)) => {
                let at = self.seps.list.iter().position(|x| x.id == *s).unwrap_or(0);
                (self.seps.list[at].before.clone(), at)
            }
            _ => (None, self.seps.list.len()),
        };
        self.seps.next_id += 1;
        let id = self.seps.next_id;
        self.seps.list.insert(insert_at, Separator { id, before, name });
        self.save_seps();
        if let Some(i) = self.row_index(&RowKey::Sep(id)) {
            self.list_cursor = i;
        }
    }

    // ───────────────────────── popups ─────────────────────────

    fn open_popup(&mut self, kind: PopupKind) {
        let targets = self.targets();
        let Some(p) = &self.project else { return };
        if targets.is_empty() {
            return;
        }
        let first = p.items.iter().find(|i| i.id == targets[0]).unwrap();
        let none = |label: &str| PopOpt {
            name: label.into(),
            value: None,
            color: theme::OVERLAY0,
            checked: false,
        };
        let mut short: (Vec<usize>, usize) = (vec![], 0);
        let mut mixed: HashSet<usize> = HashSet::new();
        let (title, options, current): (&str, Vec<PopOpt>, Option<String>) = match kind {
            PopupKind::CloseMilestone => return,
            PopupKind::Status | PopupKind::Size => {
                let (field, cur, title) = if kind == PopupKind::Status {
                    (&p.status_field, first.status.clone(), "Status")
                } else {
                    (&p.size_field, first.size.clone(), "Size")
                };
                match field {
                    // a board (Jira): its columns, moved into with transitions
                    None if kind == PopupKind::Status && !p.columns.is_empty() => {
                        let o: Vec<PopOpt> = p
                            .columns
                            .iter()
                            .filter(|c| c.name != crate::jira::OFF_BOARD)
                            .map(|c| PopOpt { name: c.name.clone(), value: Some(c.name.clone()), color: theme::role_color(c.role), checked: false })
                            .collect();
                        (title, o, cur)
                    }
                    None => {
                        self.error(format!("Project has no {title} field"));
                        return;
                    }
                    Some(field) => {
                        let mut o = vec![none("(none)")];
                        for n in field.names() {
                            let color = if kind == PopupKind::Status {
                                theme::status_color(Some(&n))
                            } else {
                                theme::size_color(&n)
                            };
                            o.push(PopOpt { name: n.clone(), value: Some(n), color, checked: false });
                        }
                        (title, o, cur)
                    }
                }
            }
            PopupKind::Milestone | PopupKind::MilestoneDone => {
                let done = kind == PopupKind::MilestoneDone;
                let mut o = if done { vec![] } else { vec![none("(none)")] };
                // latest first, like the panel
                for (t, open) in p.milestones().into_iter().rev() {
                    if open || done || first.milestone.as_deref() == Some(&t) {
                        o.push(PopOpt {
                            name: t.clone(),
                            value: Some(t),
                            color: if open { theme::BLUE } else { theme::OVERLAY0 },
                            checked: false,
                        });
                    }
                }
                (if done { "Mark as done in milestone" } else { "Milestone" }, o, first.milestone.clone())
            }
            PopupKind::Type => {
                if p.issue_types.is_empty() {
                    self.error("This organization has no issue types");
                    return;
                }
                let mut o = vec![none("(none)")];
                for t in &p.issue_types {
                    o.push(PopOpt {
                        name: t.name.clone(),
                        value: Some(t.name.clone()),
                        color: theme::type_color(&t.color),
                        checked: false,
                    });
                }
                ("Type", o, first.issue_type.clone())
            }
            PopupKind::Assignee => {
                // you first, then everyone assigned in this project (by name)
                let me = (!p.viewer.is_empty()).then(|| p.viewer.clone());
                let mut people: Vec<String> = p.items.iter().flat_map(|i| i.assignees.iter().cloned()).collect();
                people.sort_by_key(|n| n.to_lowercase());
                people.dedup();
                people.retain(|n| Some(n) != me.as_ref());
                let mut o = vec![none("(nobody)")];
                for n in me.iter().chain(&people) {
                    let label = if Some(n) == me.as_ref() { format!("{n} (me)") } else { n.clone() };
                    o.push(PopOpt { name: label, value: Some(n.clone()), color: theme::TEXT, checked: false });
                }
                // the current assignee: ● all targets, ◐ some of them
                let items: Vec<&Item> = p.items.iter().filter(|i| targets.contains(&i.id)).collect();
                for (i, opt) in o.iter_mut().enumerate() {
                    let has = |it: &&Item| it.assignees.first() == opt.value.as_ref();
                    if items.iter().all(has) {
                        opt.checked = true;
                    } else if items.iter().any(has) {
                        mixed.insert(i);
                    }
                }
                ("Assign to", o, first.assignees.first().cloned())
            }
            PopupKind::Labels => {
                let items: Vec<&Item> = p.items.iter().filter(|i| targets.contains(&i.id)).collect();
                let mut o: Vec<PopOpt> = p
                    .labels()
                    .into_iter()
                    .map(|l| PopOpt {
                        checked: items.iter().all(|i| i.labels.iter().any(|x| x.name == l.name)),
                        name: l.name.clone(),
                        value: Some(l.name),
                        color: theme::label_color(&l.color),
                    })
                    .collect();
                // some targets have it, not all: partly checked
                mixed = (0..o.len())
                    .filter(|&i| !o[i].checked && items.iter().any(|it| it.labels.iter().any(|l| l.name == o[i].name)))
                    .collect();
                // Many labels: the most used in the current list (sorted by name, like the
                // rest), those on the targets, then "show all N…". Typing searches all.
                let filters = self.active_filters();
                let mut count: HashMap<&str, usize> = HashMap::new();
                for it in p.items.iter().filter(|it| self.matches(it, Some(Focus::Labels), &filters)) {
                    for l in &it.labels {
                        *count.entry(l.name.as_str()).or_default() += 1;
                    }
                }
                if o.len() > POPUP_LABELS + 3 {
                    let mut by_use: Vec<usize> = (0..o.len()).filter(|&i| count.contains_key(o[i].name.as_str())).collect();
                    by_use.sort_by_key(|&i| std::cmp::Reverse(count[o[i].name.as_str()]));
                    let on_targets = |i: &usize| items.iter().any(|it| it.labels.iter().any(|l| l.name == o[*i].name));
                    let mut top: Vec<usize> = by_use.into_iter().take(POPUP_LABELS).collect();
                    top.extend((0..o.len()).filter(on_targets));
                    top.sort();
                    top.dedup();
                    let n = o.len();
                    short = (top, n);
                    o.push(PopOpt { name: format!("show all {n}…"), value: None, color: theme::OVERLAY0, checked: false });
                }
                ("Labels", o, None)
            }
        };
        let cursor = options
            .iter()
            .position(|o| o.value.is_some() && o.value == current)
            .unwrap_or(0);
        let initial = options
            .iter()
            .filter(|o| o.checked)
            .filter_map(|o| o.value.clone())
            .collect();
        let suffix = if targets.len() > 1 { format!(" · {} items", targets.len()) } else { String::new() };
        self.popup_offset = 0;
        let (top, more) = if short.0.is_empty() { (vec![], None) } else { (short.0, Some(short.1)) };
        self.popup = Some(Popup {
            kind,
            title: format!("{title}{suffix}"),
            options,
            filter: String::new(),
            cursor,
            targets,
            initial,
            col: 0,
            gcursor: 0,
            top,
            more,
            mixed_initial: mixed.clone(),
            mixed,
        });
    }

    /// Groups of `milestone`'s list (other filters as now, moved issues left out):
    /// (group number, name, issue count).
    pub fn milestone_groups(&self, milestone: &Option<String>, exclude: &[String]) -> Vec<(usize, String, usize)> {
        let rows = self.rows_for(&self.filters_for_milestone(milestone), exclude);
        let mut out = vec![(0, String::new(), 0)];
        for r in rows {
            match r {
                RowRef::Sep(s) => out.push((out.len(), self.sep(s).map(|x| x.name.clone()).unwrap_or_default(), 0)),
                RowRef::Item(_) => out.last_mut().unwrap().2 += 1,
                RowRef::Divider | RowRef::Extra(_) | RowRef::Section(..) => {}
            }
        }
        out
    }

    fn filters_for_milestone(&self, milestone: &Option<String>) -> Vec<(Focus, Filt)> {
        let mut f = self.active_filters();
        for (focus, filt) in f.iter_mut() {
            if *focus == Focus::Milestones {
                *filt = match milestone {
                    Some(m) => Filt::Is(m.clone()),
                    None => Filt::Missing,
                };
            }
        }
        f
    }

    /// Set the milestone of `targets` and place them at the top of group `n` of
    /// that milestone's list (one undo step). Separator `n` is re-anchored to them.
    fn move_to_milestone_group(&mut self, targets: &[String], milestone: Option<String>, n: usize) {
        let rows = self.rows_for(&self.filters_for_milestone(&milestone), targets);
        let seps: Vec<u64> = rows.iter().filter_map(|r| if let RowRef::Sep(s) = r { Some(*s) } else { None }).collect();
        let start = if n == 0 {
            0
        } else {
            match seps.get(n - 1).and_then(|s| rows.iter().position(|r| *r == RowRef::Sep(*s))) {
                Some(k) => k + 1,
                None => return self.error(format!("No group {n} there")),
            }
        };
        let Some(p) = &self.project else { return };
        let id_at = |r: &RowRef| if let RowRef::Item(i) = r { Some(p.items[*i].id.clone()) } else { None };
        // first issue at/after the group start → insert before it; else after the last issue
        let next = rows[start.min(rows.len())..].iter().find_map(id_at);
        let mut after: Option<String> = match &next {
            Some(x) => {
                let order: Vec<&String> = p.items.iter().map(|i| &i.id).filter(|id| !targets.contains(id)).collect();
                let k = order.iter().position(|id| *id == x).unwrap_or(0);
                k.checked_sub(1).map(|k| order[k].clone())
            }
            None => rows.iter().rev().find_map(id_at),
        };
        if next.is_none() && after.is_none() {
            // empty list: nothing to order against
            after = None;
        }
        let mut changes: Vec<Change> =
            targets.iter().map(|id| Change::Milestone { item: id.clone(), to: milestone.clone() }).collect();
        if next.is_some() || after.is_some() {
            for id in targets {
                changes.push(Change::Move { item: id.clone(), after: after.clone() });
                after = Some(id.clone());
            }
        }
        let subj = self.subject(targets);
        let name = milestone.clone().unwrap_or_else(|| self.no_milestone_label().into());
        let group = if n == 0 {
            String::new()
        } else {
            match seps.get(n - 1).and_then(|s| self.sep(*s)) {
                Some(s) if !s.name.is_empty() => format!(" › {}", s.name),
                _ => format!(" › group {n}"),
            }
        };
        self.apply_group(changes, true);
        if n > 0 {
            if let (Some(sid), Some(first)) = (seps.get(n - 1), targets.first()) {
                if let Some(s) = self.seps.list.iter_mut().find(|s| s.id == *sid) {
                    s.before = Some(first.clone());
                }
                self.save_seps();
            }
        }
        self.info(format!("Moved {subj} to {name}{group}"));
    }

    fn confirm_popup(&mut self) {
        let Some(pp) = self.popup.take() else { return };
        let vis = pp.visible();
        if pp.kind == PopupKind::CloseMilestone {
            let Some(value) = vis.get(pp.cursor).and_then(|&i| pp.options[i].value.clone()) else { return };
            let title = pp.targets[0].clone();
            let mut changes = Vec::new();
            let mut toast = format!("Marked milestone {title} as done");
            if let Some(next) = value.strip_prefix("move:") {
                let ids: Vec<String> = self
                    .project
                    .as_ref()
                    .map(|p| {
                        p.items
                            .iter()
                            .filter(|i| !i.closed && i.milestone.as_deref() == Some(title.as_str()))
                            .map(|i| i.id.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                toast = format!("Moved {} to {next}, marked {title} as done", self.subject(&ids));
                for id in ids {
                    changes.push(Change::Milestone { item: id, to: Some(next.to_string()) });
                }
            }
            changes.push(Change::MilestoneOpen { title, open: false });
            if self.apply_group(changes, true) > 0 {
                self.info(toast);
            }
            return;
        }
        let mut changes = Vec::new();
        let toast: String;
        if pp.multi() {
            let now: HashSet<String> = pp
                .options
                .iter()
                .filter(|o| o.checked)
                .filter_map(|o| o.value.clone())
                .collect();
            let added: Vec<&String> = now.difference(&pp.initial).collect();
            // removed: was on all or some targets, now plainly off (a partly checked
            // option that wasn't touched stays as it is)
            let still_mixed: HashSet<&String> = pp.mixed.iter().filter_map(|&i| pp.options[i].value.as_ref()).collect();
            let was_mixed: HashSet<String> = pp.mixed_initial.iter().filter_map(|&i| pp.options[i].value.clone()).collect();
            let removed: HashSet<&String> =
                pp.initial.iter().chain(&was_mixed).filter(|v| !now.contains(*v) && !still_mixed.contains(v)).collect();
            let p = self.project.as_ref().unwrap();
            for id in &pp.targets {
                let Some(it) = p.items.iter().find(|i| &i.id == id) else { continue };
                let mut to: Vec<String> = it
                    .labels
                    .iter()
                    .map(|l| l.name.clone())
                    .filter(|n| !removed.contains(n))
                    .collect();
                for a in &added {
                    if !to.contains(a) {
                        to.push((*a).clone());
                    }
                }
                changes.push(Change::Labels { item: id.clone(), to });
            }
            // sorted by name ("−" is several bytes: sort by the names, then add the sign)
            let mut parts: Vec<(&str, &str)> = added.iter().map(|a| ("+", a.as_str())).collect();
            parts.extend(removed.iter().map(|r| ("−", r.as_str())));
            parts.sort_by(|a, b| a.1.cmp(b.1));
            let parts: Vec<String> = parts.into_iter().map(|(sign, name)| format!("{sign}{name}")).collect();
            toast = if parts.is_empty() {
                String::new()
            } else {
                format!("Labels on {}: {}", self.subject(&pp.targets), parts.join(" "))
            };
        } else {
            let Some(&i) = vis.get(pp.cursor) else { return };
            let value = pp.options[i].value.clone();
            if pp.kind == PopupKind::Milestone && pp.gcursor > 0 {
                return self.move_to_milestone_group(&pp.targets, value, pp.gcursor - 1);
            }
            if pp.kind == PopupKind::MilestoneDone {
                // milestone + done as one undo step; never reopens
                let mut changes: Vec<Change> = pp
                    .targets
                    .iter()
                    .map(|id| Change::Milestone { item: id.clone(), to: value.clone() })
                    .collect();
                if let Some((done, false)) = self.resolve_changes(&pp.targets, false) {
                    changes.extend(done);
                }
                let subj = self.subject(&pp.targets);
                if self.apply_group(changes, true) > 0 {
                    self.info(format!("Done in {}: {subj}", value.unwrap_or_default()));
                } else {
                    self.info(format!("{subj} already done in {}", value.unwrap_or_default()));
                }
                return;
            }
            for id in &pp.targets {
                let (item, to) = (id.clone(), value.clone());
                changes.push(match pp.kind {
                    PopupKind::Status => Change::Status { item, to },
                    PopupKind::Size => Change::Size { item, to },
                    PopupKind::Type => Change::IssueType { item, to },
                    PopupKind::Assignee => Change::Assignee { item, to },
                    _ => Change::Milestone { item, to },
                });
            }
            let subj = self.subject(&pp.targets);
            toast = match (pp.kind, &value) {
                (PopupKind::Milestone, Some(v)) => format!("Moved {subj} to {v}"),
                (PopupKind::Milestone, None) => format!("Removed milestone from {subj}"),
                (PopupKind::Type, Some(v)) => format!("{subj} is now a {v}"),
                (PopupKind::Type, None) => format!("Cleared type of {subj}"),
                (PopupKind::Status, Some(v)) => format!("Set {subj} to {v}"),
                (PopupKind::Status, None) => format!("Cleared status of {subj}"),
                (PopupKind::Assignee, Some(v)) => format!("Assigned {subj} to {v}"),
                (PopupKind::Assignee, None) => format!("Unassigned {subj}"),
                (_, Some(v)) => format!("Sized {subj} as {v}"),
                (_, None) => format!("Cleared size of {subj}"),
            };
        }
        let n = self.apply_group(changes, true);
        if n > 0 && !toast.is_empty() {
            self.info(toast);
        }
    }

    fn popup_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let Some(pp) = self.popup.as_mut() else { return };
        // "show all N…": Space / Enter open the whole list (the cursor stays on that row)
        if matches!(k.code, KeyCode::Char(' ') | KeyCode::Enter) && pp.visible().get(pp.cursor).is_some_and(|&i| pp.is_more(i)) {
            pp.expand();
            return;
        }
        let n = pp.visible().len();
        if pp.kind == PopupKind::Milestone {
            let groups = pp
                .visible()
                .get(pp.cursor)
                .map(|&i| pp.options[i].value.clone())
                .map(|v| {
                    let t = pp.targets.clone();
                    (v, t)
                });
            let gcount = groups.map(|(v, t)| self.milestone_groups(&v, &t).len()).unwrap_or(0);
            let pp = self.popup.as_mut().unwrap();
            match k.code {
                KeyCode::Right | KeyCode::Tab if pp.col == 0 => {
                    pp.col = 1;
                    pp.gcursor = pp.gcursor.max(1).min(gcount);
                    return;
                }
                KeyCode::Left | KeyCode::BackTab if pp.col == 1 => {
                    pp.col = 0;
                    pp.gcursor = 0;
                    return;
                }
                KeyCode::Char('j') | KeyCode::Down if pp.col == 1 => {
                    pp.gcursor = (pp.gcursor + 1).min(gcount);
                    return;
                }
                KeyCode::Char('k') | KeyCode::Up if pp.col == 1 => {
                    pp.gcursor = pp.gcursor.saturating_sub(1);
                    return;
                }
                KeyCode::Char('l') if pp.col == 1 => return,
                KeyCode::Char('h') if pp.col == 1 => {
                    pp.col = 0;
                    pp.gcursor = 0;
                    return;
                }
                KeyCode::Char(c @ '0'..='9') if pp.col == 1 => {
                    let d = c as usize - '0' as usize;
                    if d < gcount {
                        pp.gcursor = d + 1;
                        self.confirm_popup();
                    }
                    return;
                }
                KeyCode::Char(_) | KeyCode::Backspace if pp.col == 1 => return,
                KeyCode::Down | KeyCode::Up | KeyCode::Char(_) | KeyCode::Backspace => pp.gcursor = 0,
                _ => {}
            }
        }
        let Some(pp) = self.popup.as_mut() else { return };
        match k.code {
            KeyCode::Esc => self.popup = None,
            KeyCode::Enter => self.confirm_popup(),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('n') if ctrl || k.code == KeyCode::Down => {
                if n > 0 {
                    pp.cursor = (pp.cursor + 1).min(n - 1)
                }
            }
            KeyCode::Up | KeyCode::Char('k') | KeyCode::Char('p') if ctrl || k.code == KeyCode::Up => {
                pp.cursor = pp.cursor.saturating_sub(1)
            }
            KeyCode::Tab | KeyCode::Char(' ') if pp.multi() => {
                if let Some(&i) = pp.visible().get(pp.cursor) {
                    pp.toggle(i);
                }
            }
            KeyCode::Backspace => {
                pp.filter.pop();
                pp.cursor = 0;
            }
            KeyCode::Char('j') if pp.kind == PopupKind::CloseMilestone => {
                pp.cursor = (pp.cursor + 1).min(n.saturating_sub(1))
            }
            KeyCode::Char('k') if pp.kind == PopupKind::CloseMilestone => pp.cursor = pp.cursor.saturating_sub(1),
            KeyCode::Char(c) if !ctrl && pp.kind != PopupKind::CloseMilestone => {
                pp.filter.push(c);
                pp.cursor = 0;
            }
            _ => {}
        }
    }

    // ───────────────────────── clipboard / external ─────────────────────────

    pub fn markdown_for(&self, it: &Item) -> String {
        let mut s = String::new();
        let id = it.display_id();
        let num = if id.is_empty() { id } else { format!("{id} ") };
        s += &format!("## {num}{}\n", it.title);
        if let Some(u) = &it.url {
            s += &format!("{u}\n");
        }
        let mut meta = vec![format!("State: {}", if it.closed { "closed" } else { "open" })];
        if let Some(t) = &it.issue_type {
            meta.push(format!("Type: {t}"));
        }
        if let Some(m) = &it.milestone {
            meta.push(format!("Milestone: {m}"));
        }
        if let Some(st) = &it.status {
            meta.push(format!("Status: {st}"));
        }
        if let Some(sz) = &it.size {
            meta.push(format!("Size: {sz}"));
        }
        if let Some(pr) = &it.priority {
            meta.push(format!("Priority: {pr}"));
        }
        if !it.labels.is_empty() {
            meta.push(format!(
                "Labels: {}",
                it.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>().join(", ")
            ));
        }
        if let Some((n, t)) = &it.parent {
            meta.push(format!("Parent: #{n} {t}"));
        }
        s += &format!("{}\n\n", meta.join(" · "));
        s += it.body.replace("\r\n", "\n").trim();
        s += "\n";
        if let Some(CommentState::Loaded(cs)) = self.comments.get(&it.id) {
            if !cs.is_empty() {
                s += "\n### Comments\n";
                for c in cs {
                    s += &format!(
                        "\n**@{}** ({}):\n{}\n",
                        c.author,
                        c.created_at.get(..10).unwrap_or(""),
                        c.body.replace("\r\n", "\n").trim()
                    );
                }
            }
        }
        s
    }

    fn copy(&mut self, text: String, what: &str) {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        let ok = self
            .clipboard
            .as_mut()
            .map(|c| c.set_text(text.clone()).is_ok())
            .unwrap_or(false);
        if !ok {
            // Fallback: OSC 52 (handled by the terminal).
            use base64::Engine;
            use std::io::Write;
            let b = base64::engine::general_purpose::STANDARD.encode(text.as_bytes());
            let mut out = std::io::stdout();
            let _ = write!(out, "\x1b]52;c;{b}\x07");
            let _ = out.flush();
        }
        self.info(format!("Copied {what}"));
    }

    fn copy_markdown(&mut self) {
        let targets = self.targets();
        let Some(p) = &self.project else { return };
        let parts: Vec<String> = p
            .items
            .iter()
            .filter(|i| targets.contains(&i.id))
            .map(|i| self.markdown_for(i))
            .collect();
        let n = parts.len();
        if n == 0 {
            return;
        }
        self.copy(parts.join("\n---\n\n"), &format!("{n} issue{} as markdown", if n == 1 { "" } else { "s" }));
    }

    fn copy_url(&mut self) {
        let targets = self.targets();
        let Some(p) = &self.project else { return };
        let urls: Vec<String> = p
            .items
            .iter()
            .filter(|i| targets.contains(&i.id))
            .filter_map(|i| i.url.clone())
            .collect();
        if !urls.is_empty() {
            let n = urls.len();
            self.copy(urls.join("\n"), &format!("{n} URL{}", if n == 1 { "" } else { "s" }));
        }
    }

    fn open_browser(&mut self) {
        if let Some(url) = self.focused().and_then(|i| i.url.clone()) {
            self.open_url(&url);
        }
    }

    pub fn open_url(&mut self, url: &str) {
        {
            // explorer.exe copes with '&' in URLs (cmd's `start` doesn't)
            let opener = if cfg!(windows) {
                "explorer"
            } else if cfg!(target_os = "macos") {
                "open"
            } else {
                "xdg-open"
            };
            let _ = std::process::Command::new(opener)
                .arg(&url)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            self.info(format!("Opened {}", crate::ui::short_url(url)));
        }
    }

    /// Called by the main loop after the external editor returns.
    fn open_input(&mut self, kind: InputKind) {
        self.editor_scroll = 0;
        let Some(it) = self.focused() else { return };
        if !matches!(it.kind, Kind::Issue | Kind::PullRequest) {
            return self.error("Only issues and PRs support this");
        }
        let num = it.number.map(|n| format!("#{n}")).unwrap_or_default();
        let (title, text) = match kind {
            InputKind::Rename => (format!("Rename {num}"), it.title.clone()),
            InputKind::Comment => (format!("Comment on {num}"), String::new()),
            InputKind::NewMilestone | InputKind::MilestoneDue | InputKind::Separator | InputKind::Body | InputKind::NewIssue => return,
        };
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false, kind, item_id: it.id.clone(), title, input: TextInput::new(&text) });
    }

    fn input_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let Some(ip) = self.input.as_mut() else { return };
        if ip.kind == InputKind::Body {
            return self.body_key(k);
        }
        if ip.kind == InputKind::NewIssue {
            return self.new_issue_key(k);
        }
        match k.code {
            KeyCode::Esc => self.input = None,
            // Comment: Enter = newline; Ctrl+Enter (kitty protocol), Alt+Enter or Ctrl+S = send
            KeyCode::Enter if ip.kind == InputKind::Comment && (ctrl || alt) => self.submit_input(),
            KeyCode::Char('s') if ctrl && ip.kind == InputKind::Comment => self.submit_input(),
            KeyCode::Enter if ip.kind == InputKind::Comment => ip.input.newline(),
            // by displayed line in every box (a long title wraps too)
            KeyCode::Up => ip.input.up_visual(self.input_wrap),
            KeyCode::Down => ip.input.down_visual(self.input_wrap),
            KeyCode::Enter => self.submit_input(),
            KeyCode::Char('e') if ctrl && ip.kind == InputKind::Comment => self.compose_external = true,
            _ => {
                ip.input.key(k);
            }
        }
    }

    /// The new-issue box: a title, below it the description (hidden while the title is
    /// a `- ` list). Enter in the title creates (in a list: the next item); in the
    /// description it is a new line. Ctrl+Enter, Alt+Enter and Ctrl+S always create.
    fn new_issue_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let w = self.input_wrap;
        let Some(ip) = self.input.as_mut() else { return };
        let list = is_issue_list(&ip.input.text());
        if list {
            ip.in_body = false;
        }
        match k.code {
            KeyCode::Esc => self.input = None,
            KeyCode::Enter if ctrl || alt => self.submit_input(),
            KeyCode::Char('s') if ctrl => self.submit_input(),
            KeyCode::Enter if ip.in_body => ip.body.newline(),
            // a list: Enter = next item / next description line; an empty description
            // line becomes an item; Tab / Shift+Tab turn an item into a description
            // line of the item above and back
            KeyCode::Enter if list => {
                let inp = &mut ip.input;
                let (ls, le) = (inp.line_start(inp.cursor), inp.line_end(inp.cursor));
                let line: String = inp.chars[ls..le].iter().collect();
                let row = inp.chars[..ls].iter().filter(|&&c| c == '\n').count();
                let is_desc = issue_list_desc_lines(&inp.text()).get(row).copied().unwrap_or(false);
                let shift = k.modifiers.contains(KeyModifiers::SHIFT);
                if is_desc && line.trim().is_empty() {
                    inp.set_line(ls, le, "- ");
                } else if is_desc || shift {
                    let lead: String = if is_desc { line.chars().take_while(|c| c.is_whitespace()).collect() } else { "  ".into() };
                    inp.cursor = le;
                    inp.insert(&format!("\n{lead}"));
                } else if !matches!(line.trim(), "-" | "*" | "") {
                    inp.cursor = le;
                    inp.insert("\n- ");
                }
            }
            KeyCode::Tab | KeyCode::BackTab if list => {
                let inp = &mut ip.input;
                let (ls, le) = (inp.line_start(inp.cursor), inp.line_end(inp.cursor));
                let line: String = inp.chars[ls..le].iter().collect();
                let row = inp.chars[..ls].iter().filter(|&&c| c == '\n').count();
                let is_desc = issue_list_desc_lines(&inp.text()).get(row).copied().unwrap_or(false);
                let t = line.trim_start();
                if k.code == KeyCode::Tab && !is_desc && row > 0 {
                    let rest = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).unwrap_or(if matches!(t, "-" | "*") { "" } else { t });
                    inp.set_line(ls, le, &format!("  {rest}"));
                } else if k.code == KeyCode::BackTab && is_desc {
                    let rest = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")).unwrap_or(t);
                    inp.set_line(ls, le, &format!("- {rest}"));
                }
            }
            KeyCode::Enter => self.submit_input(),
            KeyCode::Tab | KeyCode::BackTab if !list => ip.in_body = k.code == KeyCode::Tab,
            KeyCode::Up if ip.in_body && ip.body.on_edge_row(w, false) => ip.in_body = false,
            KeyCode::Down if !ip.in_body && !list && ip.input.on_edge_row(w, true) => ip.in_body = true,
            KeyCode::Up if ip.in_body => ip.body.up_visual(w),
            KeyCode::Down if ip.in_body => ip.body.down_visual(w),
            KeyCode::Up => ip.input.up_visual(w),
            KeyCode::Down => ip.input.down_visual(w),
            _ if ip.in_body => {
                ip.body.key(k);
            }
            _ => {
                ip.input.key(k);
            }
        }
    }

    fn open_body_editor(&mut self) {
        let Some(it) = self.focused() else { return };
        if !matches!(it.kind, Kind::Issue | Kind::PullRequest) {
            return self.error("Only issues and PRs can be edited");
        }
        let body = it.body.replace("\r\n", "\n");
        let num = it.number.map(|n| format!("#{n}")).unwrap_or_default();
        let (item_id, title) = (it.id.clone(), format!("Edit description · {num} {}", it.title));
        let mut input = TextInput::new(&body);
        input.cursor = 0;
        self.editor_original = body;
        self.editor_scroll = 0;
        self.editor_esc_armed = false;
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false, kind: InputKind::Body, item_id, title, input });
    }

    fn body_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let page = self.editor_height.saturating_sub(2).max(1);
        let modified = self.input_text().is_some_and(|t| t != self.editor_original);
        if k.code != KeyCode::Esc {
            self.editor_esc_armed = false;
        }
        let Some(ip) = self.input.as_mut() else { return };
        match k.code {
            KeyCode::Esc => {
                if modified && !self.editor_esc_armed {
                    self.editor_esc_armed = true;
                    self.error("Unsaved changes — Esc again to discard, Ctrl+S to save");
                } else {
                    self.input = None;
                }
            }
            KeyCode::Enter if ctrl || alt => self.save_body(),
            KeyCode::Char('s') if ctrl => self.save_body(),
            KeyCode::Char('e') if ctrl => self.compose_external = true,
            KeyCode::Enter => ip.input.newline(),
            KeyCode::Up => ip.input.up_visual(self.input_wrap),
            KeyCode::Down => ip.input.down_visual(self.input_wrap),
            KeyCode::PageUp => (0..page).for_each(|_| ip.input.up_visual(self.input_wrap)),
            KeyCode::PageDown => (0..page).for_each(|_| ip.input.down_visual(self.input_wrap)),
            KeyCode::Tab => {
                ip.input.chars.insert(ip.input.cursor, ' ');
                ip.input.chars.insert(ip.input.cursor, ' ');
                ip.input.cursor += 2;
            }
            _ => {
                ip.input.key(k);
            }
        }
    }

    fn save_body(&mut self) {
        let Some(ip) = self.input.take() else { return };
        let body = ip.input.text();
        if body == self.editor_original {
            return self.info("No changes");
        }
        let Some(it) = self.project.as_ref().and_then(|p| p.items.iter().find(|i| i.id == ip.item_id)) else {
            return;
        };
        let title = it.title.clone();
        let num = it.number.map(|n| format!("#{n}")).unwrap_or_default();
        self.apply_group(vec![Change::Text { item: ip.item_id, title, body }], true);
        self.info(format!("Saved description of {num}"));
    }

    /// Text came back from $EDITOR for the input popup.
    pub fn set_input_text(&mut self, text: &str) {
        if let Some(ip) = self.input.as_mut() {
            ip.input = TextInput::new(text.trim_end());
        }
    }

    pub fn input_text(&self) -> Option<String> {
        self.input.as_ref().map(|ip| ip.input.text())
    }

    /// Suggest the next version after the highest "vX.Y" milestone.
    fn suggest_milestone(&self) -> String {
        let Some(p) = &self.project else { return String::new() };
        let mut best: Option<Vec<u64>> = None;
        for (t, _) in p.milestones() {
            let core = t.trim_start_matches(['v', 'V']);
            let parts: Option<Vec<u64>> = core.split('.').map(|x| x.parse().ok()).collect();
            if let Some(v) = parts.filter(|v| !v.is_empty()) {
                if best.as_ref().map_or(true, |b| v > *b) {
                    best = Some(v);
                }
            }
        }
        match best {
            Some(mut v) => {
                *v.last_mut().unwrap() += 1;
                format!("v{}", v.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("."))
            }
            None => String::new(),
        }
    }

    fn new_milestone(&mut self) {
        if self.project.is_none() {
            return;
        }
        let text = self.suggest_milestone();
        self.input = Some(InputPopup { body: TextInput::new(""), in_body: false,
            kind: InputKind::NewMilestone,
            item_id: String::new(),
            title: "New milestone".into(),
            input: TextInput::new(&text),
        });
    }

    fn submit_milestone_input(&mut self, ip: InputPopup) {
        let text = ip.input.text().trim().to_string();
        let Some(p) = &self.project else { return };
        match ip.kind {
            InputKind::NewMilestone => {
                if text.is_empty() {
                    return;
                }
                if p.milestones().iter().any(|(t, _)| *t == text) {
                    self.input = Some(ip);
                    return self.error(format!("Milestone {text} already exists"));
                }
                self.input = Some(InputPopup { body: TextInput::new(""), in_body: false,
                    kind: InputKind::MilestoneDue,
                    title: format!("Due date for {text} (optional)"),
                    item_id: text,
                    input: TextInput::default(),
                });
            }
            _ => {
                let valid = text.is_empty()
                    || (text.len() == 10
                        && text.chars().enumerate().all(|(i, c)| if i == 4 || i == 7 { c == '-' } else { c.is_ascii_digit() }));
                if !valid {
                    self.input = Some(ip);
                    return self.error("Use YYYY-MM-DD, or leave empty");
                }
                // Create in the repo that holds most of the project's items.
                let mut counts: HashMap<&str, usize> = HashMap::new();
                for it in &p.items {
                    if let Some(r) = &it.repo {
                        *counts.entry(r.as_str()).or_default() += 1;
                    }
                }
                let Some(repo) = counts.into_iter().max_by_key(|(_, c)| *c).map(|(r, _)| r.to_string()) else {
                    return self.error("No repository found");
                };
                let title = ip.item_id;
                let due = (!text.is_empty()).then_some(text);
                let (backend, tx) = (self.backend.clone(), self.msg_tx.clone());
                self.info(format!("Creating milestone {title}…"));
                self.rt.spawn(async move {
                    let r = backend
                        .create_milestone(&repo, &title, due.as_deref())
                        .await
                        .map_err(|e| format!("{e:#}"));
                    let _ = tx.send(Msg::MilestoneCreated(repo, r));
                });
            }
        }
    }

    fn submit_input(&mut self) {
        let Some(ip) = self.input.take() else { return };
        if matches!(ip.kind, InputKind::NewMilestone | InputKind::MilestoneDue) {
            return self.submit_milestone_input(ip);
        }
        if ip.kind == InputKind::Separator {
            return self.submit_separator(ip);
        }
        if ip.kind == InputKind::NewIssue {
            let (title, body) = (ip.input.text(), ip.body.text());
            if let Some(why) = self.create_refused(&title, &body) {
                // the text stays in the box
                self.input = Some(ip);
                return self.info(why);
            }
            return self.submit_new_issues(&title, &body);
        }
        let text = ip.input.text().trim().to_string();
        let Some(p) = self.project.as_mut() else { return };
        let Some(it) = p.items.iter_mut().find(|i| i.id == ip.item_id) else { return };
        let num = it.number.map(|n| format!("#{n}")).unwrap_or_default();
        match ip.kind {
            InputKind::Rename => {
                if text.is_empty() || text == it.title.trim() {
                    return;
                }
                let body = it.body.clone();
                if self.apply_group(vec![Change::Text { item: ip.item_id, title: text, body }], true) > 0 {
                    self.info(format!("Renamed {num}"));
                }
            }
            InputKind::NewMilestone | InputKind::MilestoneDue | InputKind::Separator | InputKind::Body | InputKind::NewIssue => {}
            InputKind::Comment => {
                if text.is_empty() {
                    return;
                }
                let Some(cid) = it.content_id.clone() else { return };
                it.comment_count += 1;
                let author = if p.viewer.is_empty() { "me".to_string() } else { p.viewer.clone() };
                if let Some(CommentState::Loaded(cs)) = self.comments.get_mut(&ip.item_id) {
                    cs.push(Comment { author, body: text.clone(), created_at: "just now".into() });
                }
                self.send_op(RemoteOp::AddComment { content_id: cid, body: text });
                self.info(format!("Commented on {num}"));
            }
        }
    }

    pub fn finish_edit(&mut self, id: &str, original: &str, edited: &str) {
        if edited.trim_end() == original.trim_end() {
            self.info("No changes");
            return;
        }
        let mut lines = edited.splitn(2, '\n');
        let title = lines.next().unwrap_or("").trim().to_string();
        let body = lines.next().unwrap_or("").trim_start_matches('\n').trim_end().to_string();
        if title.is_empty() {
            self.error("Empty title — edit discarded");
            return;
        }
        self.apply_group(vec![Change::Text { item: id.to_string(), title, body }], true);
        self.info("Saved title/body");
    }

    // ───────────────────────── keys ─────────────────────────

    pub fn on_key(&mut self, k: KeyEvent) {
        self.on_key_inner(k);
        self.update_more();
    }

    fn on_key_inner(&mut self, k: KeyEvent) {
        // A pending question (rate limit): "y" applies the edit, any other key drops it.
        if let Some((_, changes, undo)) = self.confirm.take() {
            if k.code == KeyCode::Char('y') {
                self.write_times.clear();
                self.confirmed = true;
                self.apply_group(changes, undo);
                self.confirmed = false;
                self.info("Sent");
            } else {
                self.info("Not sent");
            }
            return;
        }
        if self.input.is_some() {
            return self.input_key(k);
        }
        if self.popup.is_some() {
            return self.popup_key(k);
        }
        if self.help {
            self.help = false;
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        if ctrl && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.group_prefix {
            let n = self.groups().len();
            match k.code {
                KeyCode::Char(c @ '0'..='9') => {
                    self.group_prefix = false;
                    self.move_to_group(c as usize - '0' as usize);
                }
                KeyCode::Char('j') | KeyCode::Down => self.group_cursor = (self.group_cursor + 1).min(n.saturating_sub(1)),
                KeyCode::Char('k') | KeyCode::Up => self.group_cursor = self.group_cursor.saturating_sub(1),
                KeyCode::Enter => {
                    self.group_prefix = false;
                    self.move_to_group(self.group_cursor);
                }
                _ => self.group_prefix = false,
            }
            return;
        }
        if self.search_active {
            match k.code {
                KeyCode::Esc => {
                    self.search_active = false;
                    self.clear_search();
                    return;
                }
                KeyCode::Enter | KeyCode::Down | KeyCode::Up => self.search_active = false,
                KeyCode::Backspace => {
                    self.search.pop();
                }
                KeyCode::Char(c) => self.search.push(c),
                _ => {}
            }
            self.list_cursor = 0;
            return;
        }
        if k.code != KeyCode::Char('q') {
            self.quit_armed = false;
        }

        // Global keys
        match k.code {
            KeyCode::Char('q') => {
                if self.pending > 0 && !self.quit_armed {
                    self.quit_armed = true;
                    self.error(format!("{} change(s) still syncing — press q again to quit anyway", self.pending));
                } else {
                    self.quit = true;
                }
                return;
            }
            KeyCode::Char('?') => {
                self.help = true;
                return;
            }
            KeyCode::Char('R') => {
                self.reload();
                self.info("Refreshing…");
                return;
            }
            KeyCode::Char('/') => {
                self.focus = Focus::List;
                self.search_active = true;
                return;
            }
            // Pressing a panel's number again jumps back to the issue list.
            KeyCode::Char(c @ '1'..='5') => {
                let panel = SIDEBAR[c as usize - '1' as usize];
                if self.focus == panel {
                    self.focus = Focus::List;
                } else {
                    self.focus = panel;
                    self.last_sidebar = panel;
                }
                return;
            }
            KeyCode::Char('0') => {
                self.focus = Focus::List;
                return;
            }
            KeyCode::Char('6') => {
                self.focus = if self.focus == Focus::Detail { Focus::List } else { Focus::Detail };
                return;
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let i = CYCLE.iter().position(|&f| f == self.focus).unwrap_or(0);
                let n = CYCLE.len();
                let j = if k.code == KeyCode::Tab { (i + 1) % n } else { (i + n - 1) % n };
                self.focus = CYCLE[j];
                if SIDEBAR.contains(&self.focus) {
                    self.last_sidebar = self.focus;
                }
                return;
            }
            _ => {}
        }

        match self.focus {
            f if SIDEBAR.contains(&f) => self.sidebar_key(f, k),
            Focus::Detail => self.detail_key(k),
            _ => self.list_key(k),
        }
    }

    /// `d` on a milestone: close it (with confirmation), or reopen a closed one.
    fn milestone_done(&mut self) {
        let Some(Filt::Is(title)) = self
            .entries(Focus::Milestones)
            .get(self.cursor(Focus::Milestones))
            .map(|e| e.filter.clone())
        else {
            return self.info("Pick a milestone to mark as done");
        };
        let Some(p) = &self.project else { return };
        let ms = p.milestones();
        let Some(pos) = ms.iter().position(|(t, _)| *t == title) else { return };
        if !ms[pos].1 {
            if self.apply_group(vec![Change::MilestoneOpen { title: title.clone(), open: true }], true) > 0 {
                self.info(format!("Reopened milestone {title}"));
            }
            return;
        }
        let open_issues = p
            .items
            .iter()
            .filter(|i| !i.closed && i.milestone.as_deref() == Some(title.as_str()))
            .count();
        let next = (pos + 1..ms.len()).find(|&i| ms[i].1).map(|i| ms[i].0.clone());
        let opt = |name: String, value: String, color| PopOpt { name, value: Some(value), color, checked: false };
        let mut options = Vec::new();
        if open_issues == 0 {
            options.push(opt("Mark as done".into(), "close".into(), theme::GREEN));
        } else {
            let s = if open_issues == 1 { "" } else { "s" };
            if let Some(next) = &next {
                options.push(opt(
                    format!("Move {open_issues} open issue{s} to {next}, then mark as done"),
                    format!("move:{next}"),
                    theme::GREEN,
                ));
            }
            options.push(opt(
                format!("Mark as done anyway ({open_issues} open issue{s} stay)"),
                "close".into(),
                theme::PEACH,
            ));
        }
        self.popup_offset = 0;
        self.popup = Some(Popup {
            kind: PopupKind::CloseMilestone,
            title: format!("Mark milestone {title} as done?"),
            options,
            filter: String::new(),
            cursor: 0,
            targets: vec![title],
            initial: HashSet::new(),
            col: 0,
            gcursor: 0,
            top: vec![],
            more: None,
            mixed_initial: HashSet::new(),
            mixed: HashSet::new(),
        });
    }

    fn sidebar_key(&mut self, f: Focus, k: KeyEvent) {
        if let Some(why) = self.read_only {
            if f == Focus::Milestones && matches!(k.code, KeyCode::Char('d' | 'n')) {
                return self.info(why);
            }
        }
        if k.code == KeyCode::Char('-') && k.modifiers.is_empty() {
            // fold the panel (back to the list) or unfold it for good
            if self.collapsed.remove(&f) {
                return self.info("Panel unfolded");
            }
            self.collapsed.insert(f);
            self.focus = Focus::List;
            return self.info("Panel folded (it opens while focused; - there unfolds it)");
        }
        if f == Focus::Milestones && k.code == KeyCode::Char('d') {
            return self.milestone_done();
        }
        if f == Focus::Milestones && k.code == KeyCode::Char('n') {
            return self.new_milestone();
        }
        let n = self.entries(f).len();
        let c = self.cursor(f);
        let new = match k.code {
            KeyCode::Char('j') | KeyCode::Down => (c + 1).min(n.saturating_sub(1)),
            KeyCode::Char('k') | KeyCode::Up => c.saturating_sub(1),
            KeyCode::Char('g') | KeyCode::Home => 0,
            KeyCode::Char('G') | KeyCode::End => n.saturating_sub(1),
            KeyCode::Enter | KeyCode::Char('l') | KeyCode::Right => {
                self.focus = Focus::List;
                return;
            }
            _ => return,
        };
        if new != c {
            self.set_cursor(f, new);
            self.list_cursor = 0;
        }
    }

    fn detail_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let half = (self.list_height / 2).max(1) as u16;
        match k.code {
            KeyCode::Char('j') | KeyCode::Down => self.detail_scroll += 1,
            KeyCode::Char('k') | KeyCode::Up => self.detail_scroll = self.detail_scroll.saturating_sub(1),
            KeyCode::Char('d') if ctrl => self.detail_scroll += half,
            KeyCode::Char('u') if ctrl => self.detail_scroll = self.detail_scroll.saturating_sub(half),
            KeyCode::Char('g') => self.detail_scroll = 0,
            KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => self.focus = Focus::List,
            _ => self.list_key(k),
        }
    }

    fn list_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        if let Some(why) = self.read_only {
            let rename = k.code == KeyCode::Char('r') && k.modifiers.is_empty() && self.focused_sep().is_none();
            let plain = !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
            let field = match k.code {
                KeyCode::Char('m' | 'M' | '<' | '>') if plain => Some("milestone"),
                KeyCode::Char('t') if plain => Some("labels"),
                KeyCode::Char('a' | 'A') if plain => Some("assignee"),
                KeyCode::Char('s' | 'd') if plain && self.focus == Focus::List => Some("status"),
                _ => None,
            };
            if let Some(field) = field {
                if let Err(e) = self.may_write(field) {
                    return self.info(e);
                }
            } else if k.code == KeyCode::Char('x') && plain && self.focus == Focus::List && self.board_columns() {
                // on a board, x only explains why it can't (a resolution is needed)
                return self.resolve(true);
            } else if k.code == KeyCode::Char('n') && plain {
                if let Err(e) = self.backend.check_write("", "create") {
                    return self.info(e);
                }
            } else if k.code == KeyCode::Char('c') && plain && self.focused_sep().is_none() {
                // a comment goes to the issue under the cursor
                let cid = self.focused().and_then(|it| it.content_id.clone());
                let ok = cid.ok_or_else(|| "No issue under the cursor".to_string()).and_then(|c| self.backend.check_write(&c, "comments"));
                if let Err(e) = ok {
                    return self.info(e);
                }
            } else if rename {
                if let Err(e) = self.may_write_title() {
                    return self.info(e);
                }
            } else if is_rank_key(k) && !self.allowed_read_only(k) {
                // moving issues = ranking them: only if the backend allows it for each
                if self.focused_sep().is_some() && self.selected.is_empty() {
                    // a whole group moves with its separator: its issues decide
                    let ids = self.group_ids_at_cursor();
                    let p = self.project.as_ref();
                    let refused = ids.iter().find_map(|id| {
                        let cid = p?.items.iter().find(|i| &i.id == id)?.content_id.clone().unwrap_or_default();
                        self.backend.check_write(&cid, "rank").err()
                    });
                    if let Some(e) = refused {
                        return self.info(e);
                    }
                } else if let Err(e) = self.may_rank() {
                    return self.info(e);
                }
            } else if k.code == KeyCode::Char('u') && k.modifiers.is_empty() {
                // undo: allowed; the changes it makes pass the same checks
            } else if !self.allowed_read_only(k) {
                return self.info(why);
            }
        }
        // Below the divider: issues outside the filters can be edited, not ordered.
        if self.cursor_in_extras() {
            let structural = match k.code {
                KeyCode::Char('J' | 'K' | '-' | ',' | 'n') => true,
                KeyCode::Char(c) if ")!@#$%^&*(".contains(c) => true,
                KeyCode::Char('j' | 'k') => ctrl,
                KeyCode::Up | KeyCode::Down => ctrl || shift,
                _ => false,
            };
            if structural {
                return self.info("Outside the filters — change the filters to reorder or group this issue");
            }
        }
        let before = self.list_cursor;
        self.list_key_inner(k);
        // never rest on the divider line
        if matches!(self.view_rows().get(self.list_cursor), Some(RowRef::Divider)) {
            let n = self.view_rows().len();
            self.list_cursor = if self.list_cursor < before || self.list_cursor + 1 >= n {
                self.list_cursor.saturating_sub(1)
            } else {
                self.list_cursor + 1
            };
        }
    }

    /// Keys that work in read-only mode: moving around, selecting, copying, opening,
    /// and local-only groups. A list of what is allowed, so a key added later is
    /// refused until someone decides it is safe.
    /// Read-only backend with allowed writes: may the focused issue's title change?
    fn may_write_title(&self) -> Result<(), String> {
        if !self.selected.is_empty() {
            return Err("Rename works on one issue: clear the selection first".into());
        }
        let it = self.focused().ok_or("No issue under the cursor")?;
        let cid = it.content_id.as_deref().ok_or("This issue can't be renamed")?;
        self.backend.check_write(cid, "title")
    }

    /// Read-only backend: only title changes that the backend allows, nothing else.
    fn limited_writes_ok(&self, changes: &[Change]) -> Result<(), String> {
        let p = self.project.as_ref().ok_or("not loaded")?;
        for c in changes {
            match c {
                Change::Text { item, body, .. } => {
                    let it = p.items.iter().find(|i| &i.id == item).ok_or("issue vanished")?;
                    if &it.body != body {
                        return Err("Only the title can be changed here, not the description".into());
                    }
                    self.backend.check_write(it.content_id.as_deref().unwrap_or(""), "title")?;
                }
                Change::Move { item, .. }
                | Change::Versions { item, .. }
                | Change::Labels { item, .. }
                | Change::Assignee { item, .. }
                | Change::Status { item, .. } => {
                    let it = p.items.iter().find(|i| &i.id == item).ok_or("issue vanished")?;
                    let field = match c {
                        Change::Move { .. } => "rank",
                        Change::Status { .. } => "status",
                        Change::Versions { .. } => "milestone",
                        Change::Assignee { .. } => "assignee",
                        _ => "labels",
                    };
                    self.backend.check_write(it.content_id.as_deref().unwrap_or(""), field)?;
                }
                _ => return Err(self.read_only.unwrap_or(crate::jira::READ_ONLY).into()),
            }
        }
        Ok(())
    }

    /// Read-only backend with allowed writes: may the issues a move would take (the
    /// selection, else the focused issue) be ranked?
    fn may_rank(&self) -> Result<(), String> {
        self.may_write("rank")
    }

    /// May `field` of the target issues (the selection, else the focused issue) change?
    fn may_write(&self, field: &str) -> Result<(), String> {
        let p = self.project.as_ref().ok_or("not loaded")?;
        let ids: Vec<String> = if self.selected.is_empty() { self.focused_id().into_iter().collect() } else { self.selected.iter().cloned().collect() };
        if ids.is_empty() {
            return Err("No issue under the cursor".into());
        }
        for id in ids {
            let it = p.items.iter().find(|i| i.id == id).ok_or("issue vanished")?;
            self.backend.check_write(it.content_id.as_deref().unwrap_or(""), field)?;
        }
        Ok(())
    }

    /// Display ids of the issues a group of changes touches (in order, once each).
    fn changed_keys(&self, changes: &[Change]) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for c in changes {
            let id = match c {
                Change::Text { item, .. } | Change::Move { item, .. } => item,
                Change::Status { item, .. }
                | Change::Milestone { item, .. }
                | Change::Versions { item, .. }
                | Change::IssueType { item, .. }
                | Change::Labels { item, .. }
                | Change::Assignee { item, .. }
                | Change::Closed { item, .. } => item,
                _ => continue,
            };
            let shown = self.project.as_ref().and_then(|p| p.items.iter().find(|i| &i.id == id)).map(|i| i.display_id()).unwrap_or_else(|| id.clone());
            if !out.contains(&shown) {
                out.push(shown);
            }
        }
        out
    }

    fn allowed_read_only(&self, k: KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let shift = k.modifiers.contains(KeyModifiers::SHIFT);
        let on_sep = self.focused_sep().is_some();
        // Moving only a separator line changes nothing but its local position.
        let sep_only = on_sep && self.selected.is_empty();
        match k.code {
            KeyCode::Up | KeyCode::Down if shift && !ctrl => sep_only,
            KeyCode::Up | KeyCode::Down => !ctrl && !shift,
            KeyCode::Char('J' | 'K') => sep_only && !ctrl,
            KeyCode::Char('j' | 'k') => !ctrl,
            KeyCode::Char('d' | 'u') => ctrl,
            KeyCode::Char('g' | 'G' | 'h' | 'l' | ' ' | 'V' | 'C' | 'y' | 'o') => true,
            KeyCode::Home | KeyCode::End | KeyCode::Left | KeyCode::Right | KeyCode::Enter | KeyCode::Esc => true,
            // separators are local: create, rename, delete
            KeyCode::Char('-') => true,
            KeyCode::Char('x' | 'r') | KeyCode::Delete => on_sep,
            _ => false,
        }
    }

    fn list_key_inner(&mut self, k: KeyEvent) {
        if let Some(RowRef::Section(c, _)) = self.view_rows().get(self.list_cursor).copied() {
            match k.code {
                KeyCode::Char(' ') | KeyCode::Enter => return self.toggle_section(c),
                // a header is not an issue: it can't be moved
                KeyCode::Char('J' | 'K') => return,
                KeyCode::Up | KeyCode::Down if k.modifiers.intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL) => return,
                KeyCode::Char('j' | 'k') if k.modifiers.contains(KeyModifiers::CONTROL) => return,
                _ => {}
            }
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let n = self.view_rows().len();
        let half = (self.list_height / 2).max(1);
        let on_sep = self.focused_sep();
        match k.code {
            KeyCode::Char('k') if ctrl => self.move_to_group_edge(false),
            KeyCode::Char('j') if ctrl => self.move_to_group_edge(true),
            // Shift+↑/↓ = K/J (reorder), Ctrl+↑/↓ = Ctrl+K/J (top/bottom of group)
            KeyCode::Up if ctrl => self.move_to_group_edge(false),
            KeyCode::Down if ctrl => self.move_to_group_edge(true),
            KeyCode::Up if k.modifiers.contains(KeyModifiers::SHIFT) => self.move_focused(false),
            KeyCode::Down if k.modifiers.contains(KeyModifiers::SHIFT) => self.move_focused(true),
            KeyCode::Char('-') => self.separator_key(),
            KeyCode::Char('n') => self.open_new_issue(),
            KeyCode::Char('T') => self.open_popup(PopupKind::Type),
            KeyCode::Char('a' | 'A') if self.read_only.is_none() => self.info("Assigning works with Jira only (so far)"),
            KeyCode::Char('a') => self.open_popup(PopupKind::Assignee),
            KeyCode::Char('A') => self.assign_to_me(),
            KeyCode::Char(',') => {
                if self.focused_id().is_some() || !self.selected.is_empty() {
                    self.group_prefix = true;
                    // preselect the group the cursor is in
                    let rows = self.rows();
                    self.group_cursor = rows[..(self.list_cursor + 1).min(rows.len())]
                        .iter()
                        .filter(|r| matches!(r, RowRef::Sep(_)))
                        .count();
                }
            }
            // Shift+digit on a US layout
            KeyCode::Char(c) if ")!@#$%^&*(".contains(c) => {
                self.move_to_group(")!@#$%^&*(".find(c).unwrap());
            }
            KeyCode::Char('x') | KeyCode::Delete if on_sep.is_some() => self.delete_separator(on_sep.unwrap()),
            KeyCode::Char('r') if on_sep.is_some() => self.rename_separator(on_sep.unwrap()),
            KeyCode::Char('j') | KeyCode::Down => self.list_cursor = (self.list_cursor + 1).min(n.saturating_sub(1)),
            KeyCode::Char('k') | KeyCode::Up => self.list_cursor = self.list_cursor.saturating_sub(1),
            KeyCode::Char('d') if ctrl => self.list_cursor = (self.list_cursor + half).min(n.saturating_sub(1)),
            KeyCode::Char('u') if ctrl => self.list_cursor = self.list_cursor.saturating_sub(half),
            KeyCode::Char('g') | KeyCode::Home => self.list_cursor = 0,
            KeyCode::Char('G') | KeyCode::End => self.list_cursor = n.saturating_sub(1),
            KeyCode::Char('h') | KeyCode::Left => self.focus = self.last_sidebar,
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter => self.focus = Focus::Detail,
            KeyCode::Char(' ') if on_sep.is_some() => {
                // on a separator: select all issues of its group (or unselect if all are)
                let ids = self.group_ids_at_cursor();
                if !ids.is_empty() && ids.iter().all(|id| self.selected.contains(id)) {
                    for id in &ids {
                        self.selected.remove(id);
                    }
                } else {
                    self.selected.extend(ids);
                }
            }
            KeyCode::Char(' ') => {
                if let Some(id) = self.focused_id() {
                    if !self.selected.remove(&id) {
                        self.selected.insert(id);
                    }
                }
                self.list_cursor = (self.list_cursor + 1).min(n.saturating_sub(1));
            }
            KeyCode::Char('V') => {
                let vis = self.visible();
                let ids: Vec<String> = vis.iter().map(|&i| self.item(i).id.clone()).collect();
                if ids.iter().all(|id| self.selected.contains(id)) {
                    for id in ids {
                        self.selected.remove(&id);
                    }
                } else {
                    self.selected.extend(ids);
                }
            }
            KeyCode::Esc => {
                if !self.selected.is_empty() {
                    self.selected.clear();
                } else if !self.search.is_empty() {
                    self.clear_search();
                }
            }
            KeyCode::Char('J') => self.move_focused(true),
            KeyCode::Char('K') => self.move_focused(false),
            KeyCode::Char('d') => self.resolve(false),
            KeyCode::Char('D') => self.open_popup(PopupKind::MilestoneDone),
            KeyCode::Char('x') => self.resolve(true),
            KeyCode::Char('C') => self.copy_markdown(),
            KeyCode::Char('y') => self.copy_url(),
            KeyCode::Char('o') => self.open_browser(),
            KeyCode::Char('m') => self.open_popup(PopupKind::Milestone),
            KeyCode::Char('M') | KeyCode::Char('>') => self.step_milestone(1),
            KeyCode::Char('<') => self.step_milestone(-1),
            KeyCode::Char('t') => self.open_popup(PopupKind::Labels),
            KeyCode::Char('s') => self.open_popup(PopupKind::Status),
            KeyCode::Char('z') => self.open_popup(PopupKind::Size),
            KeyCode::Char('u') => self.undo(),
            KeyCode::Char('r') => self.open_input(InputKind::Rename),
            KeyCode::Char('c') => self.open_input(InputKind::Comment),
            KeyCode::Char('e') => self.open_body_editor(),
            KeyCode::Char('E') => {
                if let Some(it) = self.focused() {
                    if matches!(it.kind, Kind::Issue | Kind::PullRequest) {
                        self.editor_for = Some(it.id.clone());
                    } else {
                        self.error("Only issues and PRs can be edited");
                    }
                }
            }
            _ => {}
        }
    }
}

type Applied = Option<(Change, Vec<RemoteOp>)>;

/// Apply a change locally; return its inverse and the remote ops to sync it.
/// The sync worker: runs the queued ops through the backend strictly in order. After
/// the first error it sends nothing more (each later op is answered with `NOT_SENT`)
/// until the app has reloaded and cleared `stopped`: later ops build on the failed one.
pub async fn sync_worker(
    backend: Arc<dyn Backend>,
    mut op_rx: tokio::sync::mpsc::UnboundedReceiver<RemoteOp>,
    tx: tokio::sync::mpsc::UnboundedSender<Msg>,
    stopped: Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    // placeholder id → real id, for issues created in this session
    let mut ids = HashMap::new();
    while let Some(op) = op_rx.recv().await {
        if stopped.load(Ordering::SeqCst) {
            let _ = tx.send(Msg::OpDone(Err(crate::backend::NOT_SENT.to_string())));
            continue;
        }
        let op = op.translate(&ids);
        let r = if let RemoteOp::CreateIssue { temp_item, temp_content, .. } = &op {
            let r = backend.create_issue(&op).await.map_err(|e| format!("{e:#}"));
            if let Ok(c) = &r {
                ids.insert(temp_item.clone(), c.item_id.clone());
                ids.insert(temp_content.clone(), c.content_id.clone());
            }
            let _ = tx.send(Msg::Created(temp_item.clone(), r.clone()));
            r.map(|_| ())
        } else {
            backend.execute(&op).await.map_err(|e| format!("{e:#}"))
        };
        if r.is_err() {
            stopped.store(true, Ordering::SeqCst);
        }
        let _ = tx.send(Msg::OpDone(r));
    }
}

/// Keys that move issues (and so rank them in the tracker).
fn is_rank_key(k: KeyEvent) -> bool {
    let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
    let shift = k.modifiers.contains(KeyModifiers::SHIFT);
    match k.code {
        KeyCode::Char('J' | 'K' | ',') => !ctrl,
        KeyCode::Char('j' | 'k') => ctrl,
        KeyCode::Up | KeyCode::Down => ctrl || shift,
        KeyCode::Char(c) => ")!@#$%^&*(".contains(c),
        _ => false,
    }
}

/// Is this error a missing connection (network, DNS, timeout) rather than an answer
/// from the tracker? reqwest describes all of those as "error sending request".
pub fn is_offline_error(e: &str) -> bool {
    let e = e.to_lowercase();
    ["error sending request", "dns error", "connection refused", "network is unreachable", "timed out"].iter().any(|m| e.contains(m))
}

/// The moves that produce the order of `rows` for the `moved` issues: each goes after
/// the issue above it. The list is split into segments at status section headers;
/// the first issue of a segment goes directly before the next issue of its segment
/// (= after that issue's predecessor in the project order), so hidden issues and other
/// sections keep their place.
fn placements(p: &Project, rows: &[RowRef], moved: &HashSet<String>) -> Result<Vec<Change>, String> {
    let id_at = |k: usize| match rows[k] {
        RowRef::Item(i) => Some(p.items[i].id.clone()),
        _ => None,
    };
    let mut out = Vec::new();
    let mut prev: Option<String> = None; // issue above, in this segment
    for k in 0..rows.len() {
        if matches!(rows[k], RowRef::Section(..)) {
            prev = None;
            continue;
        }
        let Some(id) = id_at(k) else { continue };
        if moved.contains(&id) {
            let after = match &prev {
                Some(a) => Some(a.clone()),
                None => {
                    // first in its segment: before the next unmoved issue of the segment
                    let next = (k + 1..rows.len())
                        .take_while(|&j| !matches!(rows[j], RowRef::Section(..)))
                        .filter_map(id_at)
                        .find(|x| !moved.contains(x));
                    let Some(next) = next else {
                        prev = Some(id);
                        continue; // nothing unmoved here to place against
                    };
                    let ix = p.index_of(&next).ok_or("issue vanished")?;
                    p.items[..ix].iter().rev().map(|i| i.id.clone()).find(|x| !moved.contains(x))
                }
            };
            out.push(Change::Move { item: id.clone(), after });
        }
        prev = Some(id);
    }
    Ok(out)
}

/// Does the remote version of an issue differ from the shown one in something visible?
/// (Not just `updated`: after an own change both match, and nothing should flash.)
fn visibly_different(a: &Item, b: &Item) -> bool {
    let names = |l: &[Label]| l.iter().map(|x| x.name.clone()).collect::<Vec<_>>();
    a.title != b.title
        || a.body != b.body
        || a.status != b.status
        || a.closed != b.closed
        || a.issue_type != b.issue_type
        || a.priority != b.priority
        || a.assignees != b.assignees
        || a.milestone != b.milestone
        || a.versions != b.versions
        || a.size != b.size
        || names(&a.labels) != names(&b.labels)
}

fn apply_change(p: &mut Project, c: Change) -> Result<Applied, String> {
    let project_id = p.id.clone();
    let idx_of = |p: &Project, id: &str| p.index_of(id).ok_or_else(|| "item vanished".to_string());
    match c {
        Change::Status { item, to } if p.status_field.is_none() && !p.columns.is_empty() => set_column(p, item, to),
        Change::Status { item, to } => set_select(p, item, to, true),
        Change::Size { item, to } => set_select(p, item, to, false),
        Change::Milestone { item, to } => {
            let i = idx_of(p, &item)?;
            let it = &p.items[i];
            if it.milestone == to {
                return Ok(None);
            }
            let cid = it.content_id.clone().ok_or("drafts have no milestone")?;
            let is_pr = match it.kind {
                Kind::Issue => false,
                Kind::PullRequest => true,
                _ => return Err("drafts have no milestone".into()),
            };
            let milestone_id = match &to {
                None => None,
                Some(t) => Some(
                    p.repo(it.repo.as_deref())
                        .and_then(|r| r.milestones.iter().find(|m| &m.title == t))
                        .map(|m| m.id.clone())
                        .ok_or_else(|| format!("milestone '{t}' not in this repo"))?,
                ),
            };
            let old = std::mem::replace(&mut p.items[i].milestone, to);
            Ok(Some((
                Change::Milestone { item, to: old },
                vec![RemoteOp::SetMilestone { content_id: cid, is_pr, milestone_id }],
            )))
        }
        Change::Versions { item, milestone, to } => {
            let i = idx_of(p, &item)?;
            let it = &p.items[i];
            if it.milestone == milestone && it.versions == to {
                return Ok(None);
            }
            let cid = it.content_id.clone().ok_or("drafts have no versions")?;
            let add: Vec<String> = to.iter().filter(|v| !it.versions.contains(v)).cloned().collect();
            let remove: Vec<String> = it.versions.iter().filter(|v| !to.contains(v)).cloned().collect();
            let old_milestone = std::mem::replace(&mut p.items[i].milestone, milestone);
            let old = std::mem::replace(&mut p.items[i].versions, to);
            let ops = if add.is_empty() && remove.is_empty() {
                vec![]
            } else {
                vec![RemoteOp::SetVersions { content_id: cid, add, remove }]
            };
            Ok(Some((Change::Versions { item, milestone: old_milestone, to: old }, ops)))
        }
        Change::Assignee { item, to } => {
            let i = idx_of(p, &item)?;
            let it = &p.items[i];
            if it.assignees.first() == to.as_ref() && it.assignees.len() <= 1 {
                return Ok(None);
            }
            let cid = it.content_id.clone().ok_or("drafts have no assignee")?;
            let old = it.assignees.first().cloned();
            p.items[i].assignees = to.iter().cloned().collect();
            Ok(Some((Change::Assignee { item, to: old }, vec![RemoteOp::SetAssignee { content_id: cid, to }])))
        }
        Change::IssueType { item, to } => {
            let i = idx_of(p, &item)?;
            let it = &p.items[i];
            if it.issue_type == to {
                return Ok(None);
            }
            if it.kind != Kind::Issue {
                return Err("only issues have a type".into());
            }
            let cid = it.content_id.clone().ok_or("issue has no id")?;
            let type_id = match &to {
                None => None,
                Some(t) => Some(
                    p.issue_types
                        .iter()
                        .find(|x| &x.name == t)
                        .map(|x| x.id.clone())
                        .ok_or_else(|| format!("unknown issue type '{t}'"))?,
                ),
            };
            let old = std::mem::replace(&mut p.items[i].issue_type, to);
            Ok(Some((Change::IssueType { item, to: old }, vec![RemoteOp::SetIssueType { content_id: cid, type_id }])))
        }
        Change::Labels { item, to } => {
            let i = idx_of(p, &item)?;
            let it = &p.items[i];
            let cid = it.content_id.clone().ok_or("drafts have no labels")?;
            let repo = p.repo(it.repo.as_deref()).ok_or("unknown repo")?;
            let cur: Vec<String> = it.labels.iter().map(|l| l.name.clone()).collect();
            let add: Vec<&String> = to.iter().filter(|n| !cur.contains(n)).collect();
            let rem: Vec<&String> = cur.iter().filter(|n| !to.contains(n)).collect();
            if add.is_empty() && rem.is_empty() {
                return Ok(None);
            }
            let id_of = |n: &String| repo.labels.iter().find(|l| &l.name == n).map(|l| l.id.clone());
            let mut ops = Vec::new();
            let add_ids: Vec<String> = add.iter().filter_map(|n| id_of(n)).collect();
            let rem_ids: Vec<String> = rem.iter().filter_map(|n| id_of(n)).collect();
            if !add_ids.is_empty() {
                ops.push(RemoteOp::AddLabels { content_id: cid.clone(), label_ids: add_ids });
            }
            if !rem_ids.is_empty() {
                ops.push(RemoteOp::RemoveLabels { content_id: cid, label_ids: rem_ids });
            }
            let new_labels: Vec<Label> = to
                .iter()
                .map(|n| Label {
                    name: n.clone(),
                    color: repo
                        .labels
                        .iter()
                        .find(|l| &l.name == n)
                        .map(|l| l.color.clone())
                        .unwrap_or_default(),
                })
                .collect();
            p.items[i].labels = new_labels;
            Ok(Some((Change::Labels { item, to: cur }, ops)))
        }
        Change::Closed { item, closed, not_planned } => {
            let i = idx_of(p, &item)?;
            let it = &mut p.items[i];
            if it.closed == closed {
                return Ok(None);
            }
            let old_np = it.state_reason.as_deref() == Some("NOT_PLANNED");
            let cid = it.content_id.clone().ok_or("drafts can't be closed")?;
            let is_pr = match it.kind {
                Kind::Issue => false,
                Kind::PullRequest => true,
                _ => return Err("drafts can't be closed".into()),
            };
            it.closed = closed;
            it.state_reason = match (closed, not_planned) {
                (false, _) => Some("REOPENED".into()),
                (true, true) if !is_pr => Some("NOT_PLANNED".into()),
                (true, _) => Some("COMPLETED".into()),
            };
            Ok(Some((
                Change::Closed { item, closed: !closed, not_planned: old_np },
                vec![RemoteOp::SetClosed { content_id: cid, is_pr, closed, not_planned }],
            )))
        }
        Change::Move { item, after } => {
            let i = idx_of(p, &item)?;
            let old_after = if i > 0 { Some(p.items[i - 1].id.clone()) } else { None };
            if old_after == after || after.as_deref() == Some(item.as_str()) {
                return Ok(None);
            }
            let it = p.items.remove(i);
            let pos = match &after {
                None => 0,
                Some(a) => p.index_of(a).map(|x| x + 1).unwrap_or(i),
            };
            p.items.insert(pos, it);
            let before_id = p.items.get(pos + 1).map(|x| x.id.clone());
            Ok(Some((
                Change::Move { item: item.clone(), after: old_after },
                vec![RemoteOp::Move { project_id, item_id: item, after_id: after, before_id }],
            )))
        }
        Change::MilestoneOpen { title, open } => {
            let mut ops = Vec::new();
            for r in p.repos.iter_mut() {
                for m in r.milestones.iter_mut().filter(|m| m.title == title && m.open != open) {
                    if m.number == 0 {
                        return Err("milestone number unknown — press R to refresh first".into());
                    }
                    m.open = open;
                    ops.push(RemoteOp::SetMilestoneOpen { repo: r.name.clone(), number: m.number, open });
                }
            }
            if ops.is_empty() {
                return Ok(None);
            }
            Ok(Some((Change::MilestoneOpen { title, open: !open }, ops)))
        }
        Change::Text { item, title, body } => {
            let i = idx_of(p, &item)?;
            let it = &mut p.items[i];
            let cid = it.content_id.clone().ok_or("can't edit this item")?;
            let is_pr = it.kind == Kind::PullRequest;
            let old_t = std::mem::replace(&mut it.title, title.clone());
            let old_b = std::mem::replace(&mut it.body, body.clone());
            Ok(Some((
                Change::Text { item, title: old_t, body: old_b },
                vec![RemoteOp::UpdateText { content_id: cid, is_pr, title, body }],
            )))
        }
    }
}

/// A board without a status field (Jira): the issue moves into a column; the backend
/// finds the workflow transition. Closed follows the column's role.
fn set_column(p: &mut Project, item: String, to: Option<String>) -> Result<Applied, String> {
    let to = to.ok_or("an issue on a board is always in a column")?;
    let role = p.columns.iter().find(|c| c.name == to).map(|c| c.role).ok_or_else(|| format!("the board has no column \"{to}\""))?;
    let i = p.index_of(&item).ok_or("item vanished")?;
    let it = &mut p.items[i];
    if it.status.as_deref() == Some(to.as_str()) {
        return Ok(None);
    }
    let cid = it.content_id.clone().ok_or("this item can't move")?;
    let old = std::mem::replace(&mut it.status, Some(to.clone()));
    it.closed = role == Role::Closed;
    Ok(Some((Change::Status { item, to: old }, vec![RemoteOp::Transition { content_id: cid, to }])))
}

fn set_select(p: &mut Project, item: String, to: Option<String>, status: bool) -> Result<Applied, String> {
    let field = if status { &p.status_field } else { &p.size_field };
    let name = if status { "Status" } else { "Size" };
    let field = field.as_ref().ok_or_else(|| format!("project has no {name} field"))?;
    let option_id = match &to {
        None => None,
        Some(n) => Some(field.option_id(n).ok_or_else(|| format!("no {name} option '{n}'"))?),
    };
    let field_id = field.id.clone();
    let i = p.index_of(&item).ok_or("item vanished")?;
    let slot = if status { &mut p.items[i].status } else { &mut p.items[i].size };
    if *slot == to {
        return Ok(None);
    }
    let old = std::mem::replace(slot, to);
    let inv = if status {
        Change::Status { item: item.clone(), to: old }
    } else {
        Change::Size { item: item.clone(), to: old }
    };
    Ok(Some((
        inv,
        vec![RemoteOp::SetSelect { project_id: p.id.clone(), item_id: item, field_id, option_id }],
    )))
}

/// Issue state and project Status disagree (e.g. open but Status Done,
/// or closed but still Todo).
pub fn is_mismatch(it: &Item) -> bool {
    if !matches!(it.kind, Kind::Issue | Kind::PullRequest) {
        return false;
    }
    let done_status = matches!(it.status.as_deref(), Some("Done") | Some("Closed"));
    done_status != it.closed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            content_id: Some(format!("C_{id}")),
            kind: Kind::Issue,
            number: Some(id.bytes().map(|b| b as u64).sum()),
            title: id.into(),
            body: String::new(),
            url: None,
            repo: Some("o/r".into()),
            closed: false,
            state_reason: None,
            milestone: Some("v1".into()),
            issue_type: None,
            labels: vec![],
            assignees: vec![],
            author: None,
            status: Some("Todo".into()),
            size: None,
            parent: None,
            sub_issues: None,
            comment_count: 0,
            updated_at: String::new(),
            created_at: String::new(),
            key: None,
            priority: None,
            versions: Vec::new(),
            status_name: None,
            rank: None,
        }
    }

    /// App with fake data; remote ops go into a channel nobody executes.
    fn app(ids: &[&str]) -> (App, tokio::runtime::Runtime) {
        let dir = std::env::temp_dir().join(format!("gp-test-{}", std::process::id()));
        unsafe { std::env::set_var("XDG_CACHE_HOME", &dir) };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (msg_tx, _m) = tokio::sync::mpsc::unbounded_channel();
        let (op_tx, op_rx) = tokio::sync::mpsc::unbounded_channel();
        OPS.with(|o| *o.borrow_mut() = Some(op_rx));
        std::mem::forget(_m);
        static N: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
        let num = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // own project number per test → own separator/state files (tests run in parallel)
        let backend = crate::github::GitHub::new(crate::github::Client::new("x".into()), "test-org".into(), num);
        let mut a = App::new(Arc::new(backend), Default::default(), rt.handle().clone(), msg_tx, op_tx);
        a.project = Some(Project {
            id: "P".into(),
            title: "t".into(),
            status_field: None,
            size_field: None,
            repos: vec![crate::model::RepoMeta {
                id: "R".into(),
                name: "o/r".into(),
                milestones: ["v1", "v2"]
                    .iter()
                    .enumerate()
                    .map(|(k, t)| crate::model::Milestone { id: format!("M{k}"), title: t.to_string(), open: true, number: k as u64 + 1 })
                    .collect(),
                labels: vec![],
            }],
            items: ids.iter().map(|i| item(i)).collect(),
            viewer: String::new(),
            issue_types: vec![],
            ..Default::default()
        });
        a.seps = SeparatorFile::default();
        a.cursors.clear();
        (a, rt)
    }

    fn sep(a: &mut App, id: u64, before: Option<&str>, name: &str) {
        a.seps.list.push(Separator { id, before: before.map(String::from), name: name.into() });
        a.seps.next_id = a.seps.next_id.max(id);
    }

    fn layout(a: &App) -> String {
        a.rows()
            .iter()
            .map(|&r| match r {
                RowRef::Item(i) => a.item(i).id.clone(),
                RowRef::Sep(s) => format!("[{}]", a.sep(s).unwrap().name),
                RowRef::Section(c, n) => format!("<{} {n}>", a.project.as_ref().unwrap().columns[c].name),
                _ => "?".into(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn focus(a: &mut App, id: &str) {
        a.list_cursor = a.rows().iter().position(|&r| matches!(r, RowRef::Item(i) if a.item(i).id == id)).unwrap();
    }

    #[test]
    fn move_down_to_group_lands_on_top_without_duplicates() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F", "G"]);
        sep(&mut a, 1, Some("C"), "g1");
        sep(&mut a, 2, Some("F"), "maybe");
        assert_eq!(layout(&a), "A B [g1] C D E [maybe] F G");
        focus(&mut a, "D");
        a.move_to_group(2);
        assert_eq!(layout(&a), "A B [g1] C E [maybe] D F G");
        // D was screen row 4, lands on row 6 → glides
        assert_eq!(a.anim.as_ref().map(|x| x.items.clone()), Some(vec![("D".to_string(), 4)]));
    }

    #[test]
    fn move_down_to_empty_last_group() {
        let (mut a, _rt) = app(&["A", "B", "C", "D"]);
        sep(&mut a, 1, Some("C"), "g1");
        sep(&mut a, 2, None, "maybe");
        assert_eq!(layout(&a), "A B [g1] C D [maybe]");
        focus(&mut a, "C");
        a.move_to_group(2);
        assert_eq!(layout(&a), "A B [g1] D [maybe] C");
    }

    /// Regression: an item listed twice (GitHub pagination overlap) made its
    /// separator show twice, and moving into that group looked like a copy.
    #[test]
    fn duplicated_item_shows_once_with_one_separator() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E"]);
        let dup = a.project.as_ref().unwrap().items[3].clone(); // "D"
        a.project.as_mut().unwrap().items.insert(1, dup);
        sep(&mut a, 1, Some("D"), "maybe");
        // shown once (first copy wins), one separator
        assert_eq!(layout(&a), "A [maybe] D B C E");
        assert_eq!(crate::model::dedup_items(&mut a.project.as_mut().unwrap().items), 1);
        assert_eq!(layout(&a), "A [maybe] D B C E");
        focus(&mut a, "A");
        a.move_to_group(1);
        assert_eq!(layout(&a), "[maybe] A D B C E");
    }

    #[test]
    fn moves_start_animation_both_directions() {
        for (from, bottom) in [("B", true), ("F", false)] {
            let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F", "G"]);
            focus(&mut a, from);
            a.move_to_group_edge(bottom);
            let anim = a.anim.as_ref().map(|x| x.items.clone());
            println!("{from} bottom={bottom}: {} anim={anim:?}", layout(&a));
            assert!(anim.is_some(), "no animation when moving {}", if bottom { "down" } else { "up" });
        }
    }

    /// Render mid-glide: a move into a group far below must stay visible on screen,
    /// sliding toward the bottom edge.
    #[test]
    fn glide_into_offscreen_group_is_visible() {
        let names: Vec<String> = (0..60).map(|i| format!("Issue{i:02}")).collect();
        let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
        let (mut a, _rt) = app(&refs);
        sep(&mut a, 1, Some("Issue55"), "maybe");
        focus(&mut a, "Issue03");
        a.move_to_group(1);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
        let mut rows_seen = vec![];
        for ms in [20u64, 60, 120, 200] {
            a.anim.as_mut().unwrap().start = Instant::now() - Duration::from_millis(ms);
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let row = (0..20u16).find(|&y| {
                let line: String = (0..120u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                line.contains("Issue03")
            });
            rows_seen.push((ms, row));
        }
        println!("{rows_seen:?}");
        assert!(rows_seen.iter().all(|(_, r)| r.is_some()), "glide not visible: {rows_seen:?}");
        let ys: Vec<u16> = rows_seen.iter().map(|(_, r)| r.unwrap()).collect();
        assert!(ys.windows(2).all(|w| w[0] <= w[1]) && ys[0] < ys[3], "not moving down: {ys:?}");
    }

    #[test]
    fn edit_flashes_entry_the_issue_moved_into() {
        let (mut a, _rt) = app(&["A", "B"]);
        a.apply_group(vec![Change::Closed { item: "A".into(), closed: true, not_planned: false }], false);
        assert!(a.flash_t().is_some());
        assert!(a.flash.contains(&(Focus::State, "Closed".to_string())), "{:?}", a.flash);
        assert!(!a.flash.iter().any(|(_, l)| l == "Open"), "{:?}", a.flash);
    }

    #[test]
    fn landed_issue_fades_out() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F", "G", "H"]);
        sep(&mut a, 1, Some("C"), "g1");
        focus(&mut a, "H");
        a.move_to_group(0); // up to the end of the ungrouped issues → visible
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
        let mut bgs = vec![];
        for ms in [400u64, 1000, 1900] {
            a.anim.as_mut().unwrap().start = Instant::now() - Duration::from_millis(ms);
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let bg = (0..20u16).find_map(|y| {
                let line: String = (0..120u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                line.find(" H ").map(|_| {
                    let x = (0..120u16).find(|&x| buf[(x, y)].symbol() == "H" && buf[(x + 1, y)].symbol() == " " && x > 30).unwrap();
                    buf[(x, y)].bg
                })
            });
            bgs.push((ms, bg));
        }
        let lum = |c: Option<ratatui::style::Color>| match c {
            Some(ratatui::style::Color::Rgb(r, g, b)) => r as u32 + g as u32 + b as u32,
            other => panic!("unexpected bg {other:?}: {bgs:?}"),
        };
        let (l0, l1, l2) = (lum(bgs[0].1), lum(bgs[1].1), lum(bgs[2].1));
        assert!(l0 > l1 && l1 > l2, "highlight should fade: {bgs:?}");
        assert_eq!(bgs[2].1, Some(crate::theme::BASE), "fully faded after landing: {bgs:?}");
        assert!(!a.animating());
    }

    /// Ctrl+J / Ctrl+K: the moved issue keeps the cursor and is scrolled into view.
    #[test]
    fn ctrl_jk_keeps_the_moved_issue_focused() {
        let names: Vec<String> = (0..60).map(|n| format!("Issue{n:02}x")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let (mut a, _rt) = app(&refs);
        a.focus = Focus::List;
        focus(&mut a, "Issue03x");
        let ctrl = |c: char| KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL);
        let visible = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 20)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..20u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
        };
        visible(&mut a);
        a.on_key(ctrl('j'));
        assert_eq!(a.focused().unwrap().title, "Issue03x");
        let order: Vec<String> = a.view_rows().iter().filter_map(|&r| match r { RowRef::Item(i) => Some(a.item(i).title.clone()), _ => None }).collect();
        assert_eq!(order.last().unwrap(), "Issue03x");
        assert!(visible(&mut a).contains("Issue03x"), "scrolled to the moved issue");
        a.on_key(ctrl('k'));
        assert_eq!(a.focused().unwrap().title, "Issue03x");
        let s = visible(&mut a);
        assert!(s.contains("Issue03x") && s.contains("Issue00x"), "{s}");
    }

    /// Sidebar: `-` folds a panel to one title line with the focused issue's values;
    /// focused it opens; `-` there unfolds it. Labels is the last panel (5).
    #[test]
    fn sidebar_panels_fold() {
        let (mut a, _rt) = app(&["A", "B"]);
        a.project.as_mut().unwrap().items[0].closed = true;
        a.focus = Focus::List;
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        let side = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..30u16).map(|y| (0..34u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().trim_end().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(SIDEBAR[4], Focus::Labels);
        let all = a.entries(Focus::State).iter().position(|e| e.label == "All").unwrap();
        a.cursors.insert(Focus::State, all);
        focus(&mut a, "A");
        a.on_key(k('3'));
        assert_eq!(a.focus, Focus::State);
        a.on_key(k('-'));
        assert_eq!(a.focus, Focus::List, "folding goes back to the list");
        let s = side(&mut a);
        println!("{}", s.join("\n"));
        let line = s.iter().find(|l| l.contains("State")).unwrap();
        assert!(line.contains("▸State: Closed") && line.trim_end_matches(['│', ' ']).ends_with("═3"), "{line}");
        assert!(!s.iter().any(|l| l.contains("Open ")), "no State entries while folded");
        assert!(line.contains('═'), "a folded panel has a double line");
        // two folded panels: no blank line between them, one after the last
        a.collapsed.insert(Focus::Type);
        let s = side(&mut a);
        let at = |name: &str| s.iter().position(|l| l.contains(name)).unwrap();
        assert_eq!(at("▸Type"), at("▸State") + 1, "{s:?}");
        assert!(s[at("▸Type") + 1].trim_end_matches(['│', ' ']).is_empty() && s[at("▸Type") + 2].contains("Labels"), "{s:?}");
        a.collapsed.remove(&Focus::Type);
        a.on_key(k('3'));
        let s = side(&mut a);
        assert!(s.iter().any(|l| l.contains("Open")), "focused: open");
        assert!(s.iter().any(|l| l.contains("▾State")) && !s.iter().any(|l| l.contains("▸State")), "{s:?}");
        a.on_key(k('-'));
        assert!(!a.collapsed.contains(&Focus::State));
        // a click on the title line folds and unfolds
        let click = |a: &mut App| {
            side(a);
            let (_, section, _, _) = *a.hits.sidebar.iter().find(|h| h.0 == Focus::State).unwrap();
            a.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: section.x + 3, row: section.y, modifiers: KeyModifiers::NONE });
        };
        a.focus = Focus::List;
        click(&mut a);
        assert!(a.collapsed.contains(&Focus::State) && a.focus == Focus::List);
        click(&mut a);
        assert!(!a.collapsed.contains(&Focus::State) && a.focus == Focus::State);
    }

    /// A title prefix naming the issue's labels ("Summary: …") is found (case, spaces,
    /// `-` and `_` ignored; every part of `A/B:` must be a label) and drawn in the
    /// accent color, like those labels, which come first in the labels column.
    #[test]
    fn title_prefix_names_labels() {
        use crate::ui::title_prefix_labels as tp;
        let labs = |names: &[&str]| names.iter().map(|n| Label { name: n.to_string(), color: String::new() }).collect::<Vec<_>>();
        let l = labs(&["Design", "Summary", "Admintool", "NationalCodes", "MAN-Code"]);
        assert_eq!(tp("Summary: Link step 2", &l), Some((8, vec!["Summary".into()])));
        assert_eq!(tp("Admin Tool: Improve landing", &l).unwrap().1, ["Admintool"]);
        assert_eq!(tp("Admintool/NationalCodes: Options", &l).unwrap().1, ["Admintool", "NationalCodes"]);
        assert_eq!(tp("man code: re-evaluate", &l).unwrap().1, ["MAN-Code"]);
        assert_eq!(tp("Admintool/Printing: x", &l), None, "every part must be a label");
        assert_eq!(tp("Printing: flags", &l), None);
        assert_eq!(tp("Summary without colon", &l), None);
        assert_eq!(tp("Summary:no space", &l), None);
        // on screen: the prefix and the label share the accent color
        let (mut a, _rt) = app(&["Summary: Link families", "Plain title"]);
        a.project.as_mut().unwrap().items[0].labels = labs(&["Design", "Summary"]);
        a.focus = Focus::List;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(200, 20)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        // the list row: it holds the title and the labels column
        let (y, row) = (0..20u16)
            .map(|y| (y, (0..200u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()))
            .find(|(_, r)| r.contains("Summary Design"))
            .expect("labels column");
        let col = |text: &str| row[..row.find(text).unwrap()].chars().count() as u16;
        let (x, lx, ly) = (col("Summary: Link"), col("Summary Design"), y);
        assert_eq!(buf[(x, y)].fg, buf[(lx, ly)].fg, "prefix and label: one color");
        assert_ne!(buf[(x + 9, y)].fg, buf[(x, y)].fg, "the rest of the title keeps its color");
    }

    /// Detail panel: field names right-aligned; many labels wrap in the value column,
    /// whole labels only.
    #[test]
    fn detail_labels_wrap_in_the_value_column() {
        let (mut a, _rt) = app(&["A"]);
        let names = ["Admintool", "BigFeature", "Design", "NationalCodes", "NeedsDesign", "UX-Roundtable", "Printing", "Settings"];
        a.project.as_mut().unwrap().items[0].labels = names.iter().map(|n| Label { name: n.to_string(), color: String::new() }).collect();
        a.focus = Focus::List;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(130, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let rows: Vec<String> = (0..30u16).map(|y| (0..130u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        let first = rows.iter().position(|r| r.contains("Labels ")).unwrap();
        // the name column starts 3 left of "Labels" (names are right-aligned in 9)
        let x = rows[first][..rows[first].find("Labels").unwrap()].chars().count() + 6 - 9;
        let value_x = x + 11;
        let mut seen = Vec::new();
        for r in &rows[first..] {
            let chars: Vec<char> = r.chars().collect();
            let rest: String = chars[x.min(chars.len())..].iter().collect();
            let (name, values) = rest.split_at(11.min(rest.len()));
            if !seen.is_empty() && !name.trim().is_empty() {
                break; // the next field
            }
            let words: Vec<String> = values.split_whitespace().filter(|w| names.contains(w)).map(String::from).collect();
            if words.is_empty() {
                break;
            }
            assert!(name.trim().is_empty() || name.trim() == "Labels", "{r}");
            let _ = value_x;
            seen.extend(words);
        }
        assert_eq!(seen.len(), names.len(), "every label whole: {seen:?}");
        // the labels start in the value column on every line; the name ends right before it
        let label_rows: Vec<&String> = rows[first..].iter().take_while(|r| names.iter().any(|n| r.contains(n))).collect();
        assert!(label_rows.len() > 1, "it does wrap here");
        for r in &label_rows {
            let c: Vec<char> = r.chars().collect();
            assert!(c[value_x] != ' ' && c[value_x - 1] == ' ' && c[value_x - 2] == ' ', "{r}");
        }
        let c: Vec<char> = rows[first].chars().collect();
        assert_eq!(c[value_x - 3], 's', "\"Labels\", two spaces, then the values: {}", rows[first]);
        // the longest name ("Milestone") starts the column
        let ms = rows.iter().find(|r| r.contains("Milestone  ")).unwrap();
        assert_eq!(ms[..ms.find("Milestone  ").unwrap()].chars().count(), x, "{ms}");
    }

    /// Search words are marked in the cursor row too (its background no longer covers
    /// them) and in the detail panel (title, description).
    #[test]
    fn search_marks_in_cursor_row_and_detail() {
        let (mut a, _rt) = app(&["Improve display of tire-check result", "Other"]);
        a.project.as_mut().unwrap().items[0].body = "The integrated tire-check".into();
        a.focus = Focus::List;
        a.search = "tire".into();
        focus(&mut a, "Improve display of tire-check result");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 24)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let mark = crate::ui::search_mark_bg();
        let marked: Vec<(u16, u16)> = (0..24u16)
            .flat_map(|y| (0..160u16).map(move |x| (x, y)))
            .filter(|&(x, y)| buf[(x, y)].bg == mark && buf[(x, y)].symbol() == "t")
            .collect();
        let detail_x = 100;
        assert!(marked.iter().any(|&(x, _)| x < detail_x), "the cursor row: {marked:?}");
        let in_detail = marked.iter().filter(|&&(x, _)| x >= detail_x).count();
        assert!(in_detail >= 2, "detail title and description: {marked:?}");
    }

    /// Wrapped list items and quotes in the detail panel: continuation lines start under
    /// the item's text (quotes repeat their bar); words stay whole.
    #[test]
    fn detail_lists_wrap_with_hanging_indent() {
        let md = "- first item that is long enough to wrap\n  - nested item that wraps around too\n1. numbered entry that also wraps\n> a quote that is long enough\nplain";
        let rows: Vec<String> = crate::ui::hang_wrap(crate::ui::markdown(md), 20)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect();
        let rows: Vec<&str> = rows.iter().map(|r| r.trim_end()).collect();
        assert_eq!(
            rows,
            [
                "• first item that is",
                "  long enough to",
                "  wrap",
                "  • nested item that",
                "    wraps around too",
                "1. numbered entry",
                "   that also wraps",
                "▎ a quote that is",
                "▎ long enough",
                "plain",
            ]
        );
    }

    /// Links in the detail panel: shortened to the domain, underlined, a copy icon after
    /// them. A link to an issue of the project reads "#2: title"; clicking it shows that
    /// issue in the list (its folded section opens). Works for two made-up projects.
    #[test]
    fn detail_links_short_and_clickable() {
        for (host, key, park) in [("jira.example.com", "PROJ-2", "Parked"), ("tracker.example.org", "OPS-2", "Someday")] {
            let (mut a, _rt) = app(&["Host", "Other"]);
            let url = format!("https://{host}/browse/{key}");
            {
                let p = a.project.as_mut().unwrap();
                p.columns = vec![
                    Column { name: "Todo".into(), role: Role::Active },
                    Column { name: park.into(), role: Role::Muted },
                ];
                let mut t = item("Target");
                t.key = Some(key.into());
                t.url = Some(url.clone());
                t.title = "Second issue".into();
                t.status = Some(park.into());
                p.items.push(t);
                p.items[0].body = format!(
                    "Figma\n\n<https://www.figma.com/design/abc/x?node-id=1-2&t=z>\n\nSee {url}?focusedCommentId=5 and [the docs](https://example.org/x)."
                );
            }
            a.focus = Focus::List;
            focus(&mut a, "Host");
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(200, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let d = a.hits.detail;
            let text: String = (d.top()..d.bottom())
                .map(|y| (d.left()..d.right()).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
                .collect();
            assert!(text.contains("figma.com/…") && !text.contains("https://"), "{text}");
            assert!(text.contains("#2: Second issue") && text.contains("the docs"), "{text}");
            let links = a.hits.links.clone();
            let figma = "https://www.figma.com/design/abc/x?node-id=1-2&t=z".to_string();
            assert!(links.iter().any(|(_, l)| *l == LinkAction::Open(figma.clone())), "{links:?}");
            assert!(links.iter().any(|(_, l)| *l == LinkAction::Copy(figma.clone())), "{links:?}");
            assert!(links.iter().any(|(_, l)| *l == LinkAction::Open("https://example.org/x".into())), "{links:?}");
            // the issue link: a click shows it, its folded section opens
            let (r, _) = links.iter().find(|(_, l)| *l == LinkAction::Reveal("Target".into())).cloned().expect("issue link");
            assert!(!a.rows().iter().any(|&r| matches!(r, RowRef::Item(i) if a.item(i).id == "Target")), "folded before");
            a.on_mouse(MouseEvent { kind: MouseEventKind::Down(MouseButton::Left), column: r.x, row: r.y, modifiers: KeyModifiers::NONE });
            assert_eq!(a.focused().map(|i| i.id.as_str()), Some("Target"));
            assert_eq!(a.focus, Focus::List);
        }
        assert_eq!(crate::ui::short_url("https://example.org"), "example.org");
        assert_eq!(crate::ui::short_url("http://www.example.org/"), "example.org");
        assert_eq!(crate::ui::short_url("https://example.org?q=1"), "example.org/…");
    }

    /// Up/down in text boxes keep the screen column, also across a shorter line, and
    /// work in the title box too (by wrapped line).
    #[test]
    fn text_box_up_down_keep_the_column() {
        let mut t = TextInput::new("abcdefghij\nxy\n0123456789");
        t.cursor = 7; // under 'h'
        t.down_visual(40);
        assert_eq!(t.cursor, 13, "end of the short line");
        t.down_visual(40);
        assert_eq!(t.chars[t.cursor], '7', "the column comes back");
        t.up_visual(40);
        t.up_visual(40);
        assert_eq!(t.cursor, 7);
        // another move forgets the column
        t.down_visual(40);
        t.key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        t.down_visual(40);
        assert_eq!(t.chars[t.cursor], '1');
        // wrapped rows: "one two " / "three"
        let mut t = TextInput::new("one two three");
        t.cursor = 2;
        t.down_visual(8);
        assert_eq!(t.chars[t.cursor], 'r');
        t.up_visual(8);
        assert_eq!(t.cursor, 2);

        let (mut a, _rt) = app(&["A long title that wraps in the box"]);
        a.focus = Focus::List;
        a.input = Some(InputPopup { body: TextInput::new(""), in_body: false, kind: InputKind::Rename, item_id: "x".into(), title: String::new(), input: TextInput::new("one two three") });
        a.input_wrap = 8;
        a.input.as_mut().unwrap().input.cursor = 10;
        a.on_key(KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        assert_eq!(a.input.as_ref().unwrap().input.cursor, 2, "title box: up a wrapped row");
    }

    /// The first issue of an empty project (a new one): goes into the project's
    /// repository, no crash on the empty list.
    #[test]
    fn new_issue_in_an_empty_project() {
        let (mut a, _rt) = app(&["A"]);
        a.project.as_mut().unwrap().items.clear();
        a.focus = Focus::List;
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("First idea");
        a.on_key(KeyEvent::from(KeyCode::Enter));
        let ops = sent_ops();
        assert_eq!(ops.len(), 1, "{ops:?}");
        assert!(ops[0].contains("First idea") && ops[0].contains("repo_id: \"R\""), "{}", ops[0]);
        assert_eq!(a.focused().map(|i| i.title.as_str()), Some("First idea"));
    }

    /// The editor wraps at spaces; only a word longer than a row is split.
    #[test]
    fn editor_wraps_at_words() {
        let rows = |t: &str, w: usize| -> Vec<String> {
            let c: Vec<char> = t.chars().collect();
            wrap_rows(&c, w).iter().map(|&(s, e, _)| c[s..e].iter().collect()).collect()
        };
        assert_eq!(rows("the option tree is used", 12), ["the option ", "tree is used"]);
        assert_eq!(rows("the option tree is used", 11), ["the option ", "tree is ", "used"]);
        assert_eq!(rows("exactly ten and more", 10), ["exactly ", "ten and ", "more"]);
        assert_eq!(rows("abcdefghij klm", 10), ["abcdefghij ", "klm"], "a space at the edge hangs");
        assert_eq!(rows("abcdefghijklmnop qr", 10), ["abcdefghij", "klmnop qr"], "a long word is split");
        assert_eq!(rows("ab\ncd ef", 4), ["ab", "cd ", "ef"]);
        assert_eq!(rows("", 4), [""]);
    }

    #[test]
    fn cursor_moves_by_wrapped_lines() {
        // width 10: "aaaaaaaaaa|bbbbbbbbbb|ccc" then "\n" "dd"
        let mut t = TextInput::new(&format!("{}{}ccc\ndd", "a".repeat(10), "b".repeat(10)));
        t.cursor = 3; // in the a's
        t.down_visual(10);
        assert_eq!(t.cursor, 13, "into the b's, same column");
        t.down_visual(10);
        assert_eq!(t.cursor, 23, "c row is short → clamp to its end");
        t.down_visual(10);
        assert_eq!(t.cursor, 26, "next logical line 'dd', clamped");
        t.up_visual(10);
        assert_eq!(t.cursor, 23, "column 3 kept across the short line");
        t.up_visual(10);
        assert_eq!(t.cursor, 13);
        t.cursor = 15;
        t.up_visual(10);
        assert_eq!(t.cursor, 5);
        t.up_visual(10);
        assert_eq!(t.cursor, 0, "top row → start");
    }

    thread_local! {
        static OPS: std::cell::RefCell<Option<tokio::sync::mpsc::UnboundedReceiver<RemoteOp>>> = const { std::cell::RefCell::new(None) };
    }

    /// Remote operations queued so far (drains the queue).
    /// Loads a real Jira scope (read-only: GET requests only) and renders it.
    /// LS_LIVE_JIRA=<folder with a .lazyissue.toml>; the token as for the app.
    #[test]
    fn live_jira_load_and_render() {
        let Ok(dir) = std::env::var("LS_LIVE_JIRA") else { return };
        let l = crate::config::find(std::path::Path::new(&dir)).unwrap().expect("no config file");
        let crate::config::Target::Jira(cfg) = l.target else { panic!("not a Jira config") };
        let backend = crate::jira::Jira::new(cfg, crate::jira::get_token().unwrap());
        let t = std::time::Instant::now();
        let p = _rt_block(backend.load()).unwrap();
        println!("loaded {} issues in {:.1}s; warnings: {:?}", p.items.len(), t.elapsed().as_secs_f32(), p.warnings);
        // a new issue, prepared only (createmeta is read; nothing is sent)
        let repo = &p.repos[0];
        let ms = repo.milestones.iter().find(|m| m.open).map(|m| m.id.clone());
        let new = |milestone_id: Option<String>, issue_type_id: Option<String>| RemoteOp::CreateIssue {
            temp_item: "tmp:item:1".into(),
            temp_content: "tmp:content:1".into(),
            repo_id: repo.id.clone(),
            title: "lazyissue preview (never sent)".into(),
            body: "Some **text**".into(),
            milestone_id,
            issue_type_id,
            label_ids: vec![],
            project_id: String::new(),
            status: None,
            after_id: p.items.first().map(|i| i.id.clone()),
            section: None,
        };
        println!("create preview: {:?}", backend.preview_create(&new(None, None)).map(|f| f.to_string()));
        println!("create preview with milestone: {:?}", backend.preview_create(&new(ms, None)).map(|f| f["fixVersions"].to_string()));
        for t in &p.issue_types {
            println!("create preview as {}: {:?}", t.name, backend.preview_create(&new(None, Some(t.id.clone()))).map(|f| f["issuetype"].to_string()));
        }
        // into each active section from the first issue of another section: the transition
        for c in p.columns.iter().filter(|c| c.role == crate::model::Role::Active) {
            if let Some(it) = p.items.iter().find(|i| i.status.as_deref() != Some(c.name.as_str()) && !i.closed) {
                let key = it.key.clone().unwrap_or_default();
                println!("transition {key} ({:?}) → {}: {:?}", it.status, c.name, backend.preview_transition(&key, &c.name));
            }
        }
        let (known, ambiguous, me) = backend.people_summary(&p.viewer);
        let assignees: std::collections::HashSet<&String> = p.items.iter().flat_map(|i| &i.assignees).collect();
        println!("people: {known} known, {ambiguous} ambiguous, viewer known: {me}, {} distinct assignees", assignees.len());
        // milestones: each one with its paired version (or refused)
        let ms = p.milestones();
        let refused: Vec<String> = ms.iter().filter_map(|(m, _)| backend.versions_after("", &[], Some(m)).err()).collect();
        println!("milestones: {}, settable: {}, refused: {refused:?}", ms.len(), ms.len() - refused.len());
        if let Some(it) = p.items.iter().find(|i| i.versions.len() > 1) {
            let next = ms.iter().rev().find(|(m, _)| Some(m) != it.milestone.as_ref()).map(|(m, _)| m.as_str());
            println!("example: {:?} → {next:?} gives {:?}", it.versions, backend.versions_after("", &it.versions, next));
        }
        // rank values: loaded for every issue, and their string order is Jira's order
        let ranks: Vec<&str> = p.items.iter().filter_map(|i| i.rank.as_deref()).collect();
        println!("rank values: {} of {}, sorted: {}", ranks.len(), p.items.len(), ranks.windows(2).all(|w| w[0] <= w[1]));
        let t = std::time::Instant::now();
        let d = _rt_block(backend.poll(60, true)).unwrap().expect("Jira supports polling");
        println!(
            "poll: {} changed in the last hour, {} keys in scope, {} rank values, too many: {}, {:.2}s",
            d.changed.len(),
            d.keys.as_ref().map_or(0, Vec::len),
            d.ranks.as_ref().map_or(0, Vec::len),
            d.too_many,
            t.elapsed().as_secs_f32()
        );
        assert_eq!(d.keys.as_ref().map(Vec::len), Some(p.items.len()), "keys match the full load");
        let (mut a, _rt) = app(&["A"]);
        a.display = l.display;
        a.read_only = backend.read_only();
        a.project = Some(p);
        a.cursors.clear();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(170, 45)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        for y in 0..45u16 {
            let line: String = (0..170u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
            println!("{}", line.trim_end());
        }
    }

    fn _rt_block<T>(f: crate::backend::BoxFut<'_, T>) -> anyhow::Result<T> {
        tokio::runtime::Runtime::new().unwrap().block_on(f)
    }

    /// Read-only mode (Jira): no key may change anything, locally or remotely.
    #[test]
    fn read_only_refuses_every_edit_key() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        a.read_only = Some(crate::jira::READ_ONLY);
        focus(&mut a, "B");
        let before = layout(&a);
        let titles: Vec<String> = a.project.as_ref().unwrap().items.iter().map(|i| format!("{}{:?}{}", i.title, i.milestone, i.closed)).collect();
        let k = |c: KeyCode, m: KeyModifiers| KeyEvent::new(c, m);
        let none = KeyModifiers::NONE;
        let keys = [
            k(KeyCode::Char('J'), KeyModifiers::SHIFT),
            k(KeyCode::Char('K'), KeyModifiers::SHIFT),
            k(KeyCode::Char('j'), KeyModifiers::CONTROL),
            k(KeyCode::Char('k'), KeyModifiers::CONTROL),
            k(KeyCode::Down, KeyModifiers::SHIFT),
            k(KeyCode::Up, KeyModifiers::CONTROL),
            k(KeyCode::Char('d'), none),
            k(KeyCode::Char('D'), KeyModifiers::SHIFT),
            k(KeyCode::Char('x'), none),
            k(KeyCode::Char('m'), none),
            k(KeyCode::Char('M'), KeyModifiers::SHIFT),
            k(KeyCode::Char('<'), none),
            k(KeyCode::Char('t'), none),
            k(KeyCode::Char('s'), none),
            k(KeyCode::Char('z'), none),
            k(KeyCode::Char('T'), KeyModifiers::SHIFT),
            k(KeyCode::Char('u'), none),
            k(KeyCode::Char('r'), none),
            k(KeyCode::Char('c'), none),
            k(KeyCode::Char('e'), none),
            k(KeyCode::Char('E'), KeyModifiers::SHIFT),
            k(KeyCode::Char('n'), none),
            k(KeyCode::Char('a'), none),
            k(KeyCode::Char(','), none),
            k(KeyCode::Char(')'), KeyModifiers::SHIFT),
            k(KeyCode::Char('!'), KeyModifiers::SHIFT),
        ];
        for key in keys {
            a.on_key(key);
            assert!(a.popup.is_none(), "{key:?} opened a popup");
            assert!(a.input.is_none(), "{key:?} opened an input");
            assert!(a.editor_for.is_none(), "{key:?} opened the editor");
            assert!(!a.group_prefix, "{key:?} started a group move");
        }
        // with a selection, too
        a.on_key(k(KeyCode::Char(' '), none));
        a.on_key(k(KeyCode::Char('d'), none));
        a.on_key(k(KeyCode::Char('J'), KeyModifiers::SHIFT));
        // milestone panel: close / create
        a.focus = Focus::Milestones;
        a.on_key(k(KeyCode::Char('d'), none));
        a.on_key(k(KeyCode::Char('n'), none));
        assert!(a.popup.is_none() && a.input.is_none());
        a.focus = Focus::List;

        assert!(sent_ops().is_empty(), "nothing may be sent");
        assert_eq!(layout(&a), before, "order unchanged");
        let after: Vec<String> = a.project.as_ref().unwrap().items.iter().map(|i| format!("{}{:?}{}", i.title, i.milestone, i.closed)).collect();
        assert_eq!(after, titles, "issues unchanged");
        assert!(a.undo.is_empty());
        // navigation and local groups still work
        a.on_key(k(KeyCode::Char('j'), none));
        a.on_key(k(KeyCode::Char('-'), none));
        assert!(matches!(a.input.as_ref().map(|i| i.kind), Some(InputKind::Separator)));
        // the hard stop below the keys: a change that slips through is refused too
        assert_eq!(a.apply_group(vec![Change::Move { item: "A".into(), after: Some("C".into()) }], true), 0);
        a.send_op(RemoteOp::AddComment { content_id: "C_A".into(), body: "x".into() });
        assert!(sent_ops().is_empty());
    }

    /// Incremental refresh: changed issues are replaced in place and flash; the cursor
    /// stays on its issue; an own change (same content) doesn't flash; new or vanished
    /// issues and too many changes lead to a full reload; nothing merges while own
    /// changes are in flight.
    #[test]
    fn remote_changes_merge_in_place_and_flash() {
        use crate::backend::Delta;
        let (mut a, _rt) = app(&["A", "B", "C", "D"]);
        a.focus = Focus::List;
        focus(&mut a, "C");
        let remote = |a: &App, id: &str, f: &dyn Fn(&mut Item)| {
            let mut it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap().clone();
            it.updated_at = "later".into();
            f(&mut it);
            it
        };
        let polled = |a: &mut App, d: Delta| a.on_msg(Msg::Polled(Ok(Some(d)), Instant::now()));
        // someone renamed B, and closed A (it leaves the Open list)
        let b = remote(&a, "B", &|i| i.title = "B renamed".into());
        let closed = remote(&a, "A", &|i| i.closed = true);
        a.comments.insert("B".into(), CommentState::Loading);
        polled(&mut a, Delta { changed: vec![b, closed], ..Default::default() });
        assert_eq!(a.item(1).title, "B renamed", "replaced in place");
        assert_eq!(a.focused_id().as_deref(), Some("C"), "the cursor stays on its issue");
        assert!(a.remote_flash.contains_key("B") && a.remote_flash.contains_key("A"));
        assert!(!a.comments.contains_key("B"), "comments reload when looked at");
        assert!(!a.need_reload);
        // an own change came back (only `updated` differs): no flash
        a.remote_flash.clear();
        let d = remote(&a, "D", &|_| {});
        polled(&mut a, Delta { changed: vec![d], ..Default::default() });
        assert!(a.remote_flash.is_empty());
        // a new issue, a vanished one, or too many changes: full reload
        let mut new = remote(&a, "D", &|_| {});
        new.id = "E".into();
        polled(&mut a, Delta { changed: vec![new], ..Default::default() });
        assert!(std::mem::take(&mut a.need_reload));
        let keys = vec!["A".to_string(), "B".into(), "C".into()];
        polled(&mut a, Delta { keys: Some(keys), ..Default::default() });
        assert!(std::mem::take(&mut a.need_reload));
        let all = vec!["A".to_string(), "B".into(), "C".into(), "D".into()];
        polled(&mut a, Delta { keys: Some(all), ..Default::default() });
        assert!(!a.need_reload, "same issues: no reload");
        polled(&mut a, Delta { too_many: true, ..Default::default() });
        assert!(std::mem::take(&mut a.need_reload));
        // own changes in flight: nothing merges
        a.pending = 1;
        let c = remote(&a, "C", &|i| i.title = "C renamed".into());
        polled(&mut a, Delta { changed: vec![c], ..Default::default() });
        assert_eq!(a.item(2).title, "C");
        a.pending = 0;
        // a backend without incremental refresh: polling stops
        a.on_msg(Msg::Polled(Ok(None), Instant::now()));
        assert!(!a.poll_supported);
    }

    /// Offline (no connection) vs. an error answer, shown in the footer until the next
    /// success.
    #[test]
    fn offline_and_sync_error_states() {
        let (mut a, _rt) = app(&["A"]);
        let footer = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 20)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..140u16).map(|x| buf[(x, 19)].symbol().to_string()).collect::<String>()
        };
        let net = "GET /rest/api/2/search: error sending request for url (https://jira.example.com/…): client error (Connect)";
        a.on_msg(Msg::Polled(Err(net.into()), Instant::now()));
        assert!(a.offline_since.is_some() && !a.sync_error);
        assert!(footer(&mut a).contains("⚠ offline · 0s"));
        // back: the next success clears it
        a.on_msg(Msg::Polled(Ok(Some(Default::default())), Instant::now()));
        assert!(a.offline_since.is_none());
        assert!(!footer(&mut a).contains("offline"));
        // an error answer is not "offline"
        a.on_msg(Msg::Loaded(Err("Jira HTTP 401 Unauthorized for /rest/api/2/myself: ".into())));
        assert!(a.offline_since.is_none() && a.sync_error);
        assert!(footer(&mut a).contains("⚠ sync error"));
        assert!(crate::app::is_offline_error("operation timed out"));
        assert!(!crate::app::is_offline_error("Jira HTTP 500 for /x"));
    }

    /// Moves: the refresh brings fresh rank values of all issues and the list is sorted
    /// by them. Someone else's move flashes; an own move (already in place) doesn't.
    /// Jira may change a neighbour's rank value silently (no `updated`): the sort uses
    /// the fresh values, never the stale ones (that put an issue one place off before).
    #[test]
    fn remote_rank_changes_reposition() {
        use crate::backend::Delta;
        let (mut a, _rt) = app(&["A", "B", "C", "D"]);
        for (it, r) in a.project.as_mut().unwrap().items.iter_mut().zip(["0|a", "0|b", "0|c", "0|d"]) {
            it.rank = Some(r.into());
        }
        let changed = |a: &App, id: &str, rank: &str| {
            let mut it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap().clone();
            it.updated_at = format!("later {rank}");
            it.rank = Some(rank.into());
            it
        };
        let ranks = |r: &[(&str, &str)]| Some(r.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>());
        let poll = |a: &mut App, d: Delta| a.on_msg(Msg::Polled(Ok(Some(d)), Instant::now()));
        // someone moved A between C and D
        let x = changed(&a, "A", "0|cm");
        poll(&mut a, Delta { changed: vec![x], ranks: ranks(&[("A", "0|cm"), ("B", "0|b"), ("C", "0|c"), ("D", "0|d")]), ..Default::default() });
        assert_eq!(layout(&a), "B C A D");
        assert!(a.remote_flash.contains_key("A"));
        // an own move, already in place locally: D after B. Jira gave D a value and moved
        // C's value, too (C's `updated` stays): local C still has the stale "0|c".
        a.remote_flash.clear();
        let i = a.project.as_ref().unwrap().items.iter().position(|i| i.id == "D").unwrap();
        let d = a.project.as_mut().unwrap().items.remove(i);
        a.project.as_mut().unwrap().items.insert(1, d);
        assert_eq!(layout(&a), "B D C A");
        let x = changed(&a, "D", "0|c");
        poll(&mut a, Delta { changed: vec![x], ranks: ranks(&[("A", "0|cm"), ("B", "0|b"), ("C", "0|ca"), ("D", "0|c")]), ..Default::default() });
        assert_eq!(layout(&a), "B D C A", "stale neighbour values don't move it");
        assert!(a.remote_flash.is_empty());
        // without rank values (nothing moved): the order stays
        let x = changed(&a, "B", "0|b");
        poll(&mut a, Delta { changed: vec![x], ..Default::default() });
        assert_eq!(layout(&a), "B D C A");
    }

    /// A full reload flashes the rows that differ from what was shown.
    #[test]
    fn full_reload_flashes_outside_changes() {
        let (mut a, _rt) = app(&["A", "B"]);
        let mut p = a.project.clone().unwrap();
        p.items[1].title = "B from outside".into();
        p.items[0].updated_at = "later".into(); // only `updated`: e.g. an own change
        a.on_msg(Msg::Loaded(Ok(p)));
        assert!(a.remote_flash.contains_key("B"));
        assert!(!a.remote_flash.contains_key("A"));
    }

    /// The worker stops at the first error: later ops are not sent until the flag is
    /// cleared (by a reload).
    #[test]
    fn sync_worker_stops_at_the_first_error() {
        struct Fake(std::sync::Mutex<Vec<String>>);
        impl Backend for Fake {
            fn name(&self) -> String { "fake".into() }
            fn cache_key(&self) -> String { "fake".into() }
            fn load(&self) -> crate::backend::BoxFut<'_, Project> { Box::pin(async { Ok(Project::default()) }) }
            fn comments<'a>(&'a self, _: &'a str) -> crate::backend::BoxFut<'a, Vec<crate::model::Comment>> { Box::pin(async { Ok(vec![]) }) }
            fn create_issue<'a>(&'a self, _: &'a RemoteOp) -> crate::backend::BoxFut<'a, crate::backend::Created> { Box::pin(async { anyhow::bail!("no") }) }
            fn create_milestone<'a>(&'a self, _: &'a str, _: &'a str, _: Option<&'a str>) -> crate::backend::BoxFut<'a, crate::model::Milestone> { Box::pin(async { anyhow::bail!("no") }) }
            fn execute<'a>(&'a self, op: &'a RemoteOp) -> crate::backend::BoxFut<'a, ()> {
                Box::pin(async move {
                    let RemoteOp::AddComment { body, .. } = op else { anyhow::bail!("unexpected") };
                    self.0.lock().unwrap().push(body.clone());
                    if body == "fail" { anyhow::bail!("boom") }
                    Ok(())
                })
            }
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let fake = Arc::new(Fake(Default::default()));
        let (op_tx, op_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        rt.spawn(sync_worker(fake.clone(), op_rx, tx, stopped.clone()));
        let send = |b: &str| op_tx.send(RemoteOp::AddComment { content_id: "C".into(), body: b.into() }).unwrap();
        let results = |n: usize, rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>| -> Vec<Result<(), String>> {
            (0..n).map(|_| match rt.block_on(rx.recv()).unwrap() { Msg::OpDone(r) => r, _ => panic!() }).collect()
        };
        for b in ["one", "fail", "three", "four"] {
            send(b);
        }
        let r = results(4, &mut rx);
        assert!(r[0].is_ok() && r[1].as_ref().unwrap_err().contains("boom"));
        assert_eq!(r[2], Err(crate::backend::NOT_SENT.to_string()));
        assert_eq!(r[3], Err(crate::backend::NOT_SENT.to_string()));
        assert_eq!(*fake.0.lock().unwrap(), vec!["one", "fail"], "nothing after the error was sent");
        // after a reload the app clears the flag: the queue runs again
        stopped.store(false, std::sync::atomic::Ordering::SeqCst);
        send("five");
        assert!(results(1, &mut rx)[0].is_ok());
        assert_eq!(fake.0.lock().unwrap().last().unwrap(), "five");
    }

    fn sectioned(a: &mut App) {
        let p = a.project.as_mut().unwrap();
        p.columns = vec![
            Column { name: "Doing".into(), role: Role::Active },
            Column { name: "Todo".into(), role: Role::Active },
        ];
        for (id, st) in [("A", "Todo"), ("B", "Doing"), ("C", "Todo"), ("D", "Todo"), ("E", "Doing")] {
            p.items.iter_mut().find(|i| i.id == id).unwrap().status = Some(st.into());
        }
        a.cursors.clear();
    }

    /// Moves in status sections: neighbours come from the own section; the first issue
    /// of a section goes before the next one ("before" for the top of the project);
    /// a move across a section header (= a status change) is refused.
    #[test]
    fn moves_inside_status_sections() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E"]);
        sectioned(&mut a);
        a.focus = Focus::List;
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 3> A C D");
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        // C up: first of Todo → directly before A, which is first in the project
        focus(&mut a, "C");
        a.on_key(k('K'));
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 3> C A D");
        let ops = sent_ops();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].contains("item_id: \"C\", after_id: None, before_id: Some(\"A\")"), "{ops:?}");
        // A down: after D, its neighbour in the same section (not E from Doing)
        focus(&mut a, "A");
        a.on_key(k('J'));
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 3> C D A");
        let ops = sent_ops();
        assert!(ops[0].contains("item_id: \"A\", after_id: Some(\"D\")"), "{ops:?}");
        // C up again: across the "Todo" header into Doing → refused, nothing sent
        focus(&mut a, "C");
        a.on_key(k('K'));
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 3> C D A");
        assert!(sent_ops().is_empty());
        assert!(a.message.as_ref().unwrap().0.contains("another status"));
    }

    /// A board (Jira): `d` moves into the first done column (board order), `s` offers
    /// the columns, `x` explains why it can't; status writes obey the allowlist.
    #[test]
    fn board_status_moves_by_transition() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        let keys = ["PROJ-1", "PROJ-2", "PROJ-3"];
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: keys[..2].iter().map(|k| k.to_string()).collect(), // not PROJ-3
                fields: vec!["status".into()],
                per_minute: 100,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        let p = a.project.as_mut().unwrap();
        p.status_field = None;
        // display order (sorted) differs from the board's
        p.columns = vec![
            Column { name: "Doing".into(), role: Role::Active },
            Column { name: "Review".into(), role: Role::Done },
            Column { name: "Shipped".into(), role: Role::Done },
            Column { name: "Gone".into(), role: Role::Closed },
        ];
        p.board_order = ["Doing", "Review", "Shipped", "Gone"].map(String::from).to_vec();
        for (it, key) in p.items.iter_mut().zip(keys) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
            it.status = Some("Doing".into());
        }
        a.cursors.clear();
        a.focus = Focus::List;
        assert_eq!(a.done_column().as_deref(), Some("Review"));
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        // d: into Review, one transition
        focus(&mut a, "A");
        a.on_key(k('d'));
        let ops = sent_ops();
        assert_eq!(ops.len(), 1, "{ops:?}");
        assert!(ops[0].contains("Transition") && ops[0].contains("PROJ-1") && ops[0].contains("Review"), "{ops:?}");
        let st = |a: &App, id: &str| a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap().status.clone();
        assert_eq!(st(&a, "A").as_deref(), Some("Review"));
        // d again: already done, nothing sent
        focus(&mut a, "A");
        a.on_key(k('d'));
        assert!(sent_ops().is_empty());
        // undo moves it back (another transition)
        a.on_key(k('u'));
        assert_eq!(st(&a, "A").as_deref(), Some("Doing"));
        assert_eq!(sent_ops().len(), 1);
        // x: needs a resolution, refused with a message
        a.on_key(k('x'));
        assert!(sent_ops().is_empty());
        assert!(a.message.as_ref().unwrap().0.contains("resolution"), "{:?}", a.message);
        // s: the board's columns
        focus(&mut a, "B");
        a.on_key(k('s'));
        let names: Vec<String> = a.popup.as_ref().expect("popup").options.iter().map(|o| o.name.clone()).collect();
        assert_eq!(names, ["Doing", "Review", "Shipped", "Gone"]);
        a.popup = None;
        // not allowlisted: refused before anything changes
        focus(&mut a, "C");
        a.on_key(k('d'));
        assert!(sent_ops().is_empty());
        assert_eq!(st(&a, "C").as_deref(), Some("Doing"));
        assert!(a.message.as_ref().unwrap().0.contains("PROJ-3"));
    }

    /// Jira with rank writes: J/K on allowlisted issues send Move ops; others are refused
    /// before anything changes; more than CONFIRM_OVER issues ask first (naming them);
    /// undo is a rank write, too.
    #[test]
    fn rank_writes_with_allowlist_and_confirmation() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F"]);
        let keys = ["PROJ-1", "PROJ-2", "PROJ-3", "PROJ-4", "PROJ-5", "PROJ-6"];
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: keys[..5].iter().map(|k| k.to_string()).collect(), // not PROJ-6
                fields: vec!["rank".into()],
                per_minute: 100,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        for (it, key) in a.project.as_mut().unwrap().items.iter_mut().zip(keys) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
        }
        a.focus = Focus::List;
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        // allowlisted: moves and sends
        focus(&mut a, "A");
        a.on_key(k('J'));
        assert_eq!(layout(&a), "B A C D E F");
        assert_eq!(sent_ops().len(), 1);
        // undo is allowed (and sent)
        a.on_key(k('u'));
        assert_eq!(layout(&a), "A B C D E F");
        assert_eq!(sent_ops().len(), 1);
        // not allowlisted: refused before anything changes
        focus(&mut a, "F");
        a.on_key(k('K'));
        assert_eq!(layout(&a), "A B C D E F");
        assert!(a.message.as_ref().unwrap().0.contains("PROJ-6"));
        assert!(sent_ops().is_empty());
        // four issues at once: a question that names them; "n" cancels
        for id in ["A", "B", "C", "D"] {
            a.selected.insert(id.into());
        }
        focus(&mut a, "E");
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL)); // to the bottom
        let q = a.confirm.as_ref().expect("asks first").0.clone();
        assert!(q.contains("4 issues") && q.contains("PROJ-1") && q.contains("PROJ-4"), "{q}");
        a.on_key(k('n'));
        assert_eq!(layout(&a), "A B C D E F");
        assert!(sent_ops().is_empty());
        // ... "y" sends them
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        a.on_key(k('y'));
        assert_ne!(layout(&a), "A B C D E F");
        assert_eq!(sent_ops().len(), 4);
        // other edits stay refused
        a.selected.clear();
        focus(&mut a, "A");
        a.on_key(k('d'));
        a.on_key(k('r'));
        assert!(a.input.is_none(), "title is not on the field allowlist");
        assert!(sent_ops().is_empty());
    }

    /// Jira with milestone and label writes: the milestone replaces the release version
    /// and its paired version (other versions stay), undo restores the exact list, and
    /// issues off the allowlist are refused before anything changes.
    #[test]
    fn milestone_and_label_writes() {
        let (mut a, _rt) = app(&["A", "B", "C", "D"]);
        let keys = ["PROJ-1", "PROJ-2", "PROJ-3", "PROJ-4"];
        let mut fields = crate::config::JiraFields::default();
        fields.milestone_pattern = Some(r"^\d{4}\.REL\d{2}\.\d+$".into());
        fields.companion = Some(crate::config::Companion { pattern: r"^\d{2}(\d{2})\.REL(\d{2})\.\d+$".into(), set: "R$1.$2".into() });
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields,
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: keys[..3].iter().map(|k| k.to_string()).collect(), // not PROJ-4
                fields: vec!["milestone".into(), "labels".into()],
                per_minute: 100,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into()).with_versions(&["2026.REL07.1", "2026.REL08.1", "R26.07", "R26.08", "Legacy"]);
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        let p = a.project.as_mut().unwrap();
        p.repos[0].milestones = ["2026.REL07.1", "2026.REL08.1"]
            .iter()
            .map(|t| crate::model::Milestone { id: t.to_string(), title: t.to_string(), open: true, number: 0 })
            .collect();
        p.repos[0].labels = vec![crate::model::LabelDef { id: "Design".into(), name: "Design".into(), color: String::new() }];
        for (it, key) in p.items.iter_mut().zip(keys) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
            it.milestone = Some("2026.REL07.1".into());
            it.versions = vec!["2026.REL07.1".into(), "R26.07".into(), "Legacy".into()];
        }
        a.focus = Focus::List;
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        let versions = |a: &App, id: &str| {
            let it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap();
            (it.milestone.clone().unwrap_or_default(), it.versions.join(" "))
        };
        // next milestone: release and paired version replaced, "Legacy" stays
        focus(&mut a, "A");
        a.on_key(k('M'));
        assert_eq!(versions(&a, "A"), ("2026.REL08.1".into(), "Legacy 2026.REL08.1 R26.08".into()));
        let ops = sent_ops();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].contains("SetVersions") && ops[0].contains(r#"add: ["2026.REL08.1", "R26.08"]"#), "{ops:?}");
        assert!(ops[0].contains(r#"remove: ["2026.REL07.1", "R26.07"]"#), "{ops:?}");
        // undo: the exact list again
        a.on_key(k('u'));
        assert_eq!(versions(&a, "A"), ("2026.REL07.1".into(), "2026.REL07.1 R26.07 Legacy".into()));
        assert_eq!(sent_ops().len(), 1);
        // labels
        assert!(a.apply_group(vec![Change::Labels { item: "B".into(), to: vec!["Design".into()] }], true) > 0);
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains("AddLabels"), "{ops:?}");
        // not allowlisted: refused before anything changes
        focus(&mut a, "D");
        for c in ['M', 'm', 't'] {
            a.on_key(k(c));
            assert!(a.popup.is_none());
            assert!(a.message.as_ref().unwrap().0.contains("PROJ-4"));
        }
        assert_eq!(versions(&a, "D"), ("2026.REL07.1".into(), "2026.REL07.1 R26.07 Legacy".into()));
        // title is not on the field allowlist
        focus(&mut a, "A");
        a.on_key(k('r'));
        assert!(a.input.is_none());
        assert!(sent_ops().is_empty());
    }

    /// Jira labels through the popup: t, Space, Enter sends one AddLabels; the dry-run
    /// answer is shown and a reload follows.
    #[test]
    fn label_popup_on_jira() {
        let (mut a, _rt) = app(&["A", "B"]);
        let mut cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: Default::default(),
        };
        cfg.writes = crate::config::JiraWrites { enabled: true, issues: vec!["*".into()], fields: vec!["labels".into()], per_minute: 100, ..Default::default() };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        let p = a.project.as_mut().unwrap();
        p.repos[0].name = "PROJ".into();
        p.repos[0].labels = ["Design", "WP3"].iter().map(|n| crate::model::LabelDef { id: n.to_string(), name: n.to_string(), color: "x".into() }).collect();
        for (it, key) in p.items.iter_mut().zip(["PROJ-1", "PROJ-2"]) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
            it.repo = Some("PROJ".into());
        }
        a.focus = Focus::List;
        focus(&mut a, "A");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        for c in [KeyCode::Char('t'), KeyCode::Char(' '), KeyCode::Enter] {
            a.on_key(KeyEvent::from(c));
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        }
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains(r#"AddLabels { content_id: "PROJ-1", label_ids: ["Design"] }"#), "{ops:?}");
        a.on_msg(Msg::OpDone(Err("Dry run: would set labels of PROJ-1 to Design (not sent)".into())));
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        assert!(a.message.as_ref().unwrap().0.contains("Dry run"));
    }

    /// A selected row under the cursor is brighter than a selected row and than the
    /// cursor row alone.
    #[test]
    fn selected_cursor_row_is_brightest() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        a.selected.extend(["A".to_string(), "B".to_string()]);
        a.focus = Focus::List;
        let bg_of = |a: &mut App, title: &str| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            // the list row (the detail panel on the right shows the title, too)
            let y = (0..30u16).find(|&y| (0..70u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().contains(title)).unwrap();
            match buf[(60, y)].bg {
                ratatui::style::Color::Rgb(r, g, b) => r as u32 + g as u32 + b as u32,
                c => panic!("{c:?}"),
            }
        };
        for (it, t) in a.project.as_mut().unwrap().items.iter_mut().zip(["Alpha row", "Beta row", "Gamma row"]) {
            it.title = t.into();
        }
        let titles: Vec<String> = a.project.as_ref().unwrap().items.iter().map(|i| i.title.clone()).collect();
        focus(&mut a, "A");
        let sel_cursor = bg_of(&mut a, &titles[0]);
        let sel = bg_of(&mut a, &titles[1]);
        focus(&mut a, "C");
        let cursor = bg_of(&mut a, &titles[2]);
        assert!(sel_cursor > sel && sel_cursor > cursor, "{sel_cursor} {sel} {cursor}");
    }

    /// A shortened label list with many labels on the issue: every row fits, the
    /// "show all" line included.
    #[test]
    fn label_popup_fits_its_rows() {
        let (mut a, _rt) = app(&["A", "B"]);
        let names: Vec<String> = (0..40).map(|k| format!("L{k:02}")).collect();
        let p = a.project.as_mut().unwrap();
        p.repos[0].labels = names.iter().map(|n| crate::model::LabelDef { id: n.clone(), name: n.clone(), color: String::new() }).collect();
        let lab = |n: &String| Label { name: n.clone(), color: String::new() };
        p.items[0].labels = names[30..36].iter().map(lab).collect(); // 6 on the issue
        p.items[1].labels = names[..15].iter().map(lab).collect(); // the 15 most used
        a.focus = Focus::List;
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('t')));
        assert_eq!(a.popup.as_ref().unwrap().visible().len(), 22);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 50)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let screen: String = (0..50u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect();
        assert!(screen.contains("show all 40…") && screen.contains("L00"), "{screen}");
    }

    /// Removing and adding labels in one go: the message lists both, sorted by name
    /// (the "−" sign is several bytes; slicing after it used to crash).
    #[test]
    fn label_popup_add_and_remove() {
        let (mut a, _rt) = app(&["A"]);
        let p = a.project.as_mut().unwrap();
        p.repos[0].labels = ["X", "Y", "Z"].iter().map(|n| crate::model::LabelDef { id: n.to_string(), name: n.to_string(), color: String::new() }).collect();
        p.items[0].labels = vec![Label { name: "Y".into(), color: String::new() }];
        a.focus = Focus::List;
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('t')));
        for name in ["Y", "Z"] {
            let pp = a.popup.as_mut().unwrap();
            pp.cursor = pp.visible().iter().position(|&i| pp.options[i].name == name).unwrap();
            a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(a.message.as_ref().unwrap().0.ends_with("−Y +Z"), "{:?}", a.message);
    }

    /// Removing the last label leaves the issue without labels.
    #[test]
    fn label_popup_remove_the_last_label() {
        let (mut a, _rt) = app(&["A"]);
        let p = a.project.as_mut().unwrap();
        p.repos[0].labels = ["X", "Y"].iter().map(|n| crate::model::LabelDef { id: n.to_string(), name: n.to_string(), color: String::new() }).collect();
        p.items[0].labels = vec![Label { name: "Y".into(), color: String::new() }];
        a.focus = Focus::List;
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('t')));
        let pp = a.popup.as_mut().unwrap();
        pp.cursor = pp.visible().iter().position(|&i| pp.options[i].name == "Y").unwrap();
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert!(a.popup.is_none());
        assert!(a.project.as_ref().unwrap().items[0].labels.is_empty(), "{:?}", a.message);
    }

    /// Labels some selected issues have are partly checked; untouched they stay as they
    /// are; Space cycles all → none → partly.
    #[test]
    fn label_popup_partly_checked() {
        let names = |a: &App, id: &str| {
            let it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap();
            it.labels.iter().map(|l| l.name.clone()).collect::<Vec<_>>().join(" ")
        };
        let lab = |n: &str| Label { name: n.into(), color: String::new() };
        // presses of Space on "Y" → labels of A and B afterwards
        for (presses, a_after, b_after) in [(0, "X Y", "X"), (1, "X Y", "X Y"), (2, "X", "X"), (3, "X Y", "X")] {
            let (mut a, _rt) = app(&["A", "B"]);
            let p = a.project.as_mut().unwrap();
            p.repos[0].labels = ["X", "Y"].iter().map(|n| crate::model::LabelDef { id: n.to_string(), name: n.to_string(), color: String::new() }).collect();
            p.items[0].labels = vec![lab("X"), lab("Y")];
            p.items[1].labels = vec![lab("X")];
            a.selected.extend(["A".to_string(), "B".to_string()]);
            a.focus = Focus::List;
            a.on_key(KeyEvent::from(KeyCode::Char('t')));
            let pp = a.popup.as_mut().unwrap();
            let y = pp.options.iter().position(|o| o.name == "Y").unwrap();
            assert!(pp.mixed.contains(&y) && !pp.options[y].checked);
            pp.cursor = pp.visible().iter().position(|&i| i == y).unwrap();
            for _ in 0..presses {
                a.on_key(KeyEvent::from(KeyCode::Char(' ')));
            }
            a.on_key(KeyEvent::from(KeyCode::Enter));
            assert_eq!((names(&a, "A"), names(&a, "B")), (a_after.to_string(), b_after.to_string()), "{presses} presses");
            if presses == 2 {
                // removed and added together: the message names both (a crash before)
                assert!(a.message.as_ref().unwrap().0.contains("−Y"), "{:?}", a.message);
            }
        }
    }

    /// The issue under the cursor fills its values' marks, selected or not; values only
    /// other selected issues have are outlined.
    #[test]
    fn focused_issue_marked_besides_the_selection() {
        let (mut a, _rt) = app(&["A", "B"]);
        let p = a.project.as_mut().unwrap();
        p.issue_types = ["Bug", "Task"].iter().map(|t| crate::model::IssueTypeDef { id: t.to_string(), name: t.to_string(), color: "GRAY".into() }).collect();
        p.items[0].issue_type = Some("Task".into());
        p.items[1].issue_type = Some("Bug".into());
        a.selected.insert("A".into());
        a.focus = Focus::List;
        focus(&mut a, "B");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 60)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let line = |word: &str| {
            (0..60u16)
                .map(|y| (0..40u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
                .find(|l| l.trim_start().trim_start_matches(['•', '◦']).starts_with(word))
                .unwrap_or_default()
        };
        assert!(line("Task").contains('◦'), "only the selected A: {}", line("Task"));
        assert!(line("Bug").contains('•'), "the cursor issue: {}", line("Bug"));
        // the cursor on a selected issue: its values filled, the others' outlined
        a.selected.insert("B".into());
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let line = |word: &str| {
            (0..60u16)
                .map(|y| (0..40u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
                .find(|l| l.trim_start().trim_start_matches(['•', '◦']).starts_with(word))
                .unwrap_or_default()
        };
        assert!(line("Bug").contains('•') && line("Task").contains('◦'));
    }

    /// Jira with assignee writes: A assigns to me (again: unassigns), a offers me first
    /// and the people of the project, undo restores; others are refused.
    #[test]
    fn assign_on_jira() {
        let (mut a, _rt) = app(&["A", "B"]);
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: vec!["PROJ-1".into()],
                fields: vec!["assignee".into()],
                per_minute: 100,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        let p = a.project.as_mut().unwrap();
        p.viewer = "Doe, Jane".into();
        for (it, key) in p.items.iter_mut().zip(["PROJ-1", "PROJ-2"]) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
        }
        p.items[1].assignees = vec!["Roe, Rick".into()];
        a.focus = Focus::List;
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        let who = |a: &App| a.project.as_ref().unwrap().items[0].assignees.join(",");
        focus(&mut a, "A");
        a.on_key(k('A'));
        assert_eq!(who(&a), "Doe, Jane");
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains(r#"SetAssignee { content_id: "PROJ-1", to: Some("Doe, Jane") }"#), "{ops:?}");
        a.on_key(k('A'));
        assert_eq!(who(&a), "", "mine already: unassigned");
        a.on_key(k('u'));
        assert_eq!(who(&a), "Doe, Jane", "undo");
        assert_eq!(sent_ops().len(), 2);
        // the popup: nobody, me first, then the others
        a.on_key(k('a'));
        let pp = a.popup.as_ref().unwrap();
        let names: Vec<&str> = pp.options.iter().map(|o| o.name.as_str()).collect();
        assert_eq!(names, ["(nobody)", "Doe, Jane (me)", "Roe, Rick"]);
        let checked: Vec<bool> = pp.options.iter().map(|o| o.checked).collect();
        assert_eq!(checked, [false, true, false], "the current assignee is marked");
        let sc = {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..40u16).map(|y| (0..160u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect::<String>()
        };
        assert!(sc.lines().any(|l| l.contains("● JD") && l.contains("Doe, Jane (me)")), "{sc}");
        assert!(sc.lines().any(|l| l.contains("○ RR") && l.contains("Roe, Rick")), "{sc}");
        let pp = a.popup.as_ref().unwrap();
        let rick = pp.visible().iter().position(|&i| pp.options[i].name == "Roe, Rick").unwrap();
        a.popup.as_mut().unwrap().cursor = rick;
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(who(&a), "Roe, Rick");
        assert_eq!(sent_ops().len(), 1);
        // not allowlisted
        focus(&mut a, "B");
        a.on_key(k('A'));
        assert!(a.message.as_ref().unwrap().0.contains("PROJ-2"));
        a.on_key(k('a'));
        assert!(a.popup.is_none());
        assert!(sent_ops().is_empty());
    }

    /// Jira with create writes: n opens the box only with `create` allowed; up to three
    /// issues at once, more are refused and the text stays.
    #[test]
    fn create_on_jira() {
        let jira = |fields: &[&str]| {
            let cfg = crate::config::JiraConfig {
                url: "https://jira.example.com".into(),
                scope: "project = PROJ".into(),
                fields: Default::default(),
                create: Default::default(),
                board: None,
                writes: crate::config::JiraWrites {
                    enabled: true,
                    issues: vec!["PROJ-1".into()],
                    fields: fields.iter().map(|f| f.to_string()).collect(),
                    per_minute: 100,
                    ..Default::default()
                },
            };
            crate::jira::Jira::new(cfg, "t".into())
        };
        let (mut a, _rt) = app(&["A", "B"]);
        let b = jira(&["title"]);
        a.read_only = b.read_only();
        a.backend = Arc::new(b);
        a.focus = Focus::List;
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        assert!(a.input.is_none());
        assert!(a.message.as_ref().unwrap().0.contains("create"), "{:?}", a.message);
        a.backend = Arc::new(jira(&["create"]));
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        assert!(a.input.is_some(), "{:?}", a.message);
        a.on_paste("- one\n- two\n- three\n- four");
        a.submit_input();
        assert!(a.input.is_some(), "four at once: refused, the text stays");
        assert!(a.message.as_ref().unwrap().0.contains("at most 3"), "{:?}", a.message);
        assert!(sent_ops().is_empty());
        a.input = None;
        // created in A's section (Doing): the placeholder shows there, the op asks for it
        let p = a.project.as_mut().unwrap();
        p.status_field = None;
        p.items[0].status = Some("Doing".into());
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("A new one");
        a.submit_input();
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains("CreateIssue") && ops[0].contains("A new one"), "{ops:?}");
        assert!(ops[0].contains(r#"section: Some("Doing")"#), "{ops:?}");
        let temp = a.project.as_ref().unwrap().items.iter().find(|i| i.id.starts_with("tmp:")).unwrap().clone();
        assert_eq!(temp.status.as_deref(), Some("Doing"));
        // Jira's answer: the issue in its starting status, elsewhere
        let real = Item { id: "PROJ-9".into(), content_id: Some("PROJ-9".into()), key: Some("PROJ-9".into()), title: "A new one".into(), status: Some("Ideas".into()), ..Default::default() };
        a.on_msg(Msg::Created(
            temp.id.clone(),
            Ok(crate::backend::Created { item_id: "PROJ-9".into(), content_id: "PROJ-9".into(), number: 9, url: "u".into(), key: Some("PROJ-9".into()), item: Some(real) }),
        ));
        let it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == "PROJ-9").unwrap();
        assert_eq!(it.status.as_deref(), Some("Ideas"));
        let msg = &a.message.as_ref().unwrap().0;
        assert!(msg.contains("Created PROJ-9 in Ideas") && msg.contains("\"status\""), "{msg}");
    }

    /// Jira with comment writes: c on an allowlisted issue opens the box and sends the
    /// comment; on others it is refused before the box opens.
    #[test]
    fn comment_writes_on_jira() {
        let (mut a, _rt) = app(&["A", "B"]);
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: vec!["PROJ-1".into()],
                fields: vec!["comments".into()],
                per_minute: 100,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        for (it, key) in a.project.as_mut().unwrap().items.iter_mut().zip(["PROJ-1", "PROJ-2"]) {
            it.content_id = Some(key.into());
            it.key = Some(key.into());
        }
        a.focus = Focus::List;
        // the footer: whole hints only, left of the write mode (never under it)
        let mut wide = String::new();
        for width in [240u16, 80, 120] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 20)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let footer: String = (0..width).map(|x| buf[(x, 19)].symbol().to_string()).collect();
            let footer = footer.trim_end();
            assert!(footer.ends_with("writes · dry run"), "{footer}");
            let hints = footer.trim_end_matches("writes · dry run").trim_end();
            // narrower: the first hints of the wide footer, cut between two of them
            if wide.is_empty() {
                wide = hints.to_string();
            } else {
                assert!(wide == hints || (wide.starts_with(hints) && wide[hints.len()..].starts_with("  ")), "{width}: {hints:?} vs {wide:?}");
            }
            assert!(!footer.contains("title, rank"), "{footer}");
        }
        sent_ops();
        focus(&mut a, "B");
        a.on_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(a.input.is_none());
        assert!(a.message.as_ref().unwrap().0.contains("PROJ-2"));
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('c')));
        assert!(a.input.is_some(), "{:?}", a.message);
        a.on_paste("**Done**, see PR");
        a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains("AddComment") && ops[0].contains("**Done**, see PR"), "{ops:?}");
    }

    /// Compact detail panel: a long description is shortened so the last comments stay
    /// visible; of more than three comments only the last three show. Focusing the panel
    /// shows everything.
    #[test]
    fn detail_keeps_the_latest_comments_visible() {
        let (mut a, _rt) = app(&["A"]);
        a.project.as_mut().unwrap().items[0].body = (1..=80).map(|n| format!("Description line {n}")).collect::<Vec<_>>().join("\n\n");
        let cs: Vec<Comment> = (1..=6).map(|n| Comment { author: format!("user{n}"), body: format!("Comment number {n}"), created_at: "2026-01-01".into() }).collect();
        a.comments.insert("A".into(), CommentState::Loaded(cs));
        a.focus = Focus::List;
        let screen = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..40u16).map(|y| (0..160u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect::<String>()
        };
        let s = screen(&mut a);
        assert!(s.contains("Comment number 6") && s.contains("Comment number 4"), "{s}");
        assert!(!s.contains("Comment number 3"), "{s}");
        assert!(s.contains("3 earlier comments") && s.contains("more lines"), "{s}");
        assert!(s.contains("Description line 1 "), "the description starts as usual");
        // focused: everything, from the top
        a.focus = Focus::Detail;
        let s = screen(&mut a);
        assert!(!s.contains("earlier comments") && !s.contains("more lines"), "{s}");
    }

    /// Many labels: the popup shows the most used ones (sorted by name) and those of the
    /// issue, then "show all N…"; typing searches all; the extra row is never a label.
    #[test]
    fn label_popup_shortened() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        let names: Vec<String> = (0..30).map(|k| format!("L{k:02}")).collect();
        let p = a.project.as_mut().unwrap();
        p.repos[0].labels = names.iter().map(|n| crate::model::LabelDef { id: n.clone(), name: n.clone(), color: String::new() }).collect();
        let lab = |n: &str| Label { name: n.into(), color: String::new() };
        // L20..L29 on B and C (used twice), L00..L09 on C (once), L15 on A (the target)
        p.items[0].labels = vec![lab("L15")];
        p.items[1].labels = names[20..].iter().map(|n| lab(n)).collect();
        p.items[2].labels = names[20..].iter().chain(&names[..10]).map(|n| lab(n)).collect();
        a.focus = Focus::List;
        focus(&mut a, "A");
        a.on_key(KeyEvent::from(KeyCode::Char('t')));
        let shown = |a: &App| {
            let pp = a.popup.as_ref().unwrap();
            pp.visible().iter().map(|&i| pp.options[i].name.clone()).collect::<Vec<_>>()
        };
        let v = shown(&a);
        assert_eq!(v.len(), 15 + 1 + 1, "{v:?}"); // top 15, the target's label, "show all"
        assert!(v.contains(&"L15".to_string()) && v.contains(&"L29".to_string()) && !v.contains(&"L12".to_string()));
        assert_eq!(v.last().unwrap(), "show all 30…");
        // the popup is high enough for every row, "show all" included
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 50)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let screen: String = (0..50u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n").collect();
        assert!(screen.contains("show all 30…"), "{screen}");
        let mut sorted = v[..16].to_vec();
        sorted.sort();
        assert_eq!(sorted, v[..16].to_vec(), "sorted by name");
        // typing searches all labels (never the "show all" row)
        a.on_key(KeyEvent::from(KeyCode::Char('1')));
        assert!(shown(&a).contains(&"L12".to_string()));
        assert!(!shown(&a).iter().any(|n| n.starts_with("show all")));
        a.on_key(KeyEvent::from(KeyCode::Backspace));
        // Enter on "show all": everything, cursor on the first label that was hidden
        let pp = a.popup.as_mut().unwrap();
        pp.cursor = pp.visible().len() - 1;
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(shown(&a).len(), 30);
        let pp = a.popup.as_ref().unwrap();
        assert_eq!(pp.options[pp.visible()[pp.cursor]].name, "L05");
        // toggling and applying works on labels only
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        a.on_key(KeyEvent::from(KeyCode::Enter));
        let it = &a.project.as_ref().unwrap().items[0];
        assert_eq!(it.labels.iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), ["L15", "L05"]);
    }

    /// A long title in the rename box is shown whole (the box grows), not just its end.
    #[test]
    fn rename_box_shows_a_long_title_whole() {
        let (mut a, _rt) = app(&["A"]);
        let long = "Browser back or leaving a configuration while it loads lets it keep loading in the background, duplicates configurations, and leaves sessions open";
        a.project.as_mut().unwrap().items[0].title = long.into();
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('r')));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let screen: String = (0..30u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n");
        assert!(screen.contains(" Browser back or"), "the start is visible");
        assert!(screen.contains("sessions open"), "the end is visible");
    }

    /// Jira with title writes enabled: `r` works on allowlisted issues only, every other
    /// edit stays refused, the description can't change, and the rate limit asks.
    #[test]
    fn titles_only_writes() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        let cfg = crate::config::JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: Default::default(),
            create: Default::default(),
            board: None,
            writes: crate::config::JiraWrites {
                enabled: true,
                issues: vec!["PROJ-1".into(), "PROJ-2".into()],
                fields: vec!["title".into()],
                per_minute: 1,
                ..Default::default()
            },
        };
        let backend = crate::jira::Jira::new(cfg, "t".into());
        a.read_only = backend.read_only();
        a.backend = Arc::new(backend);
        for (it, key) in a.project.as_mut().unwrap().items.iter_mut().zip(["PROJ-1", "PROJ-2", "PROJ-3"]) {
            it.content_id = Some(key.into());
        }
        sent_ops();
        let k = |c: char| KeyEvent::from(KeyCode::Char(c));
        let rename = |a: &mut App, id: &str, to: &str| {
            focus(a, id);
            a.on_key(k('r'));
            if a.input.is_none() {
                return false;
            }
            a.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)); // clear
            for c in to.chars() {
                a.on_key(k(c));
            }
            a.on_key(KeyEvent::from(KeyCode::Enter));
            true
        };
        let title = |a: &App, id: &str| a.project.as_ref().unwrap().items.iter().find(|i| i.id == id).unwrap().title.clone();
        // not on the allowlist: no input box, nothing changes
        assert!(!rename(&mut a, "C", "New"));
        assert!(a.message.as_ref().unwrap().0.contains("allowlist"));
        // allowlisted: renamed locally, one UpdateText op
        assert!(rename(&mut a, "A", "First"));
        assert_eq!(title(&a, "A"), "First");
        let ops = sent_ops();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].starts_with("UpdateText") && ops[0].contains("PROJ-1"), "{ops:?}");
        // the rate limit (1 per minute) asks; any other key cancels
        assert!(rename(&mut a, "B", "Second"));
        assert!(a.confirm.is_some());
        a.on_key(k('n'));
        assert_eq!(title(&a, "B"), "B");
        assert!(sent_ops().is_empty());
        // ... "y" sends it
        assert!(rename(&mut a, "B", "Second"));
        a.on_key(k('y'));
        assert_eq!(title(&a, "B"), "Second");
        assert_eq!(sent_ops().len(), 1);
        // the description of an allowlisted issue can't change
        assert_eq!(a.apply_group(vec![Change::Text { item: "A".into(), title: "First".into(), body: "new body".into() }], true), 0);
        // every other edit key is still refused
        focus(&mut a, "A");
        for c in ['d', 'x', 'm', 't', 's', 'e', 'E', 'c', 'n', 'J'] {
            a.on_key(k(c));
            a.popup = None;
            a.input = None;
        }
        assert!(sent_ops().is_empty());
        assert_eq!(layout(&a), "A B C");
    }

    /// Read-only: a separator line can still be moved (it is local), its group can't.
    #[test]
    fn read_only_moves_separator_lines_locally() {
        let (mut a, _rt) = app(&["A", "B", "C", "D"]);
        sep(&mut a, 1, Some("C"), "later");
        a.read_only = Some(crate::jira::READ_ONLY);
        let issues_before: Vec<String> = a.project.as_ref().unwrap().items.iter().map(|i| i.id.clone()).collect();
        assert_eq!(layout(&a), "A B [later] C D");
        a.list_cursor = a.rows().iter().position(|r| matches!(r, RowRef::Sep(1))).unwrap();
        a.on_key(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT));
        assert_eq!(layout(&a), "A [later] B C D");
        a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        assert_eq!(layout(&a), "A B [later] C D");
        // Ctrl+J on the separator would move the whole group: refused
        a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        assert_eq!(layout(&a), "A B [later] C D");
        let issues_after: Vec<String> = a.project.as_ref().unwrap().items.iter().map(|i| i.id.clone()).collect();
        assert_eq!(issues_after, issues_before);
        assert!(sent_ops().is_empty());
    }

    /// More than MILESTONES_SHOWN milestones: the panel ends in "show N more…", which
    /// opens the rest when reached; leaving the panel closes it again, unless a hidden
    /// milestone is the filter.
    #[test]
    fn long_milestone_list_is_shortened() {
        let (mut a, _rt) = app(&["A"]);
        let ms: Vec<crate::model::Milestone> = (1..=7)
            .map(|k| crate::model::Milestone { id: format!("M{k}"), title: format!("v{k}"), open: true, number: k })
            .collect();
        a.project.as_mut().unwrap().repos[0].milestones = ms;
        let labels = |a: &App| a.entries(Focus::Milestones).iter().map(|e| e.label.clone()).collect::<Vec<_>>();
        assert_eq!(labels(&a), vec!["All", "No milestone", "v7", "v6", "v5", "v4", "show 3 more…"]);
        a.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        for _ in 0..6 {
            a.on_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        }
        // reaching "show 3 more…" opened the list; the cursor is on v3
        assert_eq!(labels(&a).len(), 9);
        assert_eq!(a.filter_of(Focus::Milestones), Filt::Is("v3".into()));
        // leaving the panel keeps it open, because v3 is hidden otherwise
        a.on_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
        assert_eq!(labels(&a).len(), 9);
        // back up to v5 and leave: shortened again
        a.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        a.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        a.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        a.on_key(KeyEvent::new(KeyCode::Char('0'), KeyModifiers::NONE));
        assert_eq!(labels(&a).last().map(String::as_str), Some("show 3 more…"));
        assert_eq!(a.filter_of(Focus::Milestones), Filt::Is("v5".into()));
    }

    /// Board columns + Status "All": the list is split into sections in column order,
    /// rank order inside; separators stay with their issue; muted sections start folded;
    /// Space / Enter fold and unfold; a search opens every section.
    #[test]
    fn status_sections_fold_and_keep_rank_order() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E"]);
        {
            let p = a.project.as_mut().unwrap();
            p.jira = true;
            p.columns = vec![
                Column { name: "Doing".into(), role: Role::Active },
                Column { name: "Todo".into(), role: Role::Active },
                Column { name: "Parked".into(), role: Role::Muted },
            ];
            for (id, st) in [("A", "Todo"), ("B", "Doing"), ("C", "Todo"), ("D", "Parked"), ("E", "Doing")] {
                p.items.iter_mut().find(|i| i.id == id).unwrap().status = Some(st.into());
            }
        }
        sep(&mut a, 1, Some("C"), "later");
        a.cursors.clear();
        assert!(a.sections_active(&a.active_filters()));
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 2> A [later] C <Parked 1>");
        // unfold "Parked" with Space, fold "Doing" with Enter
        a.list_cursor = a.rows().iter().position(|r| matches!(r, RowRef::Section(2, _))).unwrap();
        a.on_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        assert_eq!(layout(&a), "<Doing 2> B E <Todo 2> A [later] C <Parked 1> D");
        a.list_cursor = 0;
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(layout(&a), "<Doing 2> <Todo 2> A [later] C <Parked 1> D");
        assert!(a.selected.is_empty(), "space on a header doesn't select");
        // the status panel shows which sections are open: bold
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let bold_of = |label: &str| {
            (0..30u16).find_map(|y| {
                let line: String = (0..24u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                let x = line.find(&format!(" {label} "))?;
                let col = line[..x + 1].chars().count() as u16;
                Some(buf[(col, y)].modifier.contains(ratatui::style::Modifier::BOLD))
            })
        };
        assert_eq!(bold_of("Doing"), Some(false), "folded");
        assert_eq!(bold_of("Parked"), Some(true), "open");
        // a search opens every section
        a.search = "E".into();
        assert!(layout(&a).starts_with("<Doing 1> E"));
        a.search.clear();
        // the folding is remembered
        a.save_state();
        let st = crate::cache::load_state(&a.cache_key).unwrap();
        assert_eq!(st.folded, Some(vec!["Doing".to_string()]));
        // a single status: no sections
        let idx = a.entries(Focus::Status).iter().position(|e| e.label == "Todo").unwrap();
        a.cursors.insert(Focus::Status, idx);
        assert_eq!(layout(&a), "A [later] C");
    }

    /// The search row: "Search" when idle, no count until something is typed, then the
    /// number of all matching issues.
    #[test]
    fn search_row_counts_only_with_a_term() {
        let (mut a, _rt) = app(&["Apple", "Banana", "Cherry"]);
        let screen = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 20)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..20u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
        };
        assert!(screen(&mut a).contains("Search"));
        a.on_key(KeyEvent::from(KeyCode::Char('/')));
        let s = screen(&mut a);
        assert!(!s.contains("match"), "no count before typing");
        a.on_key(KeyEvent::from(KeyCode::Char('a')));
        assert!(screen(&mut a).contains("2 matches"));
    }

    /// Labels: most frequent first; beyond LABELS_SHOWN only the focused issue's labels
    /// and the active filter, then "show N more…". The filter is kept by name while the
    /// list reorders.
    #[test]
    fn labels_by_count_shortened_and_stable() {
        let names: Vec<String> = (0..12).map(|i| format!("I{i}")).collect();
        let ids: Vec<&str> = names.iter().map(String::as_str).collect();
        let (mut a, _rt) = app(&ids);
        {
            let p = a.project.as_mut().unwrap();
            // label Lk is on k+1 issues (L0 on 1 … L10 on 11), "rare" only on the last issue
            let mut defs = vec![];
            for k in 0..11 {
                defs.push(crate::model::LabelDef { id: format!("l{k}"), name: format!("L{k}"), color: "888888".into() });
                for it in p.items.iter_mut().take(k + 1) {
                    it.labels.push(Label { name: format!("L{k}"), color: "888888".into() });
                }
            }
            defs.push(crate::model::LabelDef { id: "r".into(), name: "rare".into(), color: "888888".into() });
            p.items[11].labels.push(Label { name: "rare".into(), color: "888888".into() });
            p.repos[0].labels = defs;
        }
        let shown = |a: &App| a.entries(Focus::Labels).iter().map(|e| e.label.clone()).collect::<Vec<_>>().join(",");
        a.focus = Focus::List;
        a.list_cursor = 0; // I0 has every L label but not "rare"
        assert_eq!(shown(&a), "All,No labels,L10,L9,L8,L7,L6,L5,L4,L3,L2,L1,L0,show 1 more…");
        a.list_cursor = 11; // I11: only "rare" → pinned, the rest shortened
        assert_eq!(shown(&a), "All,No labels,L10,L9,L8,L7,L6,L5,L4,L3,rare,show 3 more…");
        // pick L3 in the panel, then focus another issue: the filter stays L3
        a.focus = Focus::Labels;
        let l3 = a.entries(Focus::Labels).iter().position(|e| e.label == "L3").unwrap();
        a.set_cursor(Focus::Labels, l3);
        assert_eq!(a.filter_of(Focus::Labels), Filt::Is("L3".into()));
        a.focus = Focus::List;
        a.list_cursor = 2;
        assert_eq!(a.filter_of(Focus::Labels), Filt::Is("L3".into()));
        assert_eq!(a.entries(Focus::Labels)[a.cursor(Focus::Labels)].label, "L3");
        // moving onto "show N more…" opens the full list
        a.set_cursor(Focus::Labels, 0);
        a.focus = Focus::Labels;
        let more = a.entries(Focus::Labels).iter().position(|e| e.more).unwrap();
        a.set_cursor(Focus::Labels, more);
        assert!(!a.entries(Focus::Labels).iter().any(|e| e.more));
        assert_eq!(a.entries(Focus::Labels).len(), 2 + 12);
        assert_eq!(a.filter_of(Focus::Labels), Filt::Any, "opening keeps the filter");
        // the whole list is alphabetical (case ignored, numbers by value), after All / No labels
        assert_eq!(shown(&a), "All,No labels,L0,L1,L2,L3,L4,L5,L6,L7,L8,L9,L10,rare");
    }

    /// Labels no issue uses (a new repository's defaults) are named as unused in the
    /// "show …" line, not counted as more of the same.
    #[test]
    fn unused_labels_named_in_the_more_line() {
        let (mut a, _rt) = app(&["A"]);
        let def = |n: &str| crate::model::LabelDef { id: n.into(), name: n.into(), color: "888888".into() };
        {
            let p = a.project.as_mut().unwrap();
            p.repos[0].labels = vec![def("Design"), def("bug"), def("wontfix")];
            p.items[0].labels.push(Label { name: "Design".into(), color: "888888".into() });
        }
        a.focus = Focus::List;
        let shown = |a: &App| a.entries(Focus::Labels).iter().map(|e| e.label.clone()).collect::<Vec<_>>().join(",");
        // the focused issue's labels are always shown; move off it
        a.project.as_mut().unwrap().items[0].labels.clear();
        assert_eq!(shown(&a), "All,No labels,show 3 unused…");
        a.project.as_mut().unwrap().items[0].labels.push(Label { name: "Design".into(), color: "888888".into() });
        assert_eq!(shown(&a), "All,No labels,Design,show 2 unused…");
    }

    /// On a group header the detail panel has nothing to show: a cat washes itself.
    #[test]
    fn idle_cat_on_a_group_header() {
        let (mut a, _rt) = app(&["A", "B"]);
        sep(&mut a, 1, Some("A"), "Group");
        a.focus = Focus::List;
        let screen = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..30u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>()).collect::<Vec<_>>().join("\n")
        };
        a.list_cursor = a.rows().iter().position(|r| matches!(r, RowRef::Sep(_))).unwrap();
        assert!(screen(&mut a).contains("*lick*"));
        focus(&mut a, "A");
        assert!(!screen(&mut a).contains("*lick*"));
    }

    /// The sidebar header: the project title starts under the name, whatever the icon's
    /// width (the cat emoji takes two columns).
    #[test]
    fn header_title_under_the_name() {
        let (mut a, _rt) = app(&["A"]);
        a.project.as_mut().unwrap().title = "Roadmap".into();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        // columns, counted by cells (a wide icon fills two)
        let col = |y: u16, word: &str| -> Option<u16> {
            let first = word.chars().next().unwrap().to_string();
            (0..120u16).find(|&x| {
                buf[(x, y)].symbol() == first
                    && word.chars().enumerate().all(|(k, c)| x + (k as u16) < 120 && buf[(x + k as u16, y)].symbol() == c.to_string())
            })
        };
        let y = (0..20u16).find(|&y| col(y, "lazyissue").is_some()).expect("name");
        assert_eq!(col(y + 1, "Roadmap"), col(y, "lazyissue"));
    }

    /// The viewer's own initials are bold in the assignee column.
    #[test]
    fn own_assignee_is_bold() {
        let (mut a, _rt) = app(&["A", "B"]);
        {
            let p = a.project.as_mut().unwrap();
            p.viewer = "Doe, Jane".into();
            p.items[0].assignees = vec!["Doe, Jane".into()];
            p.items[1].assignees = vec!["Roe, Rick".into()];
        }
        a.display.list.columns = Some(vec![crate::config::ListColumn::Title, crate::config::ListColumn::Assignee]);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 20)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let bold_at = |text: &str| {
            (0..20u16).find_map(|y| {
                let line: Vec<String> = (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                let s: String = line.concat();
                let byte = s.find(&format!(" {text}│"))?;
                let x = s[..byte + 1].chars().count() as u16;
                Some(buf[(x, y)].modifier.contains(ratatui::style::Modifier::BOLD))
            })
        };
        assert_eq!(bold_at("JD"), Some(true));
        assert_eq!(bold_at("RR"), Some(false));
    }

    /// The mouse wheel scrolls a sidebar panel without changing its filter; moving the
    /// cursor brings the view back to it.
    #[test]
    fn wheel_scrolls_a_panel_without_changing_the_filter() {
        let names: Vec<String> = (0..30).map(|i| format!("I{i}")).collect();
        let ids: Vec<&str> = names.iter().map(String::as_str).collect();
        let (mut a, _rt) = app(&ids);
        {
            let p = a.project.as_mut().unwrap();
            p.repos[0].labels = (0..30)
                .map(|k| crate::model::LabelDef { id: format!("l{k}"), name: format!("L{k:02}"), color: "888888".into() })
                .collect();
            for (k, it) in p.items.iter_mut().enumerate() {
                it.labels.push(Label { name: format!("L{k:02}"), color: "888888".into() });
            }
        }
        a.focus = Focus::Labels;
        a.labels_more = true; // all 30 labels: more than the panel shows
        let draw = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
        };
        draw(&mut a);
        let (_, section, list, _) = *a.hits.sidebar.iter().find(|h| h.0 == Focus::Labels).unwrap();
        assert!((list.height as usize) < a.entries(Focus::Labels).len());
        let wheel = |a: &mut App, kind| {
            a.on_mouse(MouseEvent { kind, column: section.x + 2, row: list.y + 1, modifiers: KeyModifiers::NONE })
        };
        for _ in 0..3 {
            wheel(&mut a, MouseEventKind::ScrollDown);
            draw(&mut a);
        }
        assert_eq!(a.filter_of(Focus::Labels), Filt::Any, "the filter stays");
        assert_eq!(a.sidebar_offsets[&Focus::Labels], 9);
        // a key moves the cursor and the view follows it again
        a.on_key(KeyEvent::from(KeyCode::Char('j')));
        draw(&mut a);
        assert_eq!(a.filter_of(Focus::Labels), Filt::Missing);
        assert!(a.sidebar_offsets[&Focus::Labels] <= a.cursor(Focus::Labels), "the cursor is in view");
    }

    /// The wheel over the issue list scrolls the view; the focused issue stays. A key
    /// moves the cursor and the view follows it again.
    #[test]
    fn wheel_scrolls_the_list_without_moving_the_focus() {
        let names: Vec<String> = (0..60).map(|i| format!("I{i}")).collect();
        let ids: Vec<&str> = names.iter().map(String::as_str).collect();
        let (mut a, _rt) = app(&ids);
        a.focus = Focus::List;
        a.list_cursor = 0;
        let draw = |a: &mut App| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 25)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
        };
        draw(&mut a);
        let t = a.hits.table;
        for _ in 0..4 {
            a.on_mouse(MouseEvent { kind: MouseEventKind::ScrollDown, column: t.x + 5, row: t.y + 2, modifiers: KeyModifiers::NONE });
            a.tick();
            draw(&mut a);
        }
        assert_eq!(a.focused_id().as_deref(), Some("I0"), "the focus stays");
        assert_eq!(a.list_offset, 12);
        a.on_mouse(MouseEvent { kind: MouseEventKind::ScrollUp, column: t.x + 5, row: t.y + 2, modifiers: KeyModifiers::NONE });
        draw(&mut a);
        assert_eq!(a.list_offset, 9);
        // a key moves the cursor; the view follows it again
        a.on_key(KeyEvent::from(KeyCode::Char('j')));
        draw(&mut a);
        assert_eq!(a.focused_id().as_deref(), Some("I1"));
        assert!(a.list_offset <= 1);
    }

    /// The focused row stands out: a bar at the left, the title in bold.
    #[test]
    fn focused_row_is_emphasized() {
        let (mut a, _rt) = app(&["Apple", "Banana"]);
        a.focus = Focus::List;
        focus(&mut a, "Banana");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 20)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let t = a.hits.table;
        let row_of = |name: &str| (t.y..t.y + t.height).find(|&y| (t.x..t.x + t.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>().contains(name)).unwrap();
        let title_bold = |name: &str| {
            let y = row_of(name);
            let line: String = (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
            let x = line[..line.find(name).unwrap()].chars().count() as u16;
            (buf[(t.x, y)].symbol().to_string(), buf[(x, y)].modifier.contains(ratatui::style::Modifier::BOLD))
        };
        assert_eq!(title_bold("Banana"), ("▍".to_string(), true));
        assert_eq!(title_bold("Apple"), (" ".to_string(), false));
    }

    /// Milestones are listed latest first; M still steps to the next (later) one.
    #[test]
    fn milestones_latest_first_and_step_forward() {
        let (mut a, _rt) = app(&["A", "B"]);
        let labels: Vec<String> = a.entries(Focus::Milestones).iter().map(|e| e.label.clone()).collect();
        assert_eq!(labels, vec!["All", "No milestone", "v2", "v1"]);
        a.project.as_mut().unwrap().items[0].milestone = Some("v1".into());
        focus(&mut a, "A");
        a.on_key(KeyEvent::new(KeyCode::Char('M'), KeyModifiers::SHIFT));
        assert_eq!(a.project.as_ref().unwrap().items[0].milestone.as_deref(), Some("v2"));
    }

    /// Jira: the status panel lists the board columns (with roles), and there is
    /// no "Mismatch" entry.
    #[test]
    fn board_columns_make_the_status_panel() {
        let (mut a, _rt) = app(&["A", "B"]);
        {
            let p = a.project.as_mut().unwrap();
            p.jira = true;
            p.columns = vec![
                Column { name: "Ideas".into(), role: Role::Muted },
                Column { name: "Doing".into(), role: Role::Active },
                Column { name: "Shipped".into(), role: Role::Closed },
            ];
            p.items[0].status = Some("Doing".into());
            p.items[1].status = Some("Shipped".into());
        }
        let st: Vec<(String, bool)> = a.entries(Focus::Status).iter().map(|e| (e.label.clone(), e.dim)).collect();
        assert_eq!(
            st,
            vec![("All".into(), false), ("Ideas".into(), false), ("Doing".into(), false), ("Shipped".into(), true)]
        );
        let state: Vec<String> = a.entries(Focus::State).iter().map(|e| e.label.clone()).collect();
        assert_eq!(state, vec!["Open", "Closed", "All"]);
    }

    fn sent_ops() -> Vec<String> {
        OPS.with(|o| {
            let mut v = vec![];
            if let Some(rx) = o.borrow_mut().as_mut() {
                while let Ok(op) = rx.try_recv() {
                    v.push(format!("{op:?}"));
                }
            }
            v
        })
    }

    #[test]
    fn done_in_milestone_sets_milestone_and_closes() {
        let (mut a, _rt) = ms_app();
        focus(&mut a, "A");
        a.open_popup(PopupKind::MilestoneDone);
        let pp = a.popup.as_mut().unwrap();
        println!("options: {:?} cursor={}", pp.options.iter().map(|o| (&o.name, &o.value)).collect::<Vec<_>>(), pp.cursor);
        pp.cursor = pp.visible().iter().position(|&i| pp.options[i].name == "v2").unwrap();
        a.popup_key(KeyEvent::from(KeyCode::Enter));
        let it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == "A").unwrap();
        println!("msg={:?} milestone={:?} closed={} ops={:#?}", a.message, it.milestone, it.closed, sent_ops());
        assert_eq!(it.milestone.as_deref(), Some("v2"));
        assert!(it.closed);
    }

    /// Replays D → v4.3 on #663 with a copy of the real project (GP_REAL=path). No network.
    #[test]
    fn real_done_in_milestone_663() {
        let Ok(path) = std::env::var("GP_REAL") else { return };
        let (mut a, _rt) = app(&["A"]);
        a.project = Some(serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        a.cursors.clear();
        let k = a.rows().iter().position(|&r| matches!(r, RowRef::Item(i) if a.item(i).number == Some(663))).unwrap();
        a.list_cursor = k;
        a.open_popup(PopupKind::MilestoneDone);
        let pp = a.popup.as_mut().unwrap();
        println!("options: {:?}", pp.options.iter().map(|o| &o.name).collect::<Vec<_>>());
        pp.cursor = pp.visible().iter().position(|&i| pp.options[i].name == "v4.3").unwrap();
        a.popup_key(KeyEvent::from(KeyCode::Enter));
        let it = a.project.as_ref().unwrap().items.iter().find(|i| i.number == Some(663)).unwrap();
        println!("msg={:?}\nmilestone={:?} closed={} status={:?}\nops={:#?}", a.message.as_ref().map(|m| &m.0), it.milestone, it.closed, it.status, sent_ops());
    }

    #[test]
    fn real_sidebar_preview() {
        let Ok(path) = std::env::var("GP_REAL") else { return };
        let (mut a, _rt) = app(&["A"]);
        a.project = Some(serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
        a.cursors.clear();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 50)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        for y in 0..18u16 {
            println!("{}", (0..27u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>());
        }
    }

    #[test]
    fn esc_after_search_keeps_focused_issue() {
        let (mut a, _rt) = app(&["Alpha", "Beta", "Gamma", "Delta", "Epsilon"]);
        a.focus = Focus::List;
        for k in [KeyCode::Char('/'), KeyCode::Char('m')] {
            a.on_key(KeyEvent::from(k));
        }
        assert_eq!(layout(&a), "Gamma"); // only match
        a.on_key(KeyEvent::from(KeyCode::Down)); // leave search box
        a.on_key(KeyEvent::from(KeyCode::Esc)); // clear search
        assert_eq!(a.search, "");
        assert_eq!(layout(&a), "Alpha Beta Gamma Delta Epsilon");
        assert_eq!(a.focused().unwrap().id, "Gamma");
        // Esc while still typing keeps the (first) match too
        for k in [KeyCode::Char('/'), KeyCode::Char('e'), KeyCode::Char('p'), KeyCode::Esc] {
            a.on_key(KeyEvent::from(k));
        }
        assert_eq!(a.focused().unwrap().id, "Epsilon");
    }

    #[test]
    fn sidebar_markers_follow_selection() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        a.project.as_mut().unwrap().items[1].closed = true;
        a.selected.extend(["A".to_string(), "B".to_string()]);
        focus(&mut a, "C");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 50)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let side: Vec<String> = (0..50u16).map(|y| (0..25u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        let line = |name: &str| side.iter().find(|l| l.contains(name)).cloned().unwrap_or_default();
        // the cursor issue C (open, v1) fills; only selected B is closed: outlined
        assert!(line("Open").contains('•'), "{}", line("Open"));
        assert!(line("Closed").contains('◦'), "{}", line("Closed"));
        assert!(line("v1").contains('•'), "{}", line("v1"));
        a.selected.clear();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let side: Vec<String> = (0..50u16).map(|y| (0..25u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        let line = |name: &str| side.iter().find(|l| l.contains(name)).cloned().unwrap_or_default();
        assert!(line("Open").contains('•') && !line("Closed").contains('◦'), "focused C is open");
        // cursor on a separator: its group (B closed, C open) → both ◦
        let all = a.entries(Focus::State).iter().position(|e| e.label == "All").unwrap();
        a.cursors.insert(Focus::State, all);
        sep(&mut a, 1, Some("B"), "g");
        a.list_cursor = a.rows().iter().position(|r| matches!(r, RowRef::Sep(_))).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let side: Vec<String> = (0..50u16).map(|y| (0..25u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        let line = |name: &str| side.iter().find(|l| l.contains(name)).cloned().unwrap_or_default();
        assert!(line("Open").contains('◦') && line("Closed").contains('◦'), "group B+C: {} / {}", line("Open"), line("Closed"));
        // space on the separator toggles the whole group
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        assert_eq!(a.selected, HashSet::from(["B".to_string(), "C".to_string()]));
        a.on_key(KeyEvent::from(KeyCode::Char(' ')));
        assert!(a.selected.is_empty());
    }

    #[test]
    fn help_lines_are_not_cut_off() {
        let (mut a, _rt) = app(&["A"]);
        a.help = true;
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(200, 70)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: String = (0..70u16)
            .map(|y| (0..200u16).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>() + "\n")
            .collect();
        for full in ["on a separator: its group", "then mark as done", "ctrl-e $EDITOR)"] {
            assert!(text.contains(full), "cut off: {full}");
        }
    }

    #[test]
    fn new_issue_is_inserted_below_cursor_with_filter_fields() {
        let (mut a, _rt) = ms_app();
        a.project.as_mut().unwrap().repos[0].labels =
            vec![crate::model::LabelDef { id: "L_ui".into(), name: "UI".into(), color: "ff0000".into() }];
        let ms = a.entries(Focus::Milestones).iter().position(|e| e.label == "v2").unwrap();
        a.cursors.insert(Focus::Milestones, ms);
        // the label filter hides D E F (no labels) → give E the label so the list isn't empty
        a.project.as_mut().unwrap().items[4].labels = vec![Label { name: "UI".into(), color: "ff0000".into() }];
        let lab = a.entries(Focus::Labels).iter().position(|e| e.label == "UI").unwrap();
        a.set_cursor(Focus::Labels, lab);
        assert_eq!(layout(&a), "E");
        sent_ops();
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        for c in "Fix it".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(layout(&a), "E tmp:item:1");
        assert_eq!(a.focused().unwrap().title, "Fix it");
        let it = a.focused().unwrap();
        assert_eq!((it.milestone.as_deref(), it.labels.len()), (Some("v2"), 1));
        let ops = sent_ops();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].contains("CreateIssue") && ops[0].contains("after_id: Some(\"E\")") && ops[0].contains("L_ui") && ops[0].contains("\"M1\""), "{}", ops[0]);
        // edits before GitHub answered use placeholder ids…
        a.on_key(KeyEvent::from(KeyCode::Char('d')));
        let ops = sent_ops();
        assert!(ops.iter().any(|o| o.contains("tmp:content:1")), "{ops:?}");
        // …which the worker translates, and the app renames when created
        let ids = std::collections::HashMap::from([("tmp:content:1".to_string(), "I_real".to_string())]);
        let op = RemoteOp::SetClosed { content_id: "tmp:content:1".into(), is_pr: false, closed: true, not_planned: false };
        assert!(format!("{:?}", op.translate(&ids)).contains("I_real"));
        a.on_msg(Msg::Created(
            "tmp:item:1".into(),
            Ok(crate::backend::Created { item_id: "PVTI_new".into(), content_id: "I_real".into(), number: 1200, url: "u".into(), key: None, item: None }),
        ));
        let it = a.project.as_ref().unwrap().items.iter().find(|i| i.id == "PVTI_new").expect("renamed");
        assert_eq!((it.number, it.content_id.as_deref(), it.closed), (Some(1200), Some("I_real"), true));
        assert!(a.project.as_ref().unwrap().items.iter().all(|i| !i.id.starts_with("tmp:")));
        assert!(a.undo.iter().flatten().all(|c| !format!("{c:?}").contains("tmp:")));
    }

    #[test]
    fn new_issue_on_separator_goes_to_top_of_group() {
        let (mut a, _rt) = app(&["A", "B", "C"]);
        sep(&mut a, 1, Some("B"), "g");
        a.list_cursor = a.rows().iter().position(|r| matches!(r, RowRef::Sep(_))).unwrap();
        a.create_issue("New", "");
        assert_eq!(layout(&a), "A [g] tmp:item:1 B C");
    }

    fn typed_app() -> (App, tokio::runtime::Runtime) {
        let (mut a, rt) = app(&["A", "B", "C"]);
        a.project.as_mut().unwrap().issue_types = vec![
            crate::model::IssueTypeDef { id: "IT_bug".into(), name: "Bug".into(), color: "RED".into() },
            crate::model::IssueTypeDef { id: "IT_feat".into(), name: "Feature".into(), color: "BLUE".into() },
        ];
        (a, rt)
    }

    #[test]
    fn set_type_filter_and_undo() {
        let (mut a, _rt) = typed_app();
        a.focus = Focus::List;
        focus(&mut a, "B");
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('T')));
        for c in "bug".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter));
        let b = |a: &App| a.project.as_ref().unwrap().items[1].issue_type.clone();
        assert_eq!(b(&a).as_deref(), Some("Bug"));
        let ops = sent_ops();
        assert!(ops.len() == 1 && ops[0].contains("SetIssueType") && ops[0].contains("IT_bug"), "{ops:?}");
        assert!(a.flash.contains(&(Focus::Type, "Bug".to_string())), "{:?}", a.flash);
        // filters
        let bug = a.entries(Focus::Type).iter().position(|e| e.label == "Bug").unwrap();
        a.cursors.insert(Focus::Type, bug);
        assert_eq!(layout(&a), "B");
        let none = a.entries(Focus::Type).iter().position(|e| e.label == "No type").unwrap();
        a.cursors.insert(Focus::Type, none);
        assert_eq!(layout(&a), "A C");
        // undo clears it again
        a.cursors.insert(Focus::Type, 0);
        a.on_key(KeyEvent::from(KeyCode::Char('u')));
        assert_eq!(b(&a), None);
        assert!(sent_ops()[0].contains("type_id: None"));
    }

    #[test]
    fn new_issue_takes_type_from_filter() {
        let (mut a, _rt) = typed_app();
        a.project.as_mut().unwrap().items[0].issue_type = Some("Feature".into());
        let feat = a.entries(Focus::Type).iter().position(|e| e.label == "Feature").unwrap();
        a.cursors.insert(Focus::Type, feat);
        focus(&mut a, "A");
        sent_ops();
        a.create_issue("Idea", "");
        assert_eq!(a.focused().unwrap().issue_type.as_deref(), Some("Feature"));
        assert!(sent_ops()[0].contains("issue_type_id: Some(\"IT_feat\")"));
    }

    /// Loads the real project from GitHub (read-only) and renders it. GP_LIVE=1.
    #[test]
    fn live_load_and_render_types() {
        if std::env::var("GP_LIVE").is_err() {
            return;
        }
        let (mut a, rt) = app(&["A"]);
        let client = crate::github::Client::new(crate::github::get_token().unwrap());
        let backend = crate::github::GitHub::new(client, "tixl3d".into(), 3);
        let p = rt.block_on(backend.load()).unwrap();
        println!("types: {:?}", p.issue_types.iter().map(|t| (&t.name, &t.color)).collect::<Vec<_>>());
        println!("typed items: {}", p.items.iter().filter(|i| i.issue_type.is_some()).count());
        a.project = Some(p);
        a.cursors.clear();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(150, 60)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        for y in 0..60u16 {
            let l: String = (0..150u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
            println!("{}", l.trim_end());
        }
    }

    #[test]
    fn pasted_bullets_create_one_issue_per_line_in_order() {
        let (mut a, _rt) = app(&["A", "B"]);
        a.focus = Focus::List;
        focus(&mut a, "A");
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("- First\r\n- Second\n\n* Third\n");
        let titles: Vec<String> = App::new_issue_plan(&a.input_text().unwrap(), "").unwrap().into_iter().map(|(t, _)| t).collect();
        assert_eq!(titles, ["First", "Second", "Third"]);
        a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let titles: Vec<String> = a.rows().iter().map(|&r| match r {
            RowRef::Item(i) => a.item(i).title.clone(),
            RowRef::Sep(_) => "|".into(),
            _ => "?".into(),
        }).collect();
        assert_eq!(titles, vec!["A", "First", "Second", "Third", "B"]);
        let ops = sent_ops();
        assert_eq!(ops.len(), 3);
        // the 2nd is placed after the 1st placeholder (translated by the worker later)
        assert!(ops[1].contains("after_id: Some(\"tmp:item:1\")"), "{}", ops[1]);
    }

    /// The new-issue box: Tab goes to the description; there Enter is a new line and
    /// Ctrl+S creates. A pasted text of several lines: 1st line title, rest description.
    #[test]
    fn new_issue_title_and_description() {
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        for c in "Crash".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Tab));
        for c in "one".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter));
        a.on_paste("two");
        let ip = a.input.as_ref().expect("Enter in the description doesn't create");
        assert_eq!((ip.input.text(), ip.body.text()), ("Crash".into(), "one\ntwo".into()));
        a.on_key(KeyEvent::from(KeyCode::BackTab));
        a.on_key(KeyEvent::from(KeyCode::Char('!')));
        assert_eq!(a.input.as_ref().unwrap().input.text(), "Crash!");
        a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(a.input.is_none());
        let ops = sent_ops();
        assert_eq!(ops.len(), 1);
        assert!(ops[0].contains("Crash!") && ops[0].contains("one\\ntwo"), "{}", ops[0]);

        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("Crash on load\nSteps:\n1. open");
        let ip = a.input.as_ref().unwrap();
        assert_eq!((ip.input.text(), ip.body.text()), ("Crash on load".into(), "Steps:\n1. open".into()));
        assert!(ip.in_body);
    }

    /// A title starting with "- " is a list: Enter adds the next item (not on an empty
    /// one), the description is set aside, Ctrl+S creates one issue per item.
    #[test]
    fn new_issue_list_by_dash() {
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        for c in "- one".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter));
        a.on_key(KeyEvent::from(KeyCode::Enter)); // empty item: nothing
        for c in "two".chars() {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        let ip = a.input.as_ref().unwrap();
        assert_eq!(ip.input.text(), "- one\n- two");
        assert!(!ip.in_body);
        assert_eq!(App::new_issue_plan(&ip.input.text(), "ignored"), Ok(vec![("one".into(), String::new()), ("two".into(), String::new())]));
        a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert_eq!(sent_ops().len(), 2);
        assert_eq!(App::new_issue_plan("Crash", " Steps "), Err(("Crash".into(), "Steps".into())));
        assert_eq!(App::new_issue_plan("- just one", ""), Ok(vec![("just one".into(), String::new())]));
    }

    /// A pasted list: indented lines under an item are its description (markdown,
    /// sub-items and blank lines inside kept); unindented lines are items.
    #[test]
    fn new_issue_list_with_descriptions() {
        let text = "- My issue title\n  This starts the description.\n\n  Steps:\n  - first\n    - nested\n- Another title\n\n- Third\n\tTabbed text\n";
        let plan = App::new_issue_plan(text, "").unwrap();
        assert_eq!(
            plan,
            vec![
                ("My issue title".to_string(), "This starts the description.\n\nSteps:\n- first\n  - nested".to_string()),
                ("Another title".to_string(), String::new()),
                ("Third".to_string(), "Tabbed text".to_string()),
            ]
        );
        // each issue gets its own description
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste(text);
        a.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let ops = sent_ops();
        assert_eq!(ops.len(), 3);
        assert!(ops[0].contains("body: \"This starts the description.\\n\\nSteps:"), "{}", ops[0]);
        assert!(ops[1].contains("body: \"\""), "{}", ops[1]);
    }

    /// The hint under the new-issue box drops its least important parts in a narrow
    /// box instead of running over the corner; the count stays.
    #[test]
    fn new_issue_hint_fits_the_box() {
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("- one\n  about one\n- two");
        for w in [70u16, 120] {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let line = (0..30u16)
                .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
                .find(|l| l.contains("create 2 issues, 1 with description"))
                .unwrap_or_else(|| panic!("hint at width {w}"));
            assert!(line.contains('╰') && line.contains('╯'), "corners kept at width {w}: {line}");
        }
    }

    /// A list in the new-issue box: wrapped rows hang under their text (a real line
    /// break looks different), and a long list may use the screen's height.
    #[test]
    fn new_issue_list_wraps_with_hanging_indent_and_grows() {
        let screen = |a: &mut App, w: u16, h: u16| -> Vec<String> {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect()
        };
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("- A title that is long enough to wrap in a narrow box here\n  alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu");
        a.on_key(KeyEvent::from(KeyCode::Home));
        let rows = screen(&mut a, 50, 30);
        let inner = |r: &String| r.split('│').nth(1).map(str::to_string);
        let body: Vec<String> = rows.iter().filter_map(inner).collect();
        let at = |w: &str| body.iter().position(|r| r.contains(w)).unwrap_or_else(|| panic!("{w}: {body:#?}"));
        // the title's 2nd row starts under its text (pad 1 + "- " 2); the description's
        // 2nd row 2 deeper than the description (pad 1 + indent 2 + 2), unlike a line break
        let t2 = &body[at("A title") + 1];
        assert!(t2.starts_with("   ") && !t2.starts_with("    "), "{body:#?}");
        let d1 = at("alpha");
        let d2 = &body[d1 + 1];
        assert!(body[d1].starts_with("   alpha"), "{body:#?}");
        assert!(d2.starts_with("     ") && !d2.starts_with("      "), "{body:#?}");
        // a long list: more than 12 rows on a tall screen
        a.input = None;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste(&(1..=20).map(|i| format!("- item {i}")).collect::<Vec<_>>().join("\n"));
        let rows = screen(&mut a, 100, 40);
        assert!(rows.iter().any(|r| r.contains("item 1 ")) && rows.iter().any(|r| r.contains("item 20")), "all 20 shown: {rows:#?}");
    }

    /// Typing a list: Enter adds items; Tab turns a fresh item into a description line;
    /// Enter continues the description, Enter on an empty description line goes back to
    /// an item; Shift+Tab turns a description line into an item.
    #[test]
    fn new_issue_list_typing_descriptions() {
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        let typ = |a: &mut App, s: &str| s.chars().for_each(|c| a.on_key(KeyEvent::from(KeyCode::Char(c))));
        let key = |a: &mut App, k: KeyCode| a.on_key(KeyEvent::from(k));
        typ(&mut a, "- One");
        key(&mut a, KeyCode::Tab); // first line: stays an item
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Tab);
        typ(&mut a, "desc a");
        key(&mut a, KeyCode::Enter);
        typ(&mut a, "desc b");
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter); // empty description line → item
        typ(&mut a, "Two");
        key(&mut a, KeyCode::Enter);
        typ(&mut a, "x");
        key(&mut a, KeyCode::Tab);
        key(&mut a, KeyCode::BackTab); // and back
        let text = a.input_text().unwrap();
        assert_eq!(text, "- One\n  desc a\n  desc b\n- Two\n- x");
        let plan = App::new_issue_plan(&text, "").unwrap();
        assert_eq!(plan[0], ("One".to_string(), "desc a\ndesc b".to_string()));
        assert_eq!(plan.len(), 3);
        // Shift+Enter (extended keyboard) on an item: a description line right away
        a.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        assert!(a.input_text().unwrap().ends_with("- x\n  "));
    }

    #[test]
    fn paste_into_single_line_input_is_flattened() {
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('r')));
        a.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        a.on_paste("New\ntitle");
        assert!(a.input_text().unwrap().ends_with("New title"), "{:?}", a.input_text());
    }

    #[test]
    fn jk_with_selection_gathers_then_moves_block() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F"]);
        sep(&mut a, 1, Some("E"), "g");
        a.focus = Focus::List;
        a.selected.extend(["B".to_string(), "D".to_string(), "F".to_string()]);
        focus(&mut a, "D");
        a.on_key(KeyEvent::from(KeyCode::Char('J'))); // gather around D
        assert_eq!(layout(&a), "A C B D F [g] E");
        assert_eq!(a.focused().unwrap().id, "D");
        a.on_key(KeyEvent::from(KeyCode::Char('K'))); // block up one
        assert_eq!(layout(&a), "A B D F C [g] E");
        a.on_key(KeyEvent::from(KeyCode::Char('K')));
        assert_eq!(layout(&a), "B D F A C [g] E");
        a.on_key(KeyEvent::from(KeyCode::Char('K'))); // at the top: nothing
        assert_eq!(layout(&a), "B D F A C [g] E");
        assert_eq!(a.focused().unwrap().id, "D");
        for _ in 0..3 {
            a.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::SHIFT));
        }
        assert_eq!(layout(&a), "A C [g] B D F E", "block crosses the separator into the group");
    }

    #[test]
    fn jk_gathers_at_cursor_when_cursor_not_on_selection() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E"]);
        a.focus = Focus::List;
        a.selected.extend(["A".to_string(), "E".to_string()]);
        focus(&mut a, "C");
        a.on_key(KeyEvent::from(KeyCode::Char('K')));
        assert_eq!(layout(&a), "B A E C D");
        assert_eq!(a.focused().unwrap().id, "C");
    }

    #[test]
    fn new_issue_box_shades_description() {
        use crate::theme::{OVERLAY0, SURFACE1, TEXT};
        let style_of = |a: &mut App, needle: &str| {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, a)).unwrap();
            let buf = term.backend().buffer().clone();
            for y in 0..30u16 {
                let line: String = (0..120u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                if let Some(bx) = line.find(needle) {
                    let x = line[..bx].chars().count() as u16;
                    let c = &buf[(x, y)];
                    return (c.fg, c.modifier.contains(ratatui::style::Modifier::BOLD));
                }
            }
            panic!("{needle} not on screen");
        };
        let (mut a, _rt) = app(&["A"]);
        a.focus = Focus::List;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        assert_eq!(style_of(&mut a, "start with - for"), (OVERLAY0, false), "title placeholder");
        assert_eq!(style_of(&mut a, "Description  (markdown"), (OVERLAY0, false), "description placeholder");
        a.on_paste("Crash on load\nSteps to reproduce");
        a.on_key(KeyEvent::from(KeyCode::Home)); // keep the cursor off the checked text
        assert_eq!(style_of(&mut a, "rash on load"), (TEXT, true), "title bold");
        assert_eq!(style_of(&mut a, "teps to"), (TEXT, false), "description");
        {
            let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
            term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
            let buf = term.backend().buffer().clone();
            let rule = (0..30u16)
                .find_map(|y| {
                    let line: Vec<String> = (0..120u16).map(|x| buf[(x, y)].symbol().to_string()).collect();
                    let x = line.windows(3).position(|w| w[0] == "│" && w[1] == " " && w[2] == "─")?;
                    Some(buf[(x as u16 + 2, y)].fg)
                })
                .expect("a rule between title and description");
            assert_eq!(rule, SURFACE1);
        }
        // a list: every line is a title, no description
        a.input = None;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("- one\n- two");
        assert_eq!(style_of(&mut a, "- two"), (TEXT, true));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(!screen.contains("Description  (markdown") && screen.contains("create 2 issues"), "list mode");
        assert!(screen.contains(" New issues "), "plural title");
        // description lines are dimmed
        a.input = None;
        a.on_key(KeyEvent::from(KeyCode::Char('n')));
        a.on_paste("- one\n  more about one\n- two");
        a.on_key(KeyEvent::from(KeyCode::Home));
        let (desc, _) = style_of(&mut a, "more about");
        assert_ne!(desc, TEXT, "description lines dimmed");
        assert_eq!(style_of(&mut a, "- one"), (TEXT, true), "titles bold");
    }

    #[test]
    fn search_shows_matches_outside_filters_below_divider() {
        let (mut a, _rt) = app(&["Apple", "Banana", "Cherry", "Avocado"]);
        a.project.as_mut().unwrap().items[3].closed = true; // hidden by State = Open
        a.focus = Focus::List;
        for c in ['/', 'a'] {
            a.on_key(KeyEvent::from(KeyCode::Char(c)));
        }
        a.on_key(KeyEvent::from(KeyCode::Enter)); // leave the search box
        let view: Vec<String> = a.view_rows().iter().map(|&r| match r {
            RowRef::Item(i) => a.item(i).id.clone(),
            RowRef::Extra(i) => format!("+{}", a.item(i).id),
            RowRef::Divider => "|".into(),
            RowRef::Sep(_) => "[sep]".into(),
            RowRef::Section(..) => "<section>".into(),
        }).collect();
        assert_eq!(view, vec!["Apple", "Banana", "|", "+Avocado"]);
        // j from Banana skips the divider line
        a.on_key(KeyEvent::from(KeyCode::Char('j')));
        a.on_key(KeyEvent::from(KeyCode::Char('j')));
        assert_eq!(a.focused().unwrap().id, "Avocado");
        assert!(a.cursor_in_extras());
        // can't reorder it, but can act on it
        sent_ops();
        a.on_key(KeyEvent::from(KeyCode::Char('K')));
        assert!(sent_ops().is_empty(), "reorder blocked outside the filters");
        assert_eq!(a.focused().unwrap().id, "Avocado");
        a.on_key(KeyEvent::from(KeyCode::Char('k'))); // back up skips the divider too
        assert_eq!(a.focused().unwrap().id, "Banana");
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(140, 30)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let screen: Vec<String> = (0..30u16).map(|y| (0..140u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        let at = |t: &str| screen.iter().position(|l| l.contains(t));
        assert!(at("1 more match outside the filters").is_some(), "divider label");
        assert!(at("Banana") < at("outside the filters") && at("outside the filters") < at("Avocado"));
        // no extra section without a search
        a.on_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(a.view_rows().len(), a.rows().len());
    }

    fn ms_app() -> (App, tokio::runtime::Runtime) {
        let (mut a, rt) = app(&["A", "B", "C", "D", "E", "F"]);
        for it in a.project.as_mut().unwrap().items.iter_mut() {
            if ["D", "E", "F"].contains(&it.id.as_str()) {
                it.milestone = Some("v2".into());
            }
        }
        (a, rt)
    }

    fn layout_in(a: &App, ms: &str) -> String {
        a.rows_for(&a.filters_for_milestone(&Some(ms.into())), &[])
            .iter()
            .map(|&r| match r {
                RowRef::Item(i) => a.item(i).id.clone(),
                RowRef::Sep(s) => format!("[{}]", a.sep(s).unwrap().name),
                RowRef::Section(c, n) => format!("<{} {n}>", a.project.as_ref().unwrap().columns[c].name),
                _ => "?".into(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn milestone_popup_moves_into_group_of_other_milestone() {
        let (mut a, _rt) = ms_app();
        sep(&mut a, 1, Some("E"), "g");
        assert_eq!(a.milestone_groups(&Some("v2".into()), &[]).iter().map(|g| g.2).collect::<Vec<_>>(), vec![1, 2]);
        a.move_to_milestone_group(&["A".into()], Some("v2".into()), 1);
        assert_eq!(layout_in(&a, "v2"), "D [g] A E F");
        assert_eq!(layout_in(&a, "v1"), "B C");
    }

    #[test]
    fn milestone_popup_moves_to_no_group_top() {
        let (mut a, _rt) = ms_app();
        sep(&mut a, 1, Some("D"), "g");
        a.move_to_milestone_group(&["A".into(), "B".into()], Some("v2".into()), 0);
        assert_eq!(layout_in(&a, "v2"), "A B [g] D E F");
    }

    #[test]
    fn milestone_popup_moves_into_empty_last_group() {
        let (mut a, _rt) = ms_app();
        sep(&mut a, 1, None, "end");
        a.move_to_milestone_group(&["B".into()], Some("v2".into()), 1);
        assert_eq!(layout_in(&a, "v2"), "D E F [end] B");
        assert_eq!(layout_in(&a, "v1"), "A C");
    }

    #[test]
    fn render_milestone_popup_preview() {
        let (mut a, _rt) = ms_app();
        sep(&mut a, 1, Some("E"), "quick fixes");
        focus(&mut a, "A");
        a.open_popup(PopupKind::Milestone);
        // move to v2, then into the group column
        let pp = a.popup.as_mut().unwrap();
        pp.cursor = pp.visible().iter().position(|&i| pp.options[i].name == "v2").unwrap();
        a.popup_key(KeyEvent::from(KeyCode::Right));
        a.popup_key(KeyEvent::from(KeyCode::Down));
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 16)).unwrap();
        term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
        let buf = term.backend().buffer().clone();
        let text: Vec<String> = (0..16u16).map(|y| (0..110u16).map(|x| buf[(x, y)].symbol().to_string()).collect()).collect();
        if std::env::var("SHOW").is_ok() {
            println!("{}", text.join("\n"));
        }
        assert!(text.iter().any(|l| l.contains("quick fixes")), "group column missing");
        assert_eq!(a.popup.as_ref().unwrap().gcursor, 2);
    }

    #[test]
    fn move_up_to_group_lands_at_end() {
        let (mut a, _rt) = app(&["A", "B", "C", "D", "E", "F", "G"]);
        sep(&mut a, 1, Some("C"), "g1");
        sep(&mut a, 2, Some("F"), "maybe");
        focus(&mut a, "G");
        a.move_to_group(1);
        assert_eq!(layout(&a), "A B [g1] C D E G [maybe] F");
    }
}

