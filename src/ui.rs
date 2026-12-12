use crate::app::*;
use crate::model::*;
use crate::theme::*;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Scrollbar, ScrollbarOrientation,
    ScrollbarState, Table, TableState, Wrap,
};
use unicode_width::UnicodeWidthStr;

fn fg(c: Color) -> Style {
    Style::default().fg(c)
}

/// Drop emoji whose display width terminals disagree on (emoji + VS16 like "🛣️",
/// or text-presentation emoji). Mismatched widths leave stray characters behind.
pub fn clean(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut changed = false;
    for (i, &c) in chars.iter().enumerate() {
        let next_vs16 = chars.get(i + 1) == Some(&'\u{FE0F}');
        let narrow_emoji = (c as u32) >= 0x1F000 && unicode_width::UnicodeWidthChar::width(c) == Some(1);
        if c == '\u{FE0F}' || c == '\u{200D}' || next_vs16 || narrow_emoji {
            changed = true;
            continue;
        }
        out.push(c);
    }
    if changed { out.trim().to_string() } else { out }
}

fn trunc(s: &str, max: usize) -> String {
    let s = &clean(s);
    if s.width() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

fn panel_block(focused: bool) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(if focused { LAVENDER } else { SURFACE1 }))
}

/// Draw a "├────┤" rule joining the borders of `outer` at row `y`.
/// `text` with every occurrence of the search words marked (case-insensitive).
/// The background of a search match.
pub fn search_mark_bg() -> Color {
    blend(PEACH, BASE, 0.28)
}

fn highlight(text: &str, query: &str, base: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let mut hit = vec![false; chars.len()];
    for term in query.split_whitespace() {
        let t: Vec<char> = term.chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
        if t.is_empty() || t.len() > lower.len() {
            continue;
        }
        for i in 0..=lower.len() - t.len() {
            if lower[i..i + t.len()] == t[..] {
                hit[i..i + t.len()].iter_mut().for_each(|h| *h = true);
            }
        }
    }
    // a light shade behind the match; the text keeps its color
    let mark = base.bg(search_mark_bg());
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let j = (i..chars.len()).find(|&j| hit[j] != hit[i]).unwrap_or(chars.len());
        out.push(Span::styled(chars[i..j].iter().collect::<String>(), if hit[i] { mark } else { base }));
        i = j;
    }
    out
}

fn rule(f: &mut Frame, outer: Rect, y: u16, focused: bool) {
    rule_color(f, outer, y, if focused { LAVENDER } else { SURFACE1 });
}

fn rule_color(f: &mut Frame, outer: Rect, y: u16, color: Color) {
    let w = outer.width as usize;
    if w < 2 {
        return;
    }
    let s = format!("├{}┤", "─".repeat(w - 2));
    f.render_widget(
        Paragraph::new(s).style(fg(color)),
        Rect { x: outer.x, y, width: outer.width, height: 1 },
    );
}

fn segs(parts: &[(String, Color)], border: Color) -> Line<'static> {
    let mut spans = Vec::new();
    for (t, c) in parts {
        spans.push(Span::styled("┤ ", fg(border)));
        spans.push(Span::styled(t.clone(), fg(*c)));
        spans.push(Span::styled(" ├", fg(border)));
    }
    Line::from(spans).right_aligned()
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    app.hits = Hits::default();
    f.render_widget(Block::default().style(Style::default().bg(BASE).fg(TEXT)), area);
    let rows = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).split(area);
    let (main, footer) = (rows[0], rows[1]);

    if app.project.is_none() {
        draw_loading(f, main, app);
    } else {
        let show_detail = main.width >= 110;
        let cols = if show_detail {
            // the detail panel: 28% of the width plus 10 columns
            let detail = main.width as u32 * 28 / 100 + 10;
            Layout::horizontal([Constraint::Length(25), Constraint::Min(50), Constraint::Length(detail as u16)]).split(main)
        } else {
            Layout::horizontal([Constraint::Length(25), Constraint::Min(30)]).split(main)
        };
        draw_sidebar(f, cols[0], app);
        draw_list(f, cols[1], app);
        app.hits.links.clear();
        if show_detail {
            set_issue_urls(app);
            LINKS.with(|l| l.borrow_mut().clear());
            draw_detail(f, cols[2], app);
            app.hits.detail = cols[2];
            app.hits.links = link_hits(f.buffer_mut(), cols[2]);
            if app.group_prefix {
                draw_group_picker(f, cols[2], app, true);
            }
        } else if app.group_prefix {
            draw_group_picker(f, centered(main, 50, 16), app, false);
        }
    }
    draw_footer(f, footer, app);

    if app.popup.is_some() {
        draw_popup(f, area, app);
    }
    if app.input.as_ref().is_some_and(|ip| ip.kind == InputKind::Body) {
        draw_editor(f, main, app);
    } else if app.input.is_some() {
        draw_input(f, area, app);
    }
    draw_toast(f, main, app);
    if app.help {
        draw_help(f, area);
    }
}

fn draw_loading(f: &mut Frame, area: Rect, app: &App) {
    let ic = icons();
    let text = match &app.load_error {
        Some(e) => vec![
            Line::styled(format!("{} Could not load {}", ic.app, app.name), fg(RED).bold()),
            Line::raw(""),
            Line::styled(e.clone(), fg(SUBTEXT)),
            Line::raw(""),
            Line::styled("r retry · q quit", fg(OVERLAY0)),
        ],
        None => vec![Line::styled(
            format!("{} Loading {} …", ic.app, app.name),
            fg(BLUE).bold(),
        )],
    };
    let h = text.len() as u16;
    let r = Rect { y: area.y + area.height.saturating_sub(h) / 2, height: h.min(area.height), ..area };
    f.render_widget(Paragraph::new(text).alignment(Alignment::Center).wrap(Wrap { trim: true }), r);
}

// ───────────────────────── sidebar ─────────────────────────

