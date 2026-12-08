use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Kind {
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

#[derive(Clone, Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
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
}

/// Remove repeated items (same id), keeping the first. Returns how many were removed.
pub fn dedup_items(items: &mut Vec<Item>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let before = items.len();
    items.retain(|i| seen.insert(i.id.clone()));
    before - items.len()
}
