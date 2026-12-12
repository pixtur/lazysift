use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub enum Kind {
    #[default]
    Issue,
    PullRequest,
    Draft,
    Other,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Label {
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Item {
    /// Project item id (PVTI_…)
    pub id: String,
    /// Issue / PR / draft node id
    pub content_id: Option<String>,
    pub kind: Kind,
    pub number: Option<u64>,
    pub title: String,
    pub body: String,
    pub url: Option<String>,
    pub repo: Option<String>,
    pub closed: bool,
    /// COMPLETED, NOT_PLANNED, MERGED …
    pub state_reason: Option<String>,
    pub milestone: Option<String>,
    /// Organization issue type (Bug, Feature, …); issues only
    #[serde(default)]
    pub issue_type: Option<String>,
    pub labels: Vec<Label>,
    pub assignees: Vec<String>,
    pub author: Option<String>,
    pub status: Option<String>,
    pub size: Option<String>,
    pub parent: Option<(u64, String)>,
    /// (completed, total)
    pub sub_issues: Option<(u32, u32)>,
    pub comment_count: u32,
    pub updated_at: String,
    pub created_at: String,
    /// Full issue key (Jira: `PROJ-123`). None for GitHub, which uses `#number`.
    #[serde(default)]
    pub key: Option<String>,
    /// Priority name (Jira).
    #[serde(default)]
    pub priority: Option<String>,
    /// All versions of the issue (Jira Fix Versions), including those the milestone
    /// panel doesn't show.
    #[serde(default)]
    pub versions: Vec<String>,
    /// The tracker's sortable rank value (Jira: the board's rank field, a LexoRank
    /// string), if known: the refresh uses it to place issues others moved.
    #[serde(default)]
    pub rank: Option<String>,
    /// The tracker's own status when `status` holds something else (Jira: the board
    /// column is in `status`, the workflow status here).
    #[serde(default)]
    pub status_name: Option<String>,
}

impl Item {
    /// `PROJ-123` for Jira, `#123` for GitHub, empty for drafts.
    pub fn display_id(&self) -> String {
        match (&self.key, self.number) {
            (Some(k), _) => k.clone(),
            (None, Some(n)) => format!("#{n}"),
            (None, None) => String::new(),
        }
    }
}

/// How a status column is shown, and whether its issues count as closed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Waiting or parked (gray).
    Muted,
    /// Being worked on (normal text color).
    #[default]
    Active,
    /// Finished work that is still on the board (green).
    Done,
    /// Closed: dimmed, and hidden by the "Open" filter.
    Closed,
}

/// One entry of the status panel when the tracker defines its own columns (Jira board).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Column {
    pub name: String,
    pub role: Role,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelectField {
    pub id: String,
    /// (option id, option name)
    pub options: Vec<(String, String)>,
}

impl SelectField {
    pub fn option_id(&self, name: &str) -> Option<String> {
        self.options
            .iter()
            .find(|(_, n)| n == name)
            .map(|(id, _)| id.clone())
    }
    pub fn names(&self) -> Vec<String> {
        self.options.iter().map(|(_, n)| n.clone()).collect()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Milestone {
    pub id: String,
    pub title: String,
    pub open: bool,
    #[serde(default)]
    pub number: u64,
}

/// An organization-level issue type (Bug, Feature, …).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IssueTypeDef {
    pub id: String,
    pub name: String,
    /// GitHub color name: RED, BLUE, GREEN, GRAY, …
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LabelDef {
    pub id: String,
    pub name: String,
    pub color: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RepoMeta {
    pub id: String,
    pub name: String,
    pub milestones: Vec<Milestone>,
    pub labels: Vec<LabelDef>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub status_field: Option<SelectField>,
    pub size_field: Option<SelectField>,
    pub repos: Vec<RepoMeta>,
    pub items: Vec<Item>,
    /// Login of the authenticated user.
    #[serde(default)]
    pub viewer: String,
    #[serde(default)]
    pub issue_types: Vec<IssueTypeDef>,
    /// Status columns in display order (Jira board). Empty for GitHub, which uses
    /// `status_field`.
    #[serde(default)]
    pub columns: Vec<Column>,
    /// The column names in the board's own order, left to right (Jira); `columns` is
    /// sorted for display.
    #[serde(default)]
    pub board_order: Vec<String>,
    /// Priority names, highest first (Jira).
    #[serde(default)]
    pub priorities: Vec<String>,
    /// The priority most issues have; shown without an icon.
    #[serde(default)]
    pub usual_priority: Option<String>,
    /// Loaded from Jira (no "Mismatch" filter, no milestone editing yet).
    #[serde(default)]
    pub jira: bool,
    /// Problems found while loading (e.g. a config names a column the board doesn't
    /// have). Shown once after loading; not cached.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Comment {
    pub author: String,
    pub body: String,
    pub created_at: String,
}

impl Project {
    pub fn repo(&self, name: Option<&str>) -> Option<&RepoMeta> {
        let name = name?;
        self.repos.iter().find(|r| r.name == name)
    }

    /// All milestone titles across repos, naturally sorted, with open flag.
    pub fn milestones(&self) -> Vec<(String, bool)> {
        let mut out: Vec<(String, bool)> = Vec::new();
        for r in &self.repos {
            for m in &r.milestones {
                if let Some(e) = out.iter_mut().find(|(t, _)| *t == m.title) {
                    e.1 |= m.open;
                } else {
                    out.push((m.title.clone(), m.open));
                }
            }
        }
        out.sort_by(|a, b| natural_cmp(&a.0, &b.0));
        out
    }

    /// All label definitions (unique by name).
    pub fn labels(&self) -> Vec<LabelDef> {
        let mut out: Vec<LabelDef> = Vec::new();
        for r in &self.repos {
            for l in &r.labels {
                if !out.iter().any(|x| x.name == l.name) {
                    out.push(l.clone());
                }
            }
        }
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }

    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    pub fn index_of(&self, id: &str) -> Option<usize> {
        self.items.iter().position(|i| i.id == id)
    }
}

pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let o = na
                    .parse::<u64>()
                    .unwrap_or(0)
                    .cmp(&nb.parse::<u64>().unwrap_or(0));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

/// Local-only group separator, shown above the item `before` (None = end of list).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Separator {
    pub id: u64,
    pub before: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SeparatorFile {
    pub next_id: u64,
    pub list: Vec<Separator>,
}

/// UI state restored on the next start (sidebar filters by entry label, focused item).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UiState {
    #[serde(default)]
    pub filters: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub focused: Option<String>,
    /// Folded status sections (column names). None: the default (muted and closed).
    #[serde(default)]
    pub folded: Option<Vec<String>>,
    /// Collapsed sidebar panels (panel names).
    #[serde(default)]
    pub collapsed: Vec<String>,
}

/// Remove repeated items (same id), keeping the first. Returns how many were removed.
pub fn dedup_items(items: &mut Vec<Item>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let before = items.len();
    items.retain(|i| seen.insert(i.id.clone()));
    before - items.len()
}