fn draw_sidebar(f: &mut Frame, area: Rect, app: &mut App) {
    let ic = icons();
    let area = Rect { x: area.x + 1, width: area.width.saturating_sub(2), ..area };
    let title = app.project.as_ref().map(|p| p.title.clone()).unwrap_or_default();
    let header = vec![
        Line::from(vec![
            Span::styled(format!("{} ", ic.app), fg(BLUE)),
            Span::styled("lazyissue", fg(BLUE).bold()),
            Span::styled(format!(" {}", crate::VERSION), fg(SURFACE1)),
        ]),
        // under the name: as far in as the icon (an emoji is two columns wide) and a space
        Line::styled(
            format!("{}{}", " ".repeat(ic.app.width() + 1), trunc(&title, (area.width as usize).saturating_sub(ic.app.width() + 1))),
            fg(SUBTEXT),
        ),
    ];
    let entries: Vec<(Focus, Vec<Entry>)> = SIDEBAR.iter().map(|&f| (f, app.entries(f))).collect();
    let mut cons = vec![Constraint::Length(3)];
    // the full label list takes the room of the other panels (they show their filter only)
    let labels_open = app.labels_more && app.focus == Focus::Labels;
    let is_folded = |f: &Focus| app.collapsed.contains(f) && app.focus != *f;
    for (i, (f, e)) in entries.iter().enumerate() {
        let folded = is_folded(f);
        // a blank line after a folded title, unless another folded title follows
        let next_folded = entries.get(i + 1).is_none_or(|(n, _)| is_folded(n));
        cons.push(if folded {
            Constraint::Length(if next_folded { 1 } else { 2 })
        } else if labels_open && *f != Focus::Labels {
            Constraint::Length(3.min(e.len() as u16 + 2))
        } else if *f == Focus::Labels {
            Constraint::Min(3)
        } else if *f == Focus::Milestones {
            Constraint::Max(e.len() as u16 + 2)
        } else {
            Constraint::Length(e.len() as u16 + 2)
        });
    }
    let parts = Layout::vertical(cons).split(area);
    f.render_widget(Paragraph::new(header), parts[0]);
    for (i, (panel, e)) in entries.iter().enumerate() {
        let (name, icon) = match panel {
            Focus::Milestones => (if app.is_jira() { "Versions" } else { "Milestones" }, ic.milestone),
            Focus::Status => ("Status", ic.status),
            Focus::State => ("State", ic.state),
            Focus::Type => ("Type", ic.tag),
            _ => ("Labels", ic.tag),
        };
        let hit = draw_section(f, parts[i + 1], app, *panel, i + 1, name, icon, e);
        if let Some((list_rect, offset)) = hit {
            app.sidebar_offsets.insert(*panel, offset);
            app.hits.sidebar.push((*panel, parts[i + 1], list_rect, offset));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_section(
    f: &mut Frame,
    area: Rect,
    app: &App,
    panel: Focus,
    num: usize,
    name: &str,
    icon: &str,
    entries: &[Entry],
) -> Option<(Rect, usize)> {
    let focused = app.focus == panel;
    if area.height < if app.collapsed.contains(&panel) && !focused { 1 } else { 2 } {
        return None;
    }
    let hc = if focused { LAVENDER } else { BLUE };
    let w = area.width as usize;
    let _ = icon;
    let collapsed = app.collapsed.contains(&panel);
    let folded = collapsed && !focused;
    // the number key as a keycap
    let key = Span::styled(num.to_string(), Style::default().fg(MANTLE).bg(if focused { LAVENDER } else { blend(OVERLAY0, BASE, 0.55) }));
    // a filter other than the panel's default (its first entry: All, or State's Open)
    let filtered = app.cursor(panel) != 0;
    let name_style = fg(if filtered && folded { YELLOW } else { hc }).add_modifier(if focused { Modifier::BOLD } else { Modifier::empty() });
    // ▸ folded; ▾ folded but open while focused
    let mark = if folded { "▸ " } else if collapsed { "▾ " } else { "" };
    // the mark sits in the padding left of the sidebar
    if !mark.is_empty() && area.x > 0 {
        f.render_widget(Paragraph::new(Span::styled(mark.trim_end(), fg(OVERLAY0))), Rect { x: area.x - 1, y: area.y, width: 1, height: 1 });
    }
    let mut header = vec![Span::styled(name.to_string(), name_style)];
    if folded {
        // one line: the values of the issue under the cursor (or the selection)
        let described = app.described_items();
        let values: Vec<&str> = if described.is_empty() {
            vec![]
        } else {
            entries
                .iter()
                .filter(|e| e.filter != Filt::Any && described.iter().any(|it| App::panel_match(panel, &e.filter, it)))
                .map(|e| e.label.as_str())
                .collect()
        };
        if !values.is_empty() {
            header.push(Span::styled(": ", fg(OVERLAY0)));
            let room = w.saturating_sub(header.iter().map(|s| s.width()).sum::<usize>() + 4); // " ══" + keycap
            header.push(Span::styled(trunc(&values.join(", "), room), fg(TEXT)));
        }
    }
    let used: usize = header.iter().map(|s| s.width()).sum::<usize>() + key.width();
    header.push(Span::raw(" "));
    // a folded panel: a dark double line
    let rule = if folded { "═" } else { "─" };
    header.push(Span::styled(rule.repeat(w.saturating_sub(used + 1)), fg(if focused { LAVENDER } else { SURFACE1 })));
    header.push(key);
    f.render_widget(Paragraph::new(Line::from(header)), Rect { height: 1, ..area });
    if folded {
        return Some((Rect { y: area.y, height: 0, ..area }, 0));
    }

    let counts = app.counts(panel, entries);
    let sections = app.sections_active(&app.active_filters());
    let cur = app.cursor(panel);
    // Which entries describe the issue under the cursor (Some(true)) or only other
    // selected issues (Some(false))?
    let described = app.described_items();
    let cursor_issue = app.focused();
    let describes = |e: &Entry| -> Option<bool> {
        if e.filter == Filt::Any || described.is_empty() {
            return None;
        }
        // the issue under the cursor (the one in the detail panel): filled
        if let Some(f) = cursor_issue {
            if App::panel_match(panel, &e.filter, f) {
                return Some(true);
            }
        }
        let n = described.iter().filter(|it| App::panel_match(panel, &e.filter, it)).count();
        match cursor_issue {
            // other selected issues: outlined
            Some(_) => (n > 0).then_some(false),
            // no issue under the cursor (a group line): filled = all of them, outlined = some
            None => (n > 0).then_some(n == described.len()),
        }
    };
    let items: Vec<ListItem> = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let active = i == cur;
            let count = if e.more { String::new() } else { counts[i].to_string() };
            let marker = if active { "▍" } else { " " };
            let left_w = w.saturating_sub(count.width() + 4);
            let label = trunc(&e.label, left_w);
            let pad = w.saturating_sub(label.width() + count.width() + 3);
            // Status / label entries keep their color; milestones are plain text.
            let base = if e.dim {
                OVERLAY0
            } else if matches!(panel, Focus::Status | Focus::Labels | Focus::Type) {
                e.color
            } else {
                TEXT
            };
            let mut lstyle = if e.more { fg(OVERLAY0).italic() } else { fg(base) };
            // Status "All" with sections: the open ones are bold, like a table of contents
            if panel == Focus::Status && sections {
                let open = app.project.as_ref().and_then(|p| p.column(&e.label)).is_some_and(|c| !app.is_folded(c));
                if open {
                    lstyle = lstyle.bold();
                }
            }
            if active {
                lstyle = lstyle.fg(if e.color == TEXT { LAVENDER } else { e.color }).bold();
            }
            // Flash entries an edit just moved issues into (fades out).
            let flash = app
                .flash_t()
                .filter(|_| app.flash.iter().any(|(f, l)| *f == panel && *l == e.label));
            if let Some(t) = flash {
                let k = (1.0 - t).powi(2);
                lstyle = lstyle.bg(blend(PEACH, BASE, k * 0.55)).bold();
            }
            ListItem::new(Line::from(vec![
                Span::styled(marker, fg(if focused { LAVENDER } else { BLUE })),
                match describes(e) {
                    Some(true) => Span::styled("•", fg(PEACH).bold()),
                    Some(false) => Span::styled("◦", fg(PEACH)),
                    None => Span::raw(" "),
                },
                Span::styled(label, lstyle),
                Span::raw(" ".repeat(pad)),
                Span::styled(count, fg(if counts[i] == 0 { SURFACE1 } else { OVERLAY0 })),
            ]))
        })
        .collect();
    let r = Rect { y: area.y + 1, height: area.height - 1, ..area };
    let lr = Rect { height: r.height.saturating_sub(1), ..r };
    // scrolled with the wheel: keep the view, don't pull it back to the active entry
    let free = app.sidebar_free.contains(&panel);
    let n = items.len();
    let mut items = items;
    if free && focused {
        if let Some(it) = items.get_mut(cur) {
            *it = std::mem::replace(it, ListItem::new("")).style(Style::default().bg(SURFACE0));
        }
    }
    let offset = *app.sidebar_offsets.get(&panel).unwrap_or(&0);
    let offset = if free { offset.min(n.saturating_sub(lr.height as usize)) } else { offset };
    let mut st = ListState::default().with_offset(offset).with_selected(if free { None } else { Some(cur) });
    let list = List::new(items).highlight_style(if focused {
        Style::default().bg(SURFACE0)
    } else {
        Style::default()
    });
    f.render_stateful_widget(list, lr, &mut st);
    Some((lr, st.offset()))
}

// ───────────────────────── list ─────────────────────────

fn item_icon(it: &Item) -> (&'static str, Color) {
    let ic = icons();
    match (&it.kind, it.closed, it.state_reason.as_deref()) {
        (Kind::Draft, _, _) => (ic.draft, OVERLAY0),
        (Kind::PullRequest, false, _) => (ic.pr, GREEN),
        (Kind::PullRequest, true, Some("MERGED")) => (ic.pr, MAUVE),
        (Kind::PullRequest, true, _) => (ic.pr, RED),
        (_, false, _) => (ic.open, GREEN),
        (_, true, Some("NOT_PLANNED")) => (ic.closed, OVERLAY0),
        (_, true, _) => (ic.closed, MAUVE),
    }
}

/// Everything the rows of one frame share: the columns and per-project lookups.
struct RowCtx {
    cols: Vec<crate::config::ListColumn>,
    /// assignee display name → short name
    people: std::collections::HashMap<String, String>,
    /// all issues share one Jira project: the key column shows only the number
    number_only: bool,
    /// the focused issue (emphasized: bar, bold title, bright number)
    cursor: Option<String>,
    list_focused: bool,
}

/// Person colors: calm, distinct on the dark background.
const PEOPLE: [Color; 6] = [TEAL, PEACH, MAUVE, BLUE, YELLOW, SAPPHIRE];

impl RowCtx {
    fn new(app: &App, show_ms: bool) -> Self {
        use crate::config::ListColumn as C;
        let p = app.project.as_ref();
        let jira = p.is_some_and(|p| p.jira);
        let mut cols = match &app.display.list.columns {
            Some(c) => c.clone(),
            None if jira => vec![C::Type, C::Priority, C::Key, C::Title, C::Assignee, C::Labels, C::Milestone],
            None => vec![C::State, C::Key, C::Type, C::Title, C::Labels, C::StatusName, C::Size, C::Milestone],
        };
        if !show_ms {
            cols.retain(|c| *c != C::Milestone);
        }
        let names = p.into_iter().flat_map(|p| p.items.iter()).flat_map(|i| i.assignees.iter().map(String::as_str));
        let people = crate::people::short_names(names, &app.display.people);
        let mut prefixes = p.into_iter().flat_map(|p| p.items.iter()).filter_map(|i| i.key.as_deref()?.rsplit_once('-').map(|x| x.0));
        let first = prefixes.next();
        let number_only = first.is_some() && prefixes.all(|x| Some(x) == first);
        RowCtx { cols, people, number_only, cursor: app.focused_id(), list_focused: app.focus == Focus::List }
    }

    fn key_text(&self, it: &Item) -> String {
        match (&it.key, it.number) {
            (Some(_), Some(n)) if self.number_only => n.to_string(),
            _ if it.id.starts_with("tmp:") => "#…".into(),
            _ => it.display_id(),
        }
    }

    /// Column widths, given what the table has room for.
    fn widths(&self, app: &App, table_w: u16) -> Vec<Constraint> {
        use crate::config::ListColumn as C;
        let p = app.project.as_ref();
        let items = p.map(|p| p.items.as_slice()).unwrap_or(&[]);
        let w = |c: C| -> u16 {
            match c {
                C::State | C::Priority => 1,
                C::Type => app.display.list.type_icons.values().map(|i| i.width()).max().unwrap_or(1).max(1) as u16,
                C::Key => items.iter().map(|i| self.key_text(i).width()).max().unwrap_or(4).clamp(3, 14) as u16,
                C::Assignee => self.people.values().map(|s| s.width()).max().unwrap_or(0).min(5) as u16,
                C::StatusName => 11,
                C::Size => 3,
                C::Milestone => items.iter().filter_map(|i| i.milestone.as_ref()).map(|m| m.width()).max().unwrap_or(0).clamp(4, 12) as u16,
                C::Title | C::Labels => 0,
            }
        };
        // selection marker + fixed columns + spacing; labels only while the title keeps >= 40
        let fixed: i32 = 1 + self.cols.iter().map(|&c| w(c) as i32 + 1).sum::<i32>();
        let labels_w = (table_w as i32 - fixed - 40).clamp(0, 18) as u16;
        let labels_w = if labels_w < 8 { 0 } else { labels_w };
        let mut v = vec![Constraint::Length(1)];
        for &c in &self.cols {
            v.push(match c {
                C::Title => Constraint::Fill(1),
                C::Labels => Constraint::Length(labels_w),
                c => Constraint::Length(w(c)),
            });
        }
        v
    }
}

/// Color of an issue's status: by its board column's role (Jira) or the status name.
fn status_col(app: &App, it: &Item) -> Color {
    match app.project.as_ref().and_then(|p| p.column(it.status.as_deref()?)) {
        Some(c) => role_color(c.role),
        None => status_color(it.status.as_deref()),
    }
}

/// Priority symbol by distance to the usual priority: ‼ / ↑ above, nothing, ↓ below.
fn priority_mark(app: &App, it: &Item) -> (&'static str, Color) {
    let Some(p) = &app.project else { return (" ", OVERLAY0) };
    let pos = |name: &str| p.priorities.iter().position(|x| x == name);
    match (it.priority.as_deref().and_then(pos), p.usual_priority.as_deref().and_then(pos)) {
        (Some(i), Some(u)) if i + 1 < u => ("‼", PEACH),
        (Some(i), Some(u)) if i < u => ("↑", YELLOW),
        (Some(i), Some(u)) if i > u => ("↓", OVERLAY0),
        _ => (" ", OVERLAY0),
    }
}

/// One issue row of the list table.
fn item_row(app: &App, it: &Item, ctx: &RowCtx) -> Row<'static> {
    use crate::config::ListColumn as C;
    let ic = icons();
    let is_sel = app.selected.contains(&it.id);
    let tcol = if is_sel {
        YELLOW
    } else if it.closed {
        OVERLAY0
    } else {
        TEXT
    };
    let is_cur = ctx.cursor.as_deref() == Some(it.id.as_str());
    let mark = if is_sel {
        Span::styled(ic.selected, fg(YELLOW).bold())
    } else if is_cur {
        Span::styled("▍", fg(if ctx.list_focused { LAVENDER } else { OVERLAY0 }))
    } else {
        Span::raw(" ")
    };
    let mut cells = vec![Cell::from(mark)];
    for &c in &ctx.cols {
        cells.push(match c {
            C::State => {
                let (icon, icol) = item_icon(it);
                Cell::from(Span::styled(icon, fg(icol)))
            }
            C::Type => Cell::from(match &it.issue_type {
                Some(t) => match app.display.list.type_icons.get(t) {
                    Some(icon) => Span::styled(icon.clone(), fg(type_col(app, t))),
                    None => Span::styled("●", fg(type_col(app, t))),
                },
                None => Span::raw(" "),
            }),
            C::Priority => {
                let (m, col) = priority_mark(app, it);
                Cell::from(Span::styled(m, fg(col)))
            }
            C::Key => Cell::from(Span::styled(ctx.key_text(it), fg(if is_cur { SUBTEXT } else { OVERLAY0 }))),
            C::Title => {
                let title = clean(&it.title);
                let base = if is_sel || is_cur { fg(tcol).bold() } else { fg(tcol) };
                // a prefix naming the issue's labels takes their accent color
                let mut spans = Vec::new();
                let rest = match title_prefix_labels(&title, &it.labels) {
                    Some((n, _)) => {
                        let at = title.char_indices().nth(n).map_or(title.len(), |(i, _)| i);
                        spans.extend(highlight(&title[..at], &app.search, base.fg(PREFIX_COLOR)));
                        title[at..].to_string()
                    }
                    None => title,
                };
                spans.extend(highlight(&rest, &app.search, base));
                Cell::from(Line::from(spans))
            }
            C::Assignee => Cell::from(match it.assignees.first().and_then(|a| Some((a, ctx.people.get(a)?))) {
                Some((a, s)) => {
                    let style = fg(PEOPLE[crate::people::color_index(s, PEOPLE.len())]);
                    // your own issues stand out
                    let me = app.project.as_ref().is_some_and(|p| !p.viewer.is_empty() && *a == p.viewer);
                    Span::styled(s.clone(), if me { style.bold() } else { style })
                }
                None => Span::raw(""),
            }),
            C::Labels => Cell::from(Line::from(match title_prefix_labels(&clean(&it.title), &it.labels) {
                // the labels the title names come first, in the prefix's color
                Some((_, named)) => {
                    let mut v: Vec<Span> = Vec::new();
                    for n in &named {
                        if !v.is_empty() {
                            v.push(Span::raw(" "));
                        }
                        v.push(Span::styled(clean(n), fg(PREFIX_COLOR)));
                    }
                    let others: Vec<Label> = it.labels.iter().filter(|l| !named.contains(&l.name)).cloned().collect();
                    if !others.is_empty() && !v.is_empty() {
                        v.push(Span::raw(" "));
                    }
                    v.extend(label_spans(&others));
                    v
                }
                None => label_spans(&it.labels),
            })),
            C::StatusName => Cell::from(Span::styled(it.status.clone().unwrap_or_default(), fg(status_color(it.status.as_deref())))),
            C::Size => Cell::from(Span::styled(
                it.size.clone().unwrap_or_default(),
                fg(it.size.as_deref().map(size_color).unwrap_or(OVERLAY0)),
            )),
            C::Milestone => Cell::from(Span::styled(clean(&it.milestone.clone().unwrap_or_default()), fg(BLUE))),
        });
    }
    if is_sel {
        // faint yellow tint across the whole row
        Row::new(cells).style(Style::default().bg(blend(YELLOW, BASE, SELECT_TINT)))
    } else {
        Row::new(cells)
    }
}

/// Background tint of selected rows (share of YELLOW over BASE).
const SELECT_TINT: f32 = 0.13;
/// The same, under the cursor: brighter than both a selected row and the cursor alone.
const SELECT_CURSOR_TINT: f32 = 0.24;

/// Background of the row under the cursor (a selected one keeps its tint, brighter).
fn cursor_bg(app: &App, focused: bool) -> Color {
    let selected = app.focused().is_some_and(|it| app.selected.contains(&it.id));
    match (selected, focused) {
        (true, true) => blend(YELLOW, BASE, SELECT_CURSOR_TINT),
        (true, false) => blend(YELLOW, BASE, (SELECT_TINT + SELECT_CURSOR_TINT) / 2.0),
        (false, true) => SURFACE0,
        (false, false) => Color::Rgb(0x28, 0x28, 0x3a),
    }
}

/// A detail field with several values: whole values packed into lines of `width`;
/// wrapped lines start in the value column (under the first value, not the name).
fn field_lines(key: Span<'static>, values: Vec<Span<'static>>, sep: &str, width: usize) -> Vec<Line<'static>> {
    let indent = key.width();
    let room = width.saturating_sub(indent).max(10);
    let mut out: Vec<Line> = Vec::new();
    let mut cur: Vec<Span> = vec![key];
    let mut used = 0;
    let n = values.len();
    for (i, v) in values.into_iter().enumerate() {
        let tail = if i + 1 < n { sep.trim_end() } else { "" };
        let wid = v.width() + tail.width();
        if used > 0 && used + 1 + wid > room {
            out.push(Line::from(std::mem::replace(&mut cur, vec![Span::raw(" ".repeat(indent))])));
            used = 0;
        }
        if used > 0 {
            cur.push(Span::raw(" "));
            used += 1;
        }
        let style = v.style;
        cur.push(v);
        if !tail.is_empty() {
            cur.push(Span::styled(tail.to_string(), style));
        }
        used += wid;
    }
    out.push(Line::from(cur));
    out
}

/// Mark the search words in rendered lines (detail panel), keeping each span's style.
fn mark_matches(lines: Vec<Line<'static>>, query: &str) -> Vec<Line<'static>> {
    if query.trim().is_empty() {
        return lines;
    }
    lines
        .into_iter()
        .map(|l| {
            let spans: Vec<Span> = l.spans.into_iter().flat_map(|s| highlight(&s.content, query, s.style)).collect();
            Line { spans, ..l }
        })
        .collect()
}

/// Color of a title prefix and the labels it names.
const PREFIX_COLOR: Color = SAPPHIRE;

/// A title prefix that names the issue's labels, like `Summary:` or `Admintool/Codes:`:
/// (prefix length in chars, including the colon; the labels it names). Every part
/// (split at `/` and `,`) must be a label of the issue, ignoring case, spaces, `-`, `_`.
pub fn title_prefix_labels(title: &str, labels: &[Label]) -> Option<(usize, Vec<String>)> {
    let colon = title.find(": ")?;
    let prefix = &title[..colon];
    if prefix.trim().is_empty() || prefix.chars().count() > 40 {
        return None;
    }
    let norm = |s: &str| s.chars().filter(|c| !matches!(c, ' ' | '-' | '_')).flat_map(char::to_lowercase).collect::<String>();
    let mut found = Vec::new();
    for part in prefix.split(['/', ',']).map(str::trim) {
        let l = labels.iter().find(|l| !part.is_empty() && norm(&l.name) == norm(part))?;
        found.push(l.name.clone());
    }
    Some((prefix.chars().count() + 1, found))
}

fn label_spans(labels: &[Label]) -> Vec<Span<'static>> {
    let mut v = Vec::new();
    for (i, l) in labels.iter().enumerate() {
        if i > 0 {
            v.push(Span::raw(" "));
        }
        v.push(Span::styled(clean(&l.name), fg(label_color(&l.color))));
    }
    v
}

fn draw_list(f: &mut Frame, area: Rect, app: &mut App) {
    let ic = icons();
    let focused = app.focus == Focus::List;
    // Modes color the whole frame, so they can't be missed: typing a search (peach),
    // issues selected (yellow).
    let mode = if app.search_active {
        Some(PEACH)
    } else if !app.selected.is_empty() {
        Some(YELLOW)
    } else {
        None
    };
    let border = mode.unwrap_or(if focused { LAVENDER } else { SURFACE1 });
    let vis = app.view_rows();

    let mut crumbs: Vec<String> = Vec::new();
    for &pf in &SIDEBAR {
        let es = app.entries(pf);
        if let Some(e) = es.get(app.cursor(pf)) {
            if e.filter != Filt::Any || pf == Focus::Milestones {
                crumbs.push(if pf == Focus::Milestones && e.filter == Filt::Any {
                    "All milestones".into()
                } else {
                    e.label.clone()
                });
            }
        }
    }

    let sel = app.selected.len();
    let mut bottom = vec![("manual order".to_string(), SUBTEXT)];
    if sel > 0 {
        bottom.push((format!("{} {sel} selected", ic.selected), YELLOW));
    }
    let pos = if vis.is_empty() { 0 } else { app.list_cursor + 1 };
    bottom.push((format!("{pos}/{}", vis.len()), SUBTEXT));

    let block = panel_block(focused)
        .border_style(fg(border))
        .title(Line::from(vec![
            Span::styled("┤", fg(border)),
            Span::styled(" 0 ", fg(if mode.is_some() || focused { border } else { OVERLAY0 })),
            Span::styled("├", fg(border)),
        ]))
        .title_bottom(segs(&bottom, border));
    let inner = block.inner(area);
    f.render_widget(block, area);
    if inner.height < 4 {
        return;
    }

    // Title row, rule, search row, table
    let title = Line::from(vec![
        Span::styled(format!(" {} ", ic.milestone), fg(GREEN)),
        Span::styled(clean(&crumbs.join("  ›  ")), fg(BLUE).bold()),
    ]);
    f.render_widget(Paragraph::new(title), Rect { height: 1, ..inner });
    rule_color(f, area, inner.y + 1, border);
    // all matching issues, including those in folded sections and outside the filters
    let matches = app.visible().len() + app.extra_matches().len();
    let found = if app.search.trim().is_empty() {
        String::new()
    } else {
        format!("   {matches} match{}", if matches == 1 { "" } else { "es" })
    };
    let search = if app.search_active {
        Line::from(vec![
            Span::styled(format!(" {} ", ic.search), fg(PEACH).bold()),
            Span::styled(app.search.clone(), fg(TEXT).bold()),
            Span::styled("▏", fg(PEACH)),
            Span::styled(found, fg(PEACH)),
            Span::styled(
                if app.search.is_empty() { "title, description, labels, people" } else { "   enter keep · esc clear" },
                fg(if app.search.is_empty() { OVERLAY0 } else { SUBTEXT }),
            ),
        ])
        .style(Style::default().bg(blend(PEACH, BASE, 0.22)))
    } else if !app.search.is_empty() {
        Line::from(vec![
            Span::styled(format!(" {} ", ic.search), fg(YELLOW).bold()),
            Span::styled(app.search.clone(), fg(YELLOW).bold()),
            Span::styled(found, fg(YELLOW)),
            Span::styled("   esc clear", fg(OVERLAY0)),
        ])
        .style(Style::default().bg(blend(YELLOW, BASE, 0.12)))
    } else {
        Line::from(vec![
            Span::styled(format!(" {} ", ic.search), fg(GREEN)),
            Span::styled("Search", fg(OVERLAY0)),
        ])
    };
    f.render_widget(Paragraph::new(search), Rect { y: inner.y + 2, height: 1, ..inner });
    app.hits.list = area;
    app.hits.search = Rect { y: inner.y + 2, height: 1, ..inner };

    let table_area = Rect { y: inner.y + 3, height: inner.height - 3, ..inner };
    app.list_height = table_area.height as usize;
    if vis.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled("No issues match", fg(OVERLAY0))).alignment(Alignment::Center),
            Rect { y: table_area.y + 1, height: 1, ..table_area },
        );
        return;
    }

    let show_ms = app.filter_of(Focus::Milestones) == Filt::Any;
    let ctx = RowCtx::new(app, show_ms);
    let p = app.project.as_ref().unwrap();
    // Items currently gliding (drawn on top later; their slot stays empty).
    let anim_t = app
        .anim
        .as_ref()
        .map(|a| a.start.elapsed().as_secs_f32() / ANIM_DURATION.as_secs_f32())
        .filter(|t| *t < 1.0);
    let flying: Vec<(String, i32)> = match (anim_t, &app.anim) {
        (Some(_), Some(a)) => a.items.clone(),
        _ => vec![],
    };
    // Landed: highlight fading out (k = 1 → 0).
    let landed: Option<(f32, &Vec<(String, i32)>)> = app.anim.as_ref().and_then(|a| {
        let since = a.start.elapsed().checked_sub(ANIM_DURATION)?;
        let k = 1.0 - since.as_secs_f32() / LAND_FADE.as_secs_f32();
        (k > 0.0).then_some((k * k, &a.items))
    });
    // scrolled with the wheel: keep the view instead of pulling it back to the cursor
    let free = app.list_free == Some(app.list_cursor);
    // the cursor row's background is its row style: the table's highlight style would be
    // painted over the search marks
    let cur_bg = Style::default().bg(cursor_bg(app, focused));
    let rows: Vec<Row> = vis
        .iter()
        .enumerate()
        .map(|(k, &r)| (!free && k == app.list_cursor, r))
        .map(|(is_cur, r)| match r {
            RowRef::Item(i) if is_cur && !flying.iter().any(|(id, _)| *id == p.items[i].id) => item_row(app, &p.items[i], &ctx).style(cur_bg),
            RowRef::Extra(i) if is_cur => item_row(app, &p.items[i], &ctx).style(cur_bg.add_modifier(Modifier::DIM)),
            RowRef::Item(i) if !flying.iter().any(|(id, _)| *id == p.items[i].id) => {
                let row = item_row(app, &p.items[i], &ctx);
                match landed {
                    Some((k, ids)) if ids.iter().any(|(id, _)| *id == p.items[i].id) => {
                        row.style(Style::default().bg(blend(LAVENDER, BASE, MOVE_GLOW * k)))
                    }
                    _ => row,
                }
            }
            // search match outside the filters: dimmed a little
            RowRef::Extra(i) => item_row(app, &p.items[i], &ctx).style(Style::default().add_modifier(Modifier::DIM)),
            // separators, section headers: drawn on top later, the cursor tint below them
            _ if is_cur => Row::new(vec![Cell::from("")]).style(cur_bg),
            _ => Row::new(vec![Cell::from("")]),
        })
        .collect();

    let widths = ctx.widths(app, table_area.width);
    let table = Table::new(rows, widths.clone()).column_spacing(1);
    if !free {
        app.list_free = None;
    }
    let offset = if free { app.list_offset.min(vis.len().saturating_sub(table_area.height as usize)) } else { app.list_offset };
    let mut st = TableState::default()
        .with_offset(offset)
        .with_selected(if free { None } else { Some(app.list_cursor) });
    f.render_stateful_widget(table, table_area, &mut st);
    app.list_offset = st.offset();
    if free && app.list_cursor >= app.list_offset && app.list_cursor < app.list_offset + table_area.height as usize {
        let y = table_area.y + (app.list_cursor - app.list_offset) as u16;
        let bg = if focused { SURFACE0 } else { Color::Rgb(0x28, 0x28, 0x3a) };
        f.buffer_mut().set_style(Rect { y, height: 1, ..table_area }, Style::default().bg(bg));
    }
    // Rows changed from outside (another person, another tool): a fading glow.
    if let Some(p) = app.project.as_ref() {
        for k in app.list_offset..(app.list_offset + table_area.height as usize).min(vis.len()) {
            let (RowRef::Item(i) | RowRef::Extra(i)) = vis[k] else { continue };
            if let Some(t) = app.remote_flash_t(&p.items[i].id) {
                let glow = (1.0 - t).powi(2) * 0.45;
                let y = table_area.y + (k - app.list_offset) as u16;
                f.buffer_mut().set_style(Rect { y, height: 1, ..table_area }, Style::default().bg(blend(SAPPHIRE, BASE, glow)));
            }
        }
    }
    // Gliding items: ease-out from old to new screen row.
    if let Some(t) = anim_t {
        let e = 1.0 - (1.0 - t).powi(3);
        let p = app.project.as_ref().unwrap();
        for (id, old_y) in &flying {
            let Some(new_idx) = vis.iter().position(|r| matches!(r, RowRef::Item(i) if p.items[*i].id == *id)) else {
                continue;
            };
            // Off-screen targets: glide to just past the visible edge over the full
            // duration instead of leaving the screen within a frame or two.
            let new_y = (new_idx as i32 - app.list_offset as i32).clamp(0, table_area.height as i32 - 1);
            let y = (*old_y as f32 + (new_y - old_y) as f32 * e).round() as i32;
            if y < 0 || y >= table_area.height as i32 {
                continue;
            }
            let Some(it) = p.items.iter().find(|i| i.id == *id) else { continue };
            let r = Rect { y: table_area.y + y as u16, height: 1, ..table_area };
            f.render_widget(Clear, r);
            f.render_widget(
                Table::new(vec![item_row(app, it, &ctx)], widths.clone())
                    .column_spacing(1)
                    .style(Style::default().bg(blend(LAVENDER, BASE, MOVE_GLOW))),
                r,
            );
        }
    }
    // Scrollbar on the right border of the list frame (only when it overflows).
    let total = vis.len();
    let view = table_area.height as usize;
    if total > view {
        let mut sb = ScrollbarState::new(total.saturating_sub(view))
            .position(app.list_offset)
            .viewport_content_length(view);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .thumb_symbol("┃")
                .track_style(fg(border))
                .thumb_style(fg(if focused { LAVENDER } else { OVERLAY0 })),
            Rect { y: table_area.y, height: table_area.height, ..area },
            &mut sb,
        );
    }
    app.hits.table = table_area;
    // Separator rows: a full-width numbered line with the group name.
    let mut group = 0;
    for (k, r) in vis.iter().enumerate() {
        if *r == RowRef::Divider && k >= app.list_offset && k < app.list_offset + table_area.height as usize {
            let n = vis.len() - k - 1;
            let label = format!(" {n} more match{} outside the filters ", if n == 1 { "" } else { "es" });
            let w = table_area.width as usize;
            let line = Line::from(vec![
                Span::styled("╌╌", fg(OVERLAY0)),
                Span::styled(label.clone(), fg(SUBTEXT).italic()),
                Span::styled("╌".repeat(w.saturating_sub(2 + label.width())), fg(OVERLAY0)),
            ]);
            let y = table_area.y + (k - app.list_offset) as u16;
            f.render_widget(Paragraph::new(line), Rect { y, height: 1, ..table_area });
            continue;
        }
        if let RowRef::Section(c, n) = *r {
            if k < app.list_offset || k >= app.list_offset + table_area.height as usize {
                continue;
            }
            let Some(col) = app.project.as_ref().and_then(|p| p.columns.get(c)) else { continue };
            let folded = app.is_folded(col);
            let color = if col.role == Role::Closed { OVERLAY0 } else { role_color(col.role) };
            let y = table_area.y + (k - app.list_offset) as u16;
            let w = table_area.width as usize;
            let head = format!("{} {} ", if folded { "▸" } else { "▾" }, clean(&col.name));
            let count = format!(" {n} ");
            let line = Line::from(vec![
                Span::styled(head.clone(), fg(color).bold()),
                Span::styled(count.clone(), fg(OVERLAY0)),
                Span::styled("─".repeat(w.saturating_sub(head.width() + count.width())), fg(SURFACE0)),
            ]);
            let mut style = Style::default().bg(blend(color, BASE, 0.07));
            if k == app.list_cursor {
                style = style.bg(if focused { SURFACE0 } else { Color::Rgb(0x28, 0x28, 0x3a) });
            }
            f.render_widget(Paragraph::new(line).style(style), Rect { y, height: 1, ..table_area });
            continue;
        }
        let RowRef::Sep(sid) = r else { continue };
        group += 1;
        if k < app.list_offset || k >= app.list_offset + table_area.height as usize {
            continue;
        }
        let name = app.sep(*sid).map(|s| clean(&s.name)).unwrap_or_default();
        let y = table_area.y + (k - app.list_offset) as u16;
        let w = table_area.width as usize;
        let label = if name.is_empty() { String::new() } else { format!(" {name} ") };
        let num = format!("{group} ");
        let line = Line::from(vec![
            Span::styled(num.clone(), fg(PEACH).bold()),
            Span::styled("──", fg(OVERLAY0)),
            Span::styled(label.clone(), fg(YELLOW).bold()),
            Span::styled("─".repeat(w.saturating_sub(2 + num.width() + label.width())), fg(OVERLAY0)),
        ]);
        let mut style = Style::default();
        if k == app.list_cursor {
            style = style.bg(if focused { SURFACE0 } else { Color::Rgb(0x28, 0x28, 0x3a) });
        }
        f.render_widget(Paragraph::new(line).style(style), Rect { y, height: 1, ..table_area });
    }
    // Drop indicator while dragging a row
    if let Some(d) = &app.drag {
        if let Some(over) = d.over.filter(|&o| o != d.from_row) {
            if over >= app.list_offset && over < app.list_offset + table_area.height as usize {
                let y = table_area.y + (over - app.list_offset) as u16;
                let below = over > d.from_row;
                let r = Rect { y, height: 1, ..table_area };
                f.buffer_mut().set_style(r, Style::default().bg(SURFACE1));
                let mark = if below { "▼" } else { "▲" };
                f.render_widget(Paragraph::new(Span::styled(mark, fg(LAVENDER).bold())), Rect { width: 1, ..r });
            }
        }
    }
}

// ───────────────────────── detail ─────────────────────────

/// What a link in rendered markdown points to.
#[derive(Clone, Debug, PartialEq)]
pub enum LinkTarget {
    Url(String),
    /// an issue of the project: (item id, its URL)
    Issue(String, String),
}

thread_local! {
    /// Links of the frame being drawn (ids are their positions), and the project's
    /// issues by URL (url → item id, "#123", title), set before the detail panel draws.
    static LINKS: std::cell::RefCell<Vec<LinkTarget>> = const { std::cell::RefCell::new(Vec::new()) };
    static ISSUE_URLS: std::cell::RefCell<std::collections::HashMap<String, (String, String, String)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// A URL without query, fragment and trailing slash: how issue links are matched.
fn url_key(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or(url).trim_end_matches('/')
}

/// The project's issues by URL, for links to them in descriptions and comments.
fn set_issue_urls(app: &App) {
    let map = app
        .project
        .as_ref()
        .map(|p| {
            p.items
                .iter()
                .filter_map(|it| {
                    let url = it.url.as_deref()?;
                    let num = match (&it.key, it.number) {
                        (Some(k), _) => format!("#{}", k.rsplit('-').next().unwrap_or(k)),
                        (None, Some(n)) => format!("#{n}"),
                        (None, None) => return None,
                    };
                    Some((url_key(url).to_string(), (it.id.clone(), num, clean(&it.title))))
                })
                .collect()
        })
        .unwrap_or_default();
    ISSUE_URLS.with(|m| *m.borrow_mut() = map);
}

/// Where the links ended up on screen (after wrapping): each copy icon carries its
/// link's id; the underlined text before it (also its end on the row above) is the link.
fn link_hits(buf: &ratatui::buffer::Buffer, area: Rect) -> Vec<(Rect, crate::app::LinkAction)> {
    use crate::app::LinkAction as A;
    let links = LINKS.with(|l| l.borrow().clone());
    let is_text = |x: u16, y: u16| {
        let c = &buf[(x, y)];
        c.fg == LINK_COLOR && c.modifier.contains(Modifier::UNDERLINED)
    };
    let tag = |x: u16, y: u16| -> Option<usize> {
        let c = &buf[(x, y)];
        match c.underline_color {
            Color::Rgb(a, b, d) if !c.modifier.contains(Modifier::UNDERLINED) => {
                Some(((a as usize) << 16) | ((b as usize) << 8) | d as usize)
            }
            _ => None,
        }
    };
    let mut out = Vec::new();
    for y in area.top()..area.bottom() {
        let mut x = area.left();
        while x < area.right() {
            let Some(id) = tag(x, y) else {
                x += 1;
                continue;
            };
            let start = x;
            while x < area.right() && tag(x, y) == Some(id) {
                x += 1;
            }
            let Some(target) = links.get(id) else { continue };
            let (text_action, url) = match target {
                LinkTarget::Url(u) => (A::Open(u.clone()), u.clone()),
                LinkTarget::Issue(i, u) => (A::Reveal(i.clone()), u.clone()),
            };
            out.push((Rect::new(start, y, x - start, 1), A::Copy(url)));
            // the text: left of the space before the icon
            let mut l = start.saturating_sub(1);
            while l > area.left() && is_text(l - 1, y) {
                l -= 1;
            }
            if l + 1 < start {
                out.push((Rect::new(l, y, start - 1 - l, 1), text_action.clone()));
            }
            // wrapped: its beginning ends the row above
            if y > area.top() && (area.left()..l).all(|x| !is_text(x, y)) {
                let py = y - 1;
                if let Some(end) = (area.left()..area.right()).rev().find(|&x| buf[(x, py)].symbol().trim() != "" && buf[(x, py)].symbol() != "│") {
                    if is_text(end, py) {
                        let mut b = end;
                        while b > area.left() && is_text(b - 1, py) {
                            b -= 1;
                        }
                        out.push((Rect::new(b, py, end + 1 - b, 1), text_action));
                    }
                }
            }
        }
    }
    out
}

/// The color of links.
const LINK_COLOR: Color = SAPPHIRE;

/// A URL shortened for display: the domain without `www.`, then `/…` if there is more.
pub fn short_url(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    match rest.split_once(['/', '?', '#']) {
        Some((host, more)) if !more.is_empty() => format!("{host}/…"),
        Some((host, _)) => host.to_string(),
        None => rest.to_string(),
    }
}

/// A link: its text (underlined), then a copy icon that carries the link's id.
fn link_spans(text: Option<&str>, url: &str, base: Style) -> Vec<Span<'static>> {
    let issue = ISSUE_URLS.with(|m| m.borrow().get(url_key(url)).cloned());
    let (shown, target) = match issue {
        Some((id, num, title)) => (
            text.map(str::to_string).unwrap_or_else(|| format!("{num}: {}", trunc(&title, 32))),
            LinkTarget::Issue(id, url.to_string()),
        ),
        None => (text.map(str::to_string).unwrap_or_else(|| short_url(url)), LinkTarget::Url(url.to_string())),
    };
    let id = LINKS.with(|l| {
        let mut l = l.borrow_mut();
        l.push(target);
        l.len() - 1
    });
    // the id rides in the icon's underline color (invisible: the icon isn't underlined)
    let tag = Color::Rgb((id >> 16) as u8, (id >> 8) as u8, id as u8);
    vec![
        Span::styled(shown, base.fg(LINK_COLOR).underlined()),
        Span::raw(" "),
        Span::styled(icons().copy.to_string(), Style { underline_color: Some(tag), ..fg(OVERLAY0) }),
    ]
}

/// The end of a bare URL starting at the beginning of `s`.
fn url_len(s: &str) -> usize {
    let end = s.find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\'' | ')' | ']' | '|')).unwrap_or(s.len());
    s[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']).len()
}

fn inline(s: &str, base: Style) -> Vec<Span<'static>> {
    let ic = icons();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut rest = s;
    macro_rules! flush {
        () => {
            if !buf.is_empty() {
                out.push(Span::styled(std::mem::take(&mut buf), base));
            }
        };
    }
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('`') {
            if let Some(end) = r.find('`') {
                flush!();
                out.push(Span::styled(r[..end].to_string(), base.fg(PEACH)));
                rest = &r[end + 1..];
                continue;
            }
        }
        if let Some(r) = rest.strip_prefix("**") {
            if let Some(end) = r.find("**") {
                flush!();
                out.push(Span::styled(r[..end].to_string(), base.bold()));
                rest = &r[end + 2..];
                continue;
            }
        }
        let img = rest.starts_with("![");
        if img || rest.starts_with('[') {
            let start = if img { 2 } else { 1 };
            if let Some(close) = rest.find("](") {
                if let Some(end) = rest[close..].find(')') {
                    let text = &rest[start..close];
                    if !text.contains('[') {
                        flush!();
                        if img {
                            let alt = if text.is_empty() { "image" } else { text };
                            out.push(Span::styled(format!("{} {alt}", ic.image), base.fg(TEAL)));
                        } else {
                            let url = &rest[close + 2..close + end];
                            out.extend(link_spans(Some(text), url, base));
                        }
                        rest = &rest[close + end + 1..];
                        continue;
                    }
                }
            }
        }
        // <https://…> and bare URLs (at a word start)
        if rest.starts_with("<http://") || rest.starts_with("<https://") {
            if let Some(end) = rest.find('>') {
                flush!();
                out.extend(link_spans(None, &rest[1..end], base));
                rest = &rest[end + 1..];
                continue;
            }
        }
        if (rest.starts_with("http://") || rest.starts_with("https://")) && buf.chars().last().is_none_or(|c| c.is_whitespace() || c == '(') {
            let n = url_len(rest);
            flush!();
            out.extend(link_spans(None, &rest[..n], base));
            rest = &rest[n..];
            continue;
        }
        if rest.starts_with("<img") {
            if let Some(end) = rest.find('>') {
                flush!();
                out.push(Span::styled(format!("{} image", ic.image), base.fg(TEAL)));
                rest = &rest[end + 1..];
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        buf.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    flush!();
    out
}

pub fn markdown(body: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let (mut in_code, mut in_comment) = (false, false);
    let body = clean(&body.replace("\r\n", "\n"));
    for l in body.lines() {
        let t = l.trim_start();
        if in_comment {
            if l.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        if t.starts_with("<!--") {
            in_comment = !l.contains("-->");
            continue;
        }
        if t.starts_with("```") {
            in_code = !in_code;
            out.push(Line::styled(format!("  {}", "╌".repeat(20)), fg(SURFACE1)));
            continue;
        }
        if in_code {
            out.push(Line::styled(format!("  {l}"), fg(PEACH)));
            continue;
        }
        let indent = " ".repeat(l.len() - t.len());
        let base = fg(TEXT);
        if t.starts_with('#') {
            let h = t.trim_start_matches('#').trim();
            out.push(Line::from(inline(h, fg(BLUE).bold())));
        } else if let Some(r) = t.strip_prefix("- [ ] ").or_else(|| t.strip_prefix("* [ ] ")) {
            let mut s = vec![Span::raw(indent), Span::styled("☐ ", fg(OVERLAY0))];
            s.extend(inline(r, base));
            out.push(Line::from(s));
        } else if let Some(r) = t
            .strip_prefix("- [x] ")
            .or_else(|| t.strip_prefix("- [X] "))
            .or_else(|| t.strip_prefix("* [x] "))
        {
            let mut s = vec![Span::raw(indent), Span::styled("☑ ", fg(GREEN))];
            s.extend(inline(r, fg(SUBTEXT)));
            out.push(Line::from(s));
        } else if let Some(r) = t.strip_prefix("- ").or_else(|| t.strip_prefix("* ")) {
            let mut s = vec![Span::raw(indent), Span::styled("• ", fg(LAVENDER))];
            s.extend(inline(r, base));
            out.push(Line::from(s));
        } else if let Some(r) = t.strip_prefix('>') {
            let mut s = vec![Span::styled("▎ ", fg(SURFACE1))];
            s.extend(inline(r.trim_start(), fg(SUBTEXT).italic()));
            out.push(Line::from(s));
        } else {
            let mut s = vec![Span::raw(indent)];
            s.extend(inline(t, base));
            out.push(Line::from(s));
        }
    }
    // collapse runs of blank lines
    let mut res: Vec<Line> = Vec::new();
    for l in out {
        let blank = l.width() == 0 || l.spans.iter().all(|s| s.content.trim().is_empty());
        let prev_blank = res
            .last()
            .map_or(true, |p| p.width() == 0 || p.spans.iter().all(|s| s.content.trim().is_empty()));
        if !(blank && prev_blank) {
            res.push(l);
        }
    }
    res
}

/// Wrap list items and quotes to `width` with a hanging indent: continuation lines
/// start under the item's text (quotes repeat their bar). Other lines are left to the
/// paragraph's own wrapping.
pub fn hang_wrap(lines: Vec<Line<'static>>, width: usize) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    for line in lines {
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        let lead = text.len() - text.trim_start().len();
        let rest = &text[lead..];
        let marker = ["• ", "☐ ", "☑ ", "▎ "].iter().find(|m| rest.starts_with(**m)).map(|m| m.width()).or_else(|| {
            let digits = rest.chars().take_while(|c| c.is_ascii_digit()).count();
            (digits > 0 && rest[digits..].starts_with(". ")).then_some(digits + 2)
        });
        let Some(marker) = marker else {
            out.push(line);
            continue;
        };
        let hang = text[..lead].width() + marker;
        if line.width() <= width || hang + 10 > width {
            out.push(line);
            continue;
        }
        let quote = rest.starts_with("▎ ");
        let prefix = |style: Style| -> Vec<Span<'static>> {
            if quote {
                vec![Span::raw(" ".repeat(hang - 2)), Span::styled("▎ ", style)]
            } else {
                vec![Span::raw(" ".repeat(hang))]
            }
        };
        let bar_style = line.spans.iter().find(|s| s.content.contains('▎')).map_or(Style::default(), |s| s.style);
        // words (with their trailing spaces), each with its span's style
        let mut words: Vec<(String, Style)> = Vec::new();
        for s in &line.spans {
            let mut cur = String::new();
            for ch in s.content.chars() {
                if ch != ' ' && cur.ends_with(' ') {
                    words.push((std::mem::take(&mut cur), s.style));
                }
                cur.push(ch);
            }
            if !cur.is_empty() {
                words.push((cur, s.style));
            }
        }
        let mut row: Vec<Span> = Vec::new();
        let mut used = 0;
        for (wd, st) in words {
            let ww = wd.trim_end().width();
            if used > hang && used + ww > width {
                out.push(Line::from(std::mem::take(&mut row)));
                row = prefix(bar_style);
                used = hang;
                if wd.trim().is_empty() {
                    continue;
                }
            }
            used += wd.width();
            row.push(Span::styled(wd, st));
        }
        if !row.is_empty() {
            out.push(Line::from(row));
        }
    }
    out
}

/// Nothing to show (cursor on a group header): a cat, washing itself. Hidden when
/// the panel is too small.
const IDLE_CAT: [&str; 7] = [
    r"  /\_/\  ",
    r" ( -.- ) ",
    r"  \ ~°)  ",
    r"  /   \  ",
    r" (  |  ) ",
    r"  ^^ ^^  ",
    "",
];

fn draw_idle_cat(f: &mut Frame, area: Rect) {
    let caption = "*lick* *lick*";
    let h = IDLE_CAT.len() as u16 + 1;
    if area.height < h + 6 || area.width < caption.width() as u16 + 2 {
        return;
    }
    let mut lines: Vec<Line> = IDLE_CAT.iter().map(|l| Line::styled(*l, fg(OVERLAY0))).collect();
    lines.push(Line::styled(caption, fg(SURFACE1).italic()));
    let y = area.y + (area.height.saturating_sub(h)) / 2;
    f.render_widget(Paragraph::new(lines).alignment(Alignment::Center), Rect { y, height: h, ..area });
}

fn draw_detail(f: &mut Frame, area: Rect, app: &App) {
    let ic = icons();
    let focused = app.focus == Focus::Detail;
    // Frameless: a sidebar-style header line, content below.
    let area = Rect { x: area.x + 2, width: area.width.saturating_sub(3), ..area };
    let num = app
        .focused()
        .map(|it| Some(it.display_id()).filter(|s| !s.is_empty()).unwrap_or_else(|| "draft".into()))
        .unwrap_or_default();
    let head = format!("{num} ");
    let tail = " 6";
    let fill = (area.width as usize).saturating_sub(head.width() + tail.width());
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(head, if focused { fg(LAVENDER).bold() } else { fg(BLUE) }),
            Span::styled("─".repeat(fill), fg(if focused { LAVENDER } else { SURFACE1 })),
            Span::styled(tail, fg(if focused { LAVENDER } else { OVERLAY0 })),
        ])),
        Rect { height: 1, ..area },
    );
    let Some(it) = app.focused() else { return draw_idle_cat(f, area) };
    let inner = Rect { y: area.y + 2, height: area.height.saturating_sub(2), ..area };

    let (icon, icol) = item_icon(it);
    let w = inner.width as usize;
    let mut lines: Vec<Line> = vec![
        Line::from(vec![
            Span::styled(format!("{icon} "), fg(icol)),
            Span::styled(clean(&it.title), fg(TEXT).bold()),
        ]),
        Line::raw(""),
    ];
    // field names right-aligned against their values: as wide as the longest shown
    // ("Milestone", or "Sub-issues" when there are some)
    let name_w = if it.sub_issues.is_some() { 10 } else { 9 };
    let key = |k: &str| Span::styled(format!("{k:>name_w$}  "), fg(OVERLAY0));
    let state = match (it.closed, it.state_reason.as_deref()) {
        (false, _) => ("Open".to_string(), GREEN),
        (true, Some(r)) => (format!("Closed ({})", r.to_lowercase().replace('_', " ")), MAUVE),
        (true, None) => ("Closed".into(), MAUVE),
    };
    lines.push(Line::from(vec![key("State"), Span::styled(state.0, fg(state.1))]));
    let mut st = vec![key("Status"), Span::styled(it.status.clone().unwrap_or("—".into()), fg(status_col(app, it)))];
    // Jira: the workflow status, when it differs from the board column
    if let Some(n) = it.status_name.as_ref().filter(|n| Some(*n) != it.status.as_ref()) {
        st.push(Span::styled(format!("  ({n})"), fg(OVERLAY0)));
    }
    lines.push(Line::from(st));
    let jira = app.project.as_ref().is_some_and(|p| p.jira);
    if !jira || it.size.is_some() {
        lines.push(Line::from(vec![
            key("Size"),
            Span::styled(
                it.size.clone().unwrap_or("—".into()),
                fg(it.size.as_deref().map(size_color).unwrap_or(OVERLAY0)),
            ),
        ]));
    }
    if let Some(pr) = &it.priority {
        let (m, c) = priority_mark(app, it);
        let m = if m.trim().is_empty() { String::new() } else { format!("{m} ") };
        lines.push(Line::from(vec![key("Priority"), Span::styled(format!("{m}{pr}"), fg(if m.is_empty() { SUBTEXT } else { c }))]));
    }
    if it.kind == Kind::Issue {
        lines.push(Line::from(match &it.issue_type {
            Some(t) => vec![key("Type"), Span::styled(clean(t), fg(type_col(app, t)))],
            None => vec![key("Type"), Span::styled("—", fg(OVERLAY0))],
        }));
    }
    lines.push(Line::from(vec![
        key("Milestone"),
        Span::styled(clean(&it.milestone.clone().unwrap_or("—".into())), fg(BLUE)),
    ]));
    // Jira: all Fix Versions, including those the milestone panel doesn't show
    let others: Vec<&String> = it.versions.iter().filter(|v| Some(*v) != it.milestone.as_ref()).collect();
    if !others.is_empty() {
        let vs: Vec<Span> = others.iter().map(|v| Span::styled(clean(v), fg(SUBTEXT))).collect();
        lines.extend(field_lines(key("Versions"), vs, ", ", w));
    }
    if it.labels.is_empty() {
        lines.push(Line::from(vec![key("Labels"), Span::styled("—", fg(OVERLAY0))]));
    } else {
        // the labels the title names first, in their accent color
        let named = title_prefix_labels(&clean(&it.title), &it.labels).map(|(_, n)| n).unwrap_or_default();
        let mut ls: Vec<Span> = named.iter().map(|n| Span::styled(clean(n), fg(PREFIX_COLOR))).collect();
        ls.extend(it.labels.iter().filter(|l| !named.contains(&l.name)).map(|l| Span::styled(clean(&l.name), fg(label_color(&l.color)))));
        lines.extend(field_lines(key("Labels"), ls, " ", w));
    }
    if !it.assignees.is_empty() {
        lines.push(Line::from(vec![
            key(if it.assignees.len() == 1 { "Assignee" } else { "Assignees" }),
            Span::styled(
                if jira { it.assignees.join(", ") } else { it.assignees.iter().map(|a| format!("@{a}")).collect::<Vec<_>>().join(" ") },
                fg(TEAL),
            ),
        ]));
    }
    if let Some(a) = &it.author {
        let a = if jira { a.clone() } else { format!("@{a}") };
        lines.push(Line::from(vec![key("Author"), Span::styled(a, fg(SUBTEXT))]));
    }
    if let Some((n, t)) = &it.parent {
        lines.push(Line::from(vec![
            key("Parent"),
            Span::styled(format!("#{n} "), fg(OVERLAY0)),
            Span::styled(t.clone(), fg(SUBTEXT)),
        ]));
    }
    if let Some((done, total)) = it.sub_issues {
        let bar_w = 10usize;
        let filled = (done as usize * bar_w) / total.max(1) as usize;
        lines.push(Line::from(vec![
            key("Sub-issues"),
            Span::styled("■".repeat(filled), fg(GREEN)),
            Span::styled("■".repeat(bar_w - filled), fg(SURFACE1)),
            Span::styled(format!(" {done}/{total}"), fg(SUBTEXT)),
        ]));
    }
    lines.push(Line::from(vec![
        key("Updated"),
        Span::styled(it.updated_at.get(..10).unwrap_or("").to_string(), fg(SUBTEXT)),
        Span::styled("  created ", fg(OVERLAY0)),
        Span::styled(it.created_at.get(..10).unwrap_or("").to_string(), fg(SUBTEXT)),
    ]));
    lines.push(Line::styled("─".repeat(w), fg(SURFACE1)));
    let mut desc: Vec<Line> = Vec::new();
    if it.body.trim().is_empty() {
        desc.push(Line::styled("No description.", fg(OVERLAY0).italic()));
    } else {
        desc.extend(hang_wrap(markdown(&it.body), w));
    }

    // Jira doesn't report a count up front: show the number once they are loaded.
    let loaded = match app.comments.get(&it.id) {
        Some(CommentState::Loaded(cs)) => Some(cs.len()),
        _ => None,
    };
    let has = loaded.map_or(it.comment_count > 0, |n| n > 0);
    // the comments' heading (and loading / failure), then one block per comment
    let mut comment_head: Vec<Line> = Vec::new();
    let mut blocks: Vec<Vec<Line>> = Vec::new();
    if has {
        let head = match loaded {
            Some(n) => format!(" {} Comments ({n}) ", ic.comment),
            None if jira => format!(" {} Comments ", ic.comment),
            None => format!(" {} Comments ({}) ", ic.comment, it.comment_count),
        };
        comment_head.push(Line::raw(""));
        comment_head.push(Line::from(vec![
            Span::styled("──", fg(SURFACE1)),
            Span::styled(head.clone(), fg(BLUE).bold()),
            Span::styled("─".repeat(w.saturating_sub(head.width() + 2)), fg(SURFACE1)),
        ]));
        match app.comments.get(&it.id) {
            None | Some(CommentState::Loading) => comment_head.push(Line::styled("loading…", fg(OVERLAY0).italic())),
            Some(CommentState::Failed(e)) => comment_head.push(Line::styled(format!("failed: {e}"), fg(RED))),
            Some(CommentState::Loaded(cs)) => {
                for c in cs {
                    let mut b = vec![
                        Line::raw(""),
                        Line::from(vec![
                            Span::styled(format!("@{}", c.author), fg(TEAL).bold()),
                            Span::styled(format!("  {}", c.created_at.get(..10).unwrap_or("")), fg(OVERLAY0)),
                        ]),
                    ];
                    b.extend(hang_wrap(markdown(&c.body), w));
                    blocks.push(b);
                }
            }
        }
    }

    // Compact (not focused, not scrolled): the latest comments matter most. More than
    // COMMENTS_SHOWN: only the last ones; a long description is shortened to the room
    // they leave. `6` (focus) or scrolling shows everything.
    let compact = !focused && app.detail_scroll == 0;
    let width = inner.width.max(1) as usize;
    // rows after word wrapping, as the paragraph will render them
    let rows = |ls: &[Line]| -> usize {
        if ls.is_empty() {
            0
        } else {
            Paragraph::new(ls.to_vec()).wrap(Wrap { trim: false }).line_count(width as u16)
        }
    };
    let height = inner.height as usize;
    let mut shown = blocks.len();
    if compact {
        shown = shown.min(COMMENTS_SHOWN);
        let fixed = rows(&lines) + rows(&comment_head);
        let earlier_line = |n: usize| (n > 0) as usize;
        // fewer comments while even the newest ones don't fit (keep at least one)
        while shown > 1
            && fixed + DESC_MIN + 1 + earlier_line(blocks.len() - shown) + blocks[blocks.len() - shown..].iter().map(|b| rows(b)).sum::<usize>() > height
        {
            shown -= 1;
        }
    }
    let skipped = blocks.len() - shown;
    let mut tail: Vec<Line> = comment_head;
    if skipped > 0 {
        tail.push(Line::styled(
            format!("↑ {skipped} earlier comment{} · 6 shows all", if skipped == 1 { "" } else { "s" }),
            fg(OVERLAY0).italic(),
        ));
    }
    for b in blocks.into_iter().skip(skipped) {
        tail.extend(b);
    }
    if compact && rows(&lines) + rows(&desc) + rows(&tail) > height {
        let room = height.saturating_sub(rows(&lines) + rows(&tail) + 1).max(DESC_MIN);
        let mut used = 0;
        let mut keep = 0;
        for l in &desc {
            let r = rows(std::slice::from_ref(l));
            if used + r > room {
                break;
            }
            used += r;
            keep += 1;
        }
        let more = rows(&desc[keep..]);
        desc.truncate(keep);
        if more > 0 {
            desc.push(Line::styled(format!("… {more} more line{} · 6 shows all", if more == 1 { "" } else { "s" }), fg(OVERLAY0).italic()));
        }
    }
    lines.extend(desc);
    lines.extend(tail);

    f.render_widget(
        Paragraph::new(mark_matches(lines, &app.search)).wrap(Wrap { trim: false }).scroll((app.detail_scroll, 0)),
        inner,
    );
}

/// Comments shown in the compact detail panel (the latest ones).
const COMMENTS_SHOWN: usize = 3;
/// Rows of a shortened description, at least.
const DESC_MIN: usize = 3;

// ───────────────────────── footer / popups ─────────────────────────

fn ago(t: std::time::Instant) -> String {
    let s = t.elapsed().as_secs();
    if s < 60 {
        format!("{s}s ago")
    } else {
        format!("{}m ago", s / 60)
    }
}

fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    f.render_widget(Block::default().style(Style::default().bg(MANTLE)), area);
    // A question (rate limit of a write): the whole footer asks it.
    if let Some((q, _, _)) = &app.confirm {
        let line = Line::from(vec![
            Span::styled(format!(" ⚠ {q} "), fg(BASE).bg(PEACH).bold()),
            Span::styled("  y", fg(LAVENDER).bold()),
            Span::styled(" send   ", fg(OVERLAY0)),
            Span::styled("any other key", fg(LAVENDER).bold()),
            Span::styled(" cancel", fg(OVERLAY0)),
        ]);
        f.render_widget(Paragraph::new(line), area);
        return;
    }
    let writes = app.backend.write_mode();
    // only some fields may be written: their keys first
    let limited: Vec<(&str, &str)> = {
        let w = writes.as_deref().unwrap_or("");
        let mut v = Vec::new();
        for (field, key, what) in [("rank", "JK", "rank"), ("title", "r", "rename"), ("milestone", "m/M", "milestone"), ("labels", "t", "labels"), ("comments", "c", "comment"), ("assignee", "a/A", "assign"), ("create", "n", "new")] {
            if w.contains(field) {
                v.push((key, what));
            }
        }
        v.extend([("u", "undo"), ("spc", "select"), ("-", "separator"), ("C", "copy"), ("o", "open"), ("/", "search"), ("R", "refresh"), ("?", "help"), ("q", "quit")]);
        v
    };
    let hints: &[(&str, &str)] = if let Some(ip) = &app.input {
        if ip.kind == InputKind::Body {
            &[("ctrl-enter/ctrl-s", "save"), ("enter", "newline"), ("ctrl-e", "$EDITOR"), ("pgup/pgdn", "scroll"), ("esc", "cancel")]
        } else if ip.kind == InputKind::Comment {
            if crate::KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed) {
                &[("ctrl-enter", "send"), ("enter", "newline"), ("ctrl-e", "$EDITOR"), ("esc", "cancel")]
            } else {
                &[("alt-enter/ctrl-s", "send"), ("enter", "newline"), ("ctrl-e", "$EDITOR"), ("esc", "cancel")]
            }
        } else {
            &[("enter", "save"), ("ctrl-u", "clear"), ("esc", "cancel")]
        }
    } else if app.popup.as_ref().is_some_and(|p| p.multi()) {
        &[("type", "filter"), ("↑↓", "move"), ("space", "toggle"), ("enter", "apply"), ("esc", "cancel")]
    } else if app.popup.is_some() {
        &[("type", "filter"), ("↑↓", "move"), ("enter", "apply"), ("esc", "cancel")]
    } else if app.group_prefix {
        &[("0-9", "move to group"), ("jk", "pick"), ("enter", "move"), ("esc", "cancel")]
    } else if app.search_active {
        &[("type", "search"), ("enter", "done"), ("esc", "clear")]
    } else if app.read_only.is_some() && SIDEBAR.contains(&app.focus) {
        &[("jk", "filter"), ("enter", "list"), ("1-5", "panels"), ("/", "search"), ("R", "refresh"), ("?", "help"), ("q", "quit")]
    } else if matches!(app.view_rows().get(app.list_cursor), Some(RowRef::Section(..))) {
        &[("spc/enter", "fold/unfold"), ("jk", "move"), ("/", "search"), ("?", "help"), ("q", "quit")]
    } else if app.read_only.is_some() && writes.is_some() {
        &limited
    } else if app.read_only.is_some() {
        &[
            ("spc", "select"),
            ("-", "separator"),
            ("C", "copy"),
            ("y", "copy URL"),
            ("o", "open"),
            ("/", "search"),
            ("R", "refresh"),
            ("?", "help"),
            ("q", "quit"),
        ]
    } else if app.focus == Focus::Milestones {
        &[("jk", "filter"), ("n", "new milestone"), ("d", "mark done/reopen"), ("enter", "list"), ("/", "search"), ("?", "help"), ("q", "quit")]
    } else if SIDEBAR.contains(&app.focus) {
        &[("jk", "filter"), ("enter", "list"), ("1-4", "panels"), ("/", "search"), ("?", "help"), ("q", "quit")]
    } else {
        &[
            ("spc", "select"),
            ("JK", "reorder"),
            ("d/D", "done"),
            ("x", "not planned"),
            ("m/M", "milestone"),
            ("t", "labels"),
            ("s", "status"),
            ("z", "size"),
            ("r", "rename"),
            ("c", "comment"),
            ("C", "copy"),
            ("e", "edit"),
            ("u", "undo"),
            ("?", "help"),
        ]
    };

    let right = if let Some(t) = app.offline_since {
        // no connection: say so first, with how long already
        let s = t.elapsed().as_secs();
        let since = if s < 60 { format!("{s}s") } else { format!("{}m", s / 60) };
        Span::styled(format!("⚠ offline · {since} "), fg(RED).bold())
    } else if app.sync_error {
        Span::styled("⚠ sync error ", fg(PEACH).bold())
    } else if app.loading {
        Span::styled("⟳ loading… ", fg(YELLOW))
    } else if app.read_only.is_some() && app.pending > 0 {
        Span::styled(format!("⟳ {} syncing ", app.pending), fg(YELLOW))
    } else if let Some(w) = &writes {
        // writes allowed: say so loudly when they are real
        // the hints show which writes are on; here only whether they are real
        let synced = sync_mark(app);
        let live = w.contains("LIVE");
        let mode = if live { "writes LIVE" } else { "writes · dry run" };
        Span::styled(format!("{mode}{synced} "), if live { fg(RED).bold() } else { fg(PEACH) })
    } else if app.read_only.is_some() {
        let synced = sync_mark(app);
        Span::styled(format!("read-only{synced} "), fg(PEACH))
    } else if app.loading {
        Span::styled("⟳ loading… ", fg(YELLOW))
    } else if app.pending > 0 {
        Span::styled(format!("⟳ {} syncing ", app.pending), fg(YELLOW))
    } else if let Some(t) = app.last_loaded {
        Span::styled(format!("✓ synced {} ", ago(t)), fg(OVERLAY0))
    } else {
        Span::styled("cached ", fg(OVERLAY0))
    };
    // hints in the room left of it, whole ones only
    let room = (area.width as usize).saturating_sub(right.width() + 1);
    let mut spans = vec![Span::raw(" ")];
    let mut used = 1;
    for (k, d) in hints {
        let (key, desc) = (Span::styled(*k, fg(LAVENDER).bold()), Span::styled(format!(" {d}  "), fg(OVERLAY0)));
        let wid = key.width() + desc.width();
        if used + wid - 2 > room {
            break;
        }
        used += wid;
        spans.push(key);
        spans.push(desc);
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    let w = right.width() as u16;
    if w < area.width {
        let r = Rect { x: area.x + area.width - w, width: w, ..area };
        f.render_widget(Clear, r);
        f.render_widget(Paragraph::new(right).style(Style::default().bg(MANTLE)), r);
    }
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 3, width: w, height: h }
}

fn draw_popup(f: &mut Frame, area: Rect, app: &mut App) {
    let ic = icons();
    let Some(pp) = &app.popup else { return };
    let vis = pp.visible();
    let is_confirm = pp.kind == PopupKind::CloseMilestone;
    // as high as its rows (a shortened list: its rows and "show all"), up to 26 lines;
    // the height stays while typing a filter
    let rows = if pp.top.is_empty() { pp.options.len() - pp.more.map_or(0, |_| 1) } else { pp.top.len() + 1 };
    let h = if is_confirm { pp.options.len() as u16 + 2 } else { (rows as u16 + 4).clamp(6, 26) };
    let miller = pp.kind == PopupKind::Milestone;
    let wide = pp.kind == PopupKind::Assignee;
    let r = centered(area, if is_confirm { 60 } else if miller { 78 } else if wide { 52 } else { 44 }, h);
    f.render_widget(Clear, r);
    let hint = if pp.multi() {
        "space toggle · enter apply"
    } else if miller && pp.col == 1 {
        "jk/0-9 group · ← back · enter apply"
    } else if miller {
        "→ pick group · enter apply · esc cancel"
    } else {
        "enter apply · esc cancel"
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(LAVENDER))
        .style(Style::default().bg(BASE))
        .title(Line::styled(format!(" {} ", pp.title), fg(BLUE).bold()))
        .title_bottom(segs(&[(hint.into(), OVERLAY0)], LAVENDER));
    let inner = block.inner(r);
    f.render_widget(block, r);
    // the cursor sits where typing goes: before the placeholder, after typed text
    let search = Line::from(if pp.filter.is_empty() {
        vec![
            Span::styled(format!(" {} ", ic.search), fg(GREEN)),
            Span::styled("▏", fg(LAVENDER)),
            Span::styled("type to filter", fg(OVERLAY0)),
        ]
    } else {
        vec![
            Span::styled(format!(" {} ", ic.search), fg(GREEN)),
            Span::styled(pp.filter.clone(), fg(TEXT)),
            Span::styled("▏", fg(LAVENDER)),
        ]
    });
    let confirm = pp.kind == PopupKind::CloseMilestone;
    if !confirm {
        f.render_widget(Paragraph::new(search), Rect { height: 1, ..inner });
        rule(f, r, inner.y + 1, true);
    }
    // initials as in the list's assignee column (the viewer too)
    let people = if pp.kind == PopupKind::Assignee {
        let p = app.project.as_ref();
        let names = p.into_iter().flat_map(|p| p.items.iter().flat_map(|i| i.assignees.iter().map(String::as_str)).chain([p.viewer.as_str()]));
        crate::people::short_names(names.filter(|n| !n.is_empty()), &app.display.people)
    } else {
        Default::default()
    };
    let items: Vec<ListItem> = vis
        .iter()
        .map(|&i| {
            let o = &pp.options[i];
            let mut s = vec![Span::raw(" ")];
            if pp.is_more(i) {
                s.push(Span::styled(format!("  {}", o.name), fg(OVERLAY0).italic()));
                return ListItem::new(Line::from(s));
            }
            if pp.kind == PopupKind::Assignee {
                // one assignee: a radio mark, the colored initials as in the list,
                // the name with its bracketed parts faded
                s.push(if o.checked {
                    Span::styled("● ", fg(GREEN))
                } else if pp.mixed.contains(&i) {
                    Span::styled("◐ ", fg(YELLOW))
                } else {
                    Span::styled("○ ", fg(OVERLAY0))
                });
                let short = o.value.as_ref().and_then(|v| people.get(v));
                s.push(match short {
                    Some(sh) => Span::styled(format!("{sh:<3} "), fg(PEOPLE[crate::people::color_index(sh, PEOPLE.len())]).bold()),
                    None => Span::raw("    "),
                });
                let name = clean(&o.name);
                if o.value.is_none() {
                    s.push(Span::styled(name, fg(OVERLAY0).italic()));
                } else {
                    let cut = [" (", " ["].iter().filter_map(|b| name.find(b)).min().unwrap_or(name.len());
                    s.push(Span::styled(name[..cut].to_string(), fg(o.color)));
                    s.push(Span::styled(name[cut..].to_string(), fg(OVERLAY0)));
                }
                return ListItem::new(Line::from(s));
            }
            if pp.multi() {
                s.push(if pp.mixed.contains(&i) {
                    Span::styled("◪ ", fg(YELLOW)) // some of the targets have it
                } else if o.checked {
                    Span::styled("▣ ", fg(GREEN))
                } else {
                    Span::styled("□ ", fg(OVERLAY0))
                });
            }
            s.push(Span::styled(clean(&o.name), fg(o.color)));
            ListItem::new(Line::from(s))
        })
        .collect();
    let mut st = ListState::default()
        .with_offset(app.popup_offset)
        .with_selected(if vis.is_empty() { None } else { Some(pp.cursor) });
    let top = if confirm { 0 } else { 2 };
    let mut lr = Rect { y: inner.y + top, height: inner.height.saturating_sub(top), ..inner };
    if miller {
        let left_w = 34.min(lr.width);
        let gr = Rect { x: lr.x + left_w + 1, width: lr.width.saturating_sub(left_w + 1), ..lr };
        lr.width = left_w;
        // divider
        for y in gr.y..gr.y + gr.height {
            f.render_widget(Paragraph::new(Span::styled("│", fg(SURFACE1))), Rect { x: gr.x - 1, y, width: 1, height: 1 });
        }
        if let Some(&i) = vis.get(pp.cursor) {
            let value = pp.options[i].value.clone();
            let groups = app.milestone_groups(&value, &pp.targets);
            let gw = gr.width as usize;
            let active = pp.col == 1;
            let mut lines = vec![{
                let sel = pp.gcursor == 0;
                Line::from(Span::styled(" keep position", fg(if sel { TEXT } else { OVERLAY0 }).italic()))
                    .style(if sel { Style::default().bg(if active { SURFACE0 } else { MANTLE }) } else { Style::default() })
            }];
            for (n, name, count) in &groups {
                let label = if *n == 0 { "(no group)".to_string() } else if name.is_empty() { format!("Group {n}") } else { clean(name) };
                let key = if *n <= 9 { format!(" {n} ") } else { "   ".into() };
                let cnt = count.to_string();
                let label = trunc(&label, gw.saturating_sub(key.width() + cnt.width() + 3));
                let pad = gw.saturating_sub(key.width() + 1 + label.width() + cnt.width() + 1);
                let sel = pp.gcursor == n + 1;
                let mut l = Line::from(vec![
                    Span::styled(key, fg(if active { PEACH } else { OVERLAY0 }).bold()),
                    Span::raw(" "),
                    Span::styled(label, if *n == 0 { fg(SUBTEXT) } else { fg(YELLOW) }),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(cnt, fg(OVERLAY0)),
                ]);
                if sel {
                    l = l.style(Style::default().bg(SURFACE0).bold());
                }
                lines.push(l);
            }
            // keep the selected group visible
            let skip = pp.gcursor.saturating_sub(gr.height as usize - 1);
            f.render_widget(Paragraph::new(lines.into_iter().skip(skip).collect::<Vec<_>>()), gr);
        }
    }
    let left_hl = if miller && pp.col == 1 { Style::default().bg(MANTLE).bold() } else { Style::default().bg(SURFACE0).bold() };
    f.render_stateful_widget(List::new(items).highlight_style(left_hl), lr, &mut st);
    app.popup_offset = st.offset();
    app.hits.popup = r;
    app.hits.popup_list = lr;
}

fn draw_help(f: &mut Frame, area: Rect) {
    let keys: &[(&str, &str)] = &[
        ("", "Navigation"),
        ("1 2 3 4 5", "Milestones / Status / State / Type / Labels (again: list)"),
        ("-", "Sidebar: fold / unfold the panel"),
        ("0  6", "Issue list / detail panel"),
        ("tab  h l", "Cycle / move between panels"),
        ("j k  g G", "Move, top, bottom"),
        ("ctrl-d/u", "Half page down / up"),
        ("/", "Search (title, #, labels, people)"),
        ("", "Selection"),
        ("space", "Toggle select (and move down); on a separator: its group"),
        ("V", "Select / unselect all visible"),
        ("esc", "Clear selection, then search"),
        ("", "Actions (apply to selection or focused)"),
        ("J K  shift-↓↑", "Move down / up (selection: gather, then move as block)"),
        ("ctrl-kj ctrl-↑↓", "Move to top / bottom of its group"),
        ("ctrl-k/j (sep)", "On a separator: move the whole group up / down"),
        ("-", "Insert separator above (on a separator: remove it)"),
        ("r  x", "On a separator: rename / remove it"),
        ("! @ # …", "Move to group 1, 2, 3… (end if above, top if below)"),
        (", 0-9", "Same on any layout, with a group picker"),
        ("d", "Done: close completed + Status Done (again: reopen)"),
        ("D", "Done in milestone: pick a milestone, then mark as done"),
        ("x", "Not planned: close + Status Closed (again: reopen)"),
        ("m", "Set milestone (→ pick a group in it)"),
        ("M  >  <", "Next / next / previous open milestone"),
        ("t", "Labels"),
        ("T", "Type (Bug, Feature, …)"),
        ("a", "Assign (Jira)"),
        ("A", "Assign to me; again: unassign (Jira)"),
        ("s  z", "Status / Size"),
        ("n", "New issue below (on a separator: top of group)"),
        ("r", "Rename (edit title inline)"),
        ("c", "Comment (ctrl/alt-enter or ctrl-s sends)"),
        ("e", "Edit description inline (ctrl-s save, ctrl-e $EDITOR)"),
        ("E", "Edit title & description in $EDITOR"),
        ("C", "Copy as markdown (incl. loaded comments)"),
        ("y  o", "Copy URL / open in browser"),
        ("u", "Undo last action"),
        ("d (sidebar)", "On a milestone: mark as done / reopen"),
        ("n (sidebar)", "In Milestones: create a new milestone"),
        ("R", "Refresh from GitHub"),
        ("q", "Quit"),
        ("", "Mouse"),
        ("click", "Pick filter / issue / popup entry"),
        ("ctrl-click", "Toggle selection (or click the ● column)"),
        ("drag", "Drag an issue up/down to reorder"),
        ("wheel", "Move in lists, scroll the detail"),
    ];
    let lines: Vec<Line> = keys
        .iter()
        .map(|(k, d)| {
            if k.is_empty() {
                Line::styled(format!(" {d}"), fg(BLUE).bold())
            } else {
                Line::from(vec![
                    Span::styled(format!("   {k:<17}"), fg(LAVENDER).bold()),
                    Span::styled(d.to_string(), fg(SUBTEXT)),
                ])
            }
        })
        .collect();
    // wide enough for the longest entry: indent 3 + key column 17 + text + borders
    let w = keys.iter().map(|(k, d)| if k.is_empty() { d.width() + 1 } else { 3 + 17 + d.width() }).max().unwrap_or(70) + 3;
    let r = centered(area, w as u16, lines.len() as u16 + 2);
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(fg(LAVENDER))
                .style(Style::default().bg(BASE))
                .title(Line::from(vec![
                    Span::styled(" Keys ", fg(BLUE).bold()),
                    Span::styled(format!("· lazyissue {} ", crate::VERSION), fg(OVERLAY0)),
                ]))
                .title_bottom(segs(&[("any key to close".into(), OVERLAY0)], LAVENDER)),
        ),
        r,
    );
}

/// Small notification box in the bottom-right corner, above the footer.
fn draw_toast(f: &mut Frame, area: Rect, app: &App) {
    let Some((msg, err, _)) = &app.message else { return };
    let (icon, color) = if *err { ("✗", RED) } else { ("✓", GREEN) };
    let max_w = area.width.saturating_sub(4).min(70) as usize;
    let text = trunc(msg, max_w.saturating_sub(6));
    let w = (text.width() + 6) as u16;
    if area.height < 4 || w > area.width {
        return;
    }
    let r = Rect { x: area.x + area.width - w - 1, y: area.y + area.height - 4, width: w, height: 3 };
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(format!(" {icon} "), fg(color).bold()),
            Span::styled(text, fg(TEXT)),
        ]))
        .block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(fg(color))
                .style(Style::default().bg(MANTLE)),
        ),
        r,
    );
}

/// After the mode in the footer: with the live refresh a spinner while it runs (the
/// state is current otherwise); without it, the age of the last load.
fn sync_mark(app: &App) -> String {
    const SPIN: [char; 10] = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    if app.poll_supported() {
        match app.refresh_spin() {
            Some(i) => format!(" {}", SPIN[i % SPIN.len()]),
            None => "  ".into(), // same width: the text doesn't jump
        }
    } else {
        app.last_loaded.map(|t| format!(" · loaded {}", ago(t))).unwrap_or_default()
    }
}

/// Rows of a text input wrapped to `width`, scrolled so the cursor (shown only when
/// `focused`) stays inside `view` rows.
/// `hangs`: per logical line, how far its wrapped rows are indented (empty: none).
fn input_rows(inp: &crate::app::TextInput, width: usize, view: usize, focused: bool, style: Style, hangs: &[usize]) -> Vec<Line<'static>> {
    let cursor_style = Style::default().bg(LAVENDER).fg(BASE);
    let chars = &inp.chars;
    let cursor = inp.cursor;
    let rows = wrap_rows(chars, width);
    let cur_row = rows.iter().position(|&(s, e, last)| s <= cursor && (cursor < e || (cursor == e && last))).unwrap_or(0);
    let top = if focused { cur_row.saturating_sub(view.saturating_sub(1)) } else { 0 };
    let text = |a: usize, b: usize| chars[a..b].iter().collect::<String>();
    rows.iter()
        .enumerate()
        .skip(top)
        .take(view)
        .map(|(row, &(s, e, _))| {
            let mut spans = vec![Span::raw(" ")];
            // a wrapped row (not the start of a line): under the line's text
            if s > 0 && chars[s - 1] != '\n' {
                let line = chars[..s].iter().filter(|&&c| c == '\n').count();
                let hang = hangs.get(line).copied().unwrap_or(0);
                if hang > 0 {
                    spans.push(Span::raw(" ".repeat(hang)));
                }
            }
            if focused && row == cur_row {
                spans.push(Span::styled(text(s, cursor), style));
                if cursor < e {
                    spans.push(Span::styled(chars[cursor].to_string(), cursor_style));
                    spans.push(Span::styled(text(cursor + 1, e), style));
                } else {
                    spans.push(Span::styled(" ", cursor_style));
                }
            } else {
                spans.push(Span::styled(text(s, e), style));
            }
            Line::from(spans)
        })
        .collect()
}

/// Description lines in a new-issue list: a step below the bold titles.
const DESC_COLOR: Color = Color::Rgb(0x8a, 0x8f, 0xa8);

/// For each row `input_rows` shows: the logical line (index) it belongs to.
fn input_row_lines(inp: &crate::app::TextInput, width: usize, view: usize, focused: bool) -> Vec<usize> {
    let rows = wrap_rows(&inp.chars, width);
    let cursor = inp.cursor;
    let cur_row = rows.iter().position(|&(s, e, last)| s <= cursor && (cursor < e || (cursor == e && last))).unwrap_or(0);
    let top = if focused { cur_row.saturating_sub(view.saturating_sub(1)) } else { 0 };
    rows.iter().skip(top).take(view).map(|&(s, _, _)| inp.chars[..s].iter().filter(|&&c| c == '\n').count()).collect()
}

/// The new-issue box: the title, a rule, the description (gone while the title is a
/// `- ` list: one issue per line).
fn draw_new_issue(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(ip) = app.input.as_ref() else { return };
    let w = area.width.saturating_sub(4).min(76);
    // borders (2) + left pad (1) + room for the end-of-line cursor (1)
    let width = (w as usize).saturating_sub(4).max(1);
    let title = ip.input.text();
    let list = crate::app::is_issue_list(&title);
    // a list: wrapped rows hang under their text (at most HANG columns), so the list
    // wraps that much narrower
    const HANG: usize = 4;
    let title_w = if list { width.saturating_sub(HANG).max(1) } else { width };
    let hangs: Vec<usize> = if list {
        title
            .lines()
            .map(|l| {
                let t = l.trim_start();
                // under an item's text; a description line's wrapped rows 2 deeper than
                // the line, so they don't look like a line break
                let lead = l.chars().count() - t.chars().count();
                (lead + 2).min(HANG)
            })
            .collect()
    } else {
        Vec::new()
    };
    // a list may take the screen's height (a pasted list stays readable)
    let max_rows = if list { (area.height as usize).saturating_sub(8).max(12) } else { 4 };
    let title_rows = wrap_rows(&ip.input.chars, title_w).len().clamp(1, max_rows);
    let body_rows = if list { 0 } else { wrap_rows(&ip.body.chars, width).len().clamp(3, (area.height as usize / 3).max(10)) };
    let h = (2 + title_rows + if list { 0 } else { 1 + body_rows }) as u16;
    let r = centered(area, w, h.min(area.height));
    let placeholder = |text: &str, focused: bool| {
        let mut s = vec![Span::raw(" ")];
        if focused {
            s.push(Span::styled(" ", Style::default().bg(LAVENDER).fg(BASE)));
        }
        s.push(Span::styled(text.to_string(), fg(OVERLAY0)));
        Line::from(s)
    };
    let mut lines = if title.is_empty() {
        vec![placeholder("Title  (start with - for several issues, one per line)", !ip.in_body)]
    } else {
        let style = fg(TEXT).bold();
        let mut rows = input_rows(&ip.input, title_w, title_rows, !ip.in_body, style, &hangs);
        if list {
            // description lines dimmed (their wrapped rows too)
            let desc = crate::app::issue_list_desc_lines(&title);
            let starts = input_row_lines(&ip.input, title_w, title_rows, !ip.in_body);
            for (row, line) in rows.iter_mut().zip(starts) {
                if desc.get(line).copied().unwrap_or(false) {
                    for s in row.spans.iter_mut().filter(|s| s.style.bg.is_none()) {
                        s.style = fg(DESC_COLOR);
                    }
                }
            }
        }
        rows
    };
    if !list {
        lines.push(Line::styled(format!(" {}", "─".repeat(width)), fg(SURFACE1)));
        if ip.body.chars.is_empty() {
            lines.push(placeholder("Description  (markdown, optional)", ip.in_body));
        } else {
            lines.extend(input_rows(&ip.body, width, body_rows, ip.in_body, fg(TEXT), &[]));
        }
    }
    let create = if crate::KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed) { "ctrl-enter" } else { "alt-enter / ctrl-s" };
    // hint parts by importance (1 = always); the least important go first when the box
    // is too narrow
    let parts: Vec<(u8, String)> = match crate::app::App::new_issue_plan(&title, &ip.body.text()) {
        Ok(t) => {
            let n = t.len();
            let with = t.iter().filter(|(_, d)| !d.is_empty()).count();
            let with = if with == 0 { String::new() } else { format!(", {with} with description") };
            let mut v = vec![
                (1, format!("{create} create {n} issue{}{with}", if n == 1 { "" } else { "s" })),
                (3, "enter next".into()),
                (4, "tab description".into()),
                (2, "esc".into()),
            ];
            if !ip.body.chars.is_empty() {
                v.push((5, "description below set aside".into()));
            }
            v
        }
        Err(_) if ip.in_body => vec![(1, format!("{create} create")), (3, "enter new line".into()), (4, "shift-tab title".into()), (2, "esc".into())],
        Err(_) => vec![(1, "enter create".into()), (3, "tab description".into()), (2, "esc".into())],
    };
    let room = (w as usize).saturating_sub(6);
    let mut parts = parts;
    let joined = |p: &[(u8, String)]| p.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join(" · ");
    while joined(&parts).width() > room && parts.len() > 1 {
        let worst = parts.iter().enumerate().max_by_key(|(_, (k, _))| *k).map(|(i, _)| i).unwrap();
        parts.remove(worst);
    }
    let hint = joined(&parts);
    // several issues: "New issues"
    let several = crate::app::App::new_issue_plan(&title, "").is_ok_and(|t| t.len() > 1);
    let head = match ip.title.strip_prefix("New issue") {
        Some(rest) if several => format!("New issues{rest}"),
        _ => ip.title.clone(),
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(LAVENDER))
        .style(Style::default().bg(BASE))
        .title(Line::styled(format!(" {} ", trunc(&head, r.width as usize - 6)), fg(BLUE).bold()))
        .title_bottom(segs(&[(hint, OVERLAY0)], LAVENDER));
    f.render_widget(Clear, r);
    f.render_widget(Paragraph::new(lines).block(block), r);
    // up/down move by these rows: the list's narrower ones while in the title
    app.input_wrap = if ip.in_body { width } else { title_w };
}

fn draw_input(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(ip) = app.input.as_ref() else { return };
    if ip.kind == InputKind::NewIssue {
        return draw_new_issue(f, area, app);
    }
    let comment = ip.kind == InputKind::Comment;
    let cursor_style = Style::default().bg(LAVENDER).fg(BASE);
    let w = area.width.saturating_sub(4).min(76);
    let h = if comment {
        12
    } else {
        // as high as the wrapped text (a long title stays readable as a whole)
        let rows = wrap_rows(&ip.input.chars, (w as usize).saturating_sub(4).max(1)).len();
        (rows as u16 + 2).clamp(4, 12)
    };
    let r = centered(area, w, h);
    // inner text width: borders (2) + left pad (1) + room for the end-of-line cursor (1)
    let width = (w as usize).saturating_sub(4).max(1);
    let view = (h as usize).saturating_sub(2);
    let chars = &ip.input.chars;
    let cursor = ip.input.cursor;
    let mut lines: Vec<Line> = Vec::new();
    if chars.is_empty() && comment {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(" ", cursor_style),
            Span::styled("Write a comment… (markdown)", fg(OVERLAY0)),
        ]));
    } else {
        let rows = wrap_rows(chars, width);
        let cur_row = rows
            .iter()
            .position(|&(s, e, last)| s <= cursor && (cursor < e || (cursor == e && last)))
            .unwrap_or(0);
        if cur_row < app.editor_scroll {
            app.editor_scroll = cur_row;
        } else if cur_row >= app.editor_scroll + view {
            app.editor_scroll = cur_row + 1 - view;
        }
        for (row, &(s, e, _)) in rows.iter().enumerate().skip(app.editor_scroll).take(view) {
            let style = fg(TEXT);
            let mut spans = vec![Span::raw(" ")];
            if row == cur_row {
                spans.push(Span::styled(chars[s..cursor].iter().collect::<String>(), style));
                if cursor < e {
                    spans.push(Span::styled(chars[cursor].to_string(), cursor_style));
                    spans.push(Span::styled(chars[cursor + 1..e].iter().collect::<String>(), style));
                } else {
                    spans.push(Span::styled(" ", cursor_style));
                }
            } else {
                spans.push(Span::styled(chars[s..e].iter().collect::<String>(), style));
            }
            lines.push(Line::from(spans));
        }
    }
    app.input_wrap = width;
    let ip = app.input.as_ref().unwrap();
    let hint: &str = match ip.kind {
        InputKind::Comment if crate::KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed) => {
            "ctrl-enter send · enter newline · ctrl-e editor"
        }
        InputKind::Comment => "alt-enter / ctrl-s send · enter newline · ctrl-e editor",
        InputKind::NewMilestone => "enter next · esc cancel",
        InputKind::MilestoneDue => "YYYY-MM-DD or empty · enter create",
        InputKind::Rename => "enter save · esc cancel",
        InputKind::Separator => "enter save (empty = plain line) · esc cancel",
        InputKind::NewIssue | InputKind::Body => "",
    };
    f.render_widget(Clear, r);
    f.render_widget(
        Paragraph::new(lines).block(
            Block::bordered()
                .border_type(BorderType::Rounded)
                .border_style(fg(LAVENDER))
                .style(Style::default().bg(BASE))
                .title(Line::styled(format!(" {} ", ip.title), fg(BLUE).bold()))
                .title_bottom(segs(&[(hint.into(), OVERLAY0)], LAVENDER)),
        ),
        r,
    );
}

/// Line style for the inline markdown editor.
#[derive(Clone, Copy)]
enum MdKind {
    Normal,
    Heading,
    Code,
    Quote,
    Comment,
}

fn md_style(k: MdKind) -> Style {
    match k {
        MdKind::Normal => fg(TEXT),
        MdKind::Heading => fg(LAVENDER).bold(),
        MdKind::Code => fg(PEACH),
        MdKind::Quote => fg(SUBTEXT).italic(),
        MdKind::Comment => fg(OVERLAY0),
    }
}

/// Full-size inline editor for an issue description (soft-wrapped, scrolling).
fn draw_editor(f: &mut Frame, area: Rect, app: &mut App) {
    let Some(ip) = app.input.as_ref() else { return };
    let r = Rect {
        x: area.x + 2,
        y: area.y + 1,
        width: area.width.saturating_sub(4),
        height: area.height.saturating_sub(2),
    };
    if r.width < 20 || r.height < 5 {
        return;
    }
    let hint = if crate::KITTY_KEYS.load(std::sync::atomic::Ordering::Relaxed) {
        "ctrl-enter save · ctrl-e $EDITOR · esc cancel"
    } else {
        "ctrl-s / alt-enter save · ctrl-e $EDITOR · esc cancel"
    };
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(fg(LAVENDER))
        .style(Style::default().bg(BASE))
        .title(Line::styled(format!(" {} ", trunc(&ip.title, r.width as usize - 6)), fg(BLUE).bold()))
        .title_bottom(segs(&[(hint.into(), OVERLAY0)], LAVENDER));
    f.render_widget(Clear, r);
    let inner = block.inner(r);
    f.render_widget(block, r);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    let width = (inner.width as usize).saturating_sub(1).max(1);
    let chars = &ip.input.chars;
    let cursor = ip.input.cursor;

    // Visual (wrapped) lines with a markdown kind per logical line.
    app.input_wrap = width;
    let (mut in_code, mut in_comment) = (false, false);
    let mut kind = MdKind::Normal;
    let segs_v: Vec<(usize, usize, bool, MdKind)> = wrap_rows(chars, width)
        .into_iter()
        .map(|(s, e, last)| {
            if s == 0 || chars[s - 1] == '\n' {
                let end = (s..chars.len()).find(|&i| chars[i] == '\n').unwrap_or(chars.len());
                let line: String = chars[s..end].iter().collect();
                let t = line.trim_start();
                kind = if in_comment || t.starts_with("<!--") {
                    in_comment = !line.contains("-->");
                    MdKind::Comment
                } else if t.starts_with("```") {
                    in_code = !in_code;
                    MdKind::Code
                } else if in_code {
                    MdKind::Code
                } else if t.starts_with('#') {
                    MdKind::Heading
                } else if t.starts_with('>') {
                    MdKind::Quote
                } else {
                    MdKind::Normal
                };
            }
            (s, e, last, kind)
        })
        .collect();

    let cur_row = segs_v
        .iter()
        .position(|&(s, e, last, _)| s <= cursor && (cursor < e || (cursor == e && last)))
        .unwrap_or(0);
    let h = inner.height as usize;
    app.editor_height = h;
    if cur_row < app.editor_scroll {
        app.editor_scroll = cur_row;
    } else if cur_row >= app.editor_scroll + h {
        app.editor_scroll = cur_row + 1 - h;
    }
    let cursor_style = Style::default().bg(LAVENDER).fg(BASE);
    let lines: Vec<Line> = segs_v
        .iter()
        .enumerate()
        .skip(app.editor_scroll)
        .take(h)
        .map(|(row, &(s, e, _, kind))| {
            let style = md_style(kind);
            let mut spans: Vec<Span> = Vec::new();
            if row == cur_row {
                let before: String = chars[s..cursor.max(s).min(e)].iter().collect();
                spans.push(Span::styled(before, style));
                if cursor < e {
                    spans.push(Span::styled(chars[cursor].to_string(), cursor_style));
                    spans.push(Span::styled(chars[cursor + 1..e].iter().collect::<String>(), style));
                } else {
                    spans.push(Span::styled(" ", cursor_style));
                }
            } else {
                spans.push(Span::styled(chars[s..e].iter().collect::<String>(), style));
            }
            Line::from(spans)
        })
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
    // scroll indicator
    if segs_v.len() > h {
        let mut sb = ScrollbarState::new(segs_v.len().saturating_sub(h))
            .position(app.editor_scroll)
            .viewport_content_length(h);
        f.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(None)
                .end_symbol(None)
                .track_symbol(Some("│"))
                .thumb_symbol("┃")
                .track_style(fg(LAVENDER))
                .thumb_style(fg(TEXT)),
            Rect { y: r.y + 1, height: r.height.saturating_sub(2), ..r },
            &mut sb,
        );
    }
}

/// Group picker shown after `,` (in the detail panel area, or as a popup).
fn draw_group_picker(f: &mut Frame, area: Rect, app: &App, in_panel: bool) {
    let groups = app.groups();
    let who = if app.selected.is_empty() {
        app.focused().and_then(|i| i.number).map(|n| format!("#{n}")).unwrap_or_default()
    } else {
        format!("{} issues", app.selected.len())
    };
    f.render_widget(Clear, area);
    let (inner, w) = if in_panel {
        let a = Rect { x: area.x + 2, width: area.width.saturating_sub(3), ..area };
        f.render_widget(Block::default().style(Style::default().bg(BASE)), area);
        let head = format!("Move {who} to … ");
        let fill = (a.width as usize).saturating_sub(head.width() + 2);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(head, fg(LAVENDER).bold()),
                Span::styled("─".repeat(fill), fg(LAVENDER)),
                Span::styled(" ,", fg(LAVENDER)),
            ])),
            Rect { height: 1, ..a },
        );
        (Rect { y: a.y + 2, height: a.height.saturating_sub(2), ..a }, a.width as usize)
    } else {
        let block = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(fg(LAVENDER))
            .style(Style::default().bg(BASE))
            .title(Line::styled(format!(" Move {who} to … "), fg(BLUE).bold()));
        let inner = block.inner(area);
        f.render_widget(block, area);
        (inner, inner.width as usize)
    };
    let mut lines: Vec<Line> = Vec::new();
    for (n, name, count) in &groups {
        let label = if *n == 0 {
            "(no group)".to_string()
        } else if name.is_empty() {
            format!("Group {n}")
        } else {
            clean(name)
        };
        let key = if *n <= 9 { format!(" {n} ") } else { "   ".into() };
        let cnt = count.to_string();
        let pad = w.saturating_sub(key.width() + 2 + label.width() + cnt.width() + 1);
        let sel = *n == app.group_cursor;
        let mut l = Line::from(vec![
            Span::styled(key, fg(PEACH).bold()),
            Span::raw("  "),
            Span::styled(label, if *n == 0 { fg(SUBTEXT) } else { fg(YELLOW).bold() }),
            Span::raw(" ".repeat(pad)),
            Span::styled(cnt, fg(OVERLAY0)),
        ]);
        if sel {
            l = l.style(Style::default().bg(SURFACE0));
        }
        lines.push(l);
    }
    if groups.len() == 1 {
        lines.push(Line::raw(""));
        lines.push(Line::styled("No separators yet — add one with -", fg(OVERLAY0).italic()));
    }
    lines.push(Line::raw(""));
    lines.push(Line::styled("digit or j/k + enter · esc cancel", fg(OVERLAY0)));
    f.render_widget(Paragraph::new(lines), inner);
}

/// Background strength of a moving issue (share of LAVENDER over BASE).
const MOVE_GLOW: f32 = 0.35;

/// Mix `a` into `b` by `k` (0 = b, 1 = a).
fn blend(a: Color, b: Color, k: f32) -> Color {
    match (a, b) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r2, g2, b2)) => {
            let m = |x: u8, y: u8| (y as f32 + (x as f32 - y as f32) * k).round() as u8;
            Color::Rgb(m(r1, r2), m(g1, g2), m(b1, b2))
        }
        _ => if k > 0.5 { a } else { b },
    }
}

/// Color of an issue type by name (from the organization's type definitions).
fn type_col(app: &App, name: &str) -> Color {
    app.project
        .as_ref()
        .and_then(|p| p.issue_types.iter().find(|t| t.name == name))
        .map_or(SUBTEXT, |t| type_color(&t.color))
}
