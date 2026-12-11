//! Jira Data Center / Server backend (REST API v2, personal access token).
//!
//! **Read-only.** This module sends GET requests only and contains no code that changes
//! anything in Jira: every write method of the `Backend` trait returns an error.
//!
//! Everything specific to one Jira installation (column roles, icons, version scheme)
//! comes from the config file (rule 6 in CLAUDE.md). Defaults come from Jira's own
//! metadata: the board's column order, status categories, priority order.

use crate::backend::{Backend, BoxFut, Created, RemoteOp};
use crate::config::JiraConfig;
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub const READ_ONLY: &str = "Jira is read-only in this version of lazysift";
/// Name of the status panel entry for statuses the board doesn't show.
pub const OFF_BOARD: &str = "Off board";

/// The token: `$JIRA_TOKEN`, otherwise `~/.config/lazysift/jira-token`.
pub fn get_token() -> Result<String> {
    if let Ok(t) = std::env::var("JIRA_TOKEN") {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    let path = dirs::config_dir()
        .ok_or_else(|| anyhow!("no config folder"))?
        .join("lazysift")
        .join("jira-token");
    let t = std::fs::read_to_string(&path)
        .with_context(|| format!("no Jira token: set $JIRA_TOKEN or put it into {}", path.display()))?;
    let t = t.trim().to_string();
    if t.is_empty() {
        bail!("{} is empty", path.display());
    }
    Ok(t)
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
}

impl Client {
    pub fn new(base: &str, token: String) -> Self {
        Self {
            http: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .expect("http client"),
            base: base.trim_end_matches('/').to_string(),
            token,
        }
    }

    /// The only request this client can make.
    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        let resp = self
            .http
            .get(format!("{}{path}", self.base))
            .query(query)
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .send()
            .await
            .with_context(|| format!("GET {path}"))?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_default();
        if !status.is_success() {
            let msgs: Vec<String> = v["errorMessages"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(String::from))
                .collect();
            bail!("Jira HTTP {status} for {path}: {}", msgs.join("; "));
        }
        Ok(v)
    }
}

/// One Jira scope (a JQL query, optionally with a board) as a `Backend`.
pub struct Jira {
    client: Client,
    cfg: JiraConfig,
}

impl Jira {
    pub fn new(cfg: JiraConfig, token: String) -> Self {
        Self { client: Client::new(&cfg.url, token), cfg }
    }

    fn host(&self) -> &str {
        self.cfg.url.trim_start_matches("https://").split('/').next().unwrap_or("jira")
    }

    async fn load_project(&self) -> Result<Project> {
        let c = &self.client;
        let myself = c.get("/rest/api/2/myself", &[]).await?;
        let board = match &self.cfg.board {
            Some(b) => Some(c.get(&format!("/rest/agile/1.0/board/{}/configuration", b.id), &[]).await?),
            None => None,
        };
        let priorities = c.get("/rest/api/2/priority", &[]).await?;
        // Order by the board's own rank field, so the list matches the board.
        let order = match board.as_ref().and_then(|b| b["ranking"]["rankCustomFieldId"].as_u64()) {
            Some(id) => format!("cf[{id}]"),
            None => "Rank".into(),
        };
        let jql = format!("({}) ORDER BY {order} ASC", self.cfg.scope);
        let mut fields = vec![
            "summary", "status", "issuetype", "fixVersions", "labels", "assignee", "reporter", "priority",
            "updated", "created", "description",
        ]
        .join(",");
        if let Some(size) = &self.cfg.fields.size {
            fields = format!("{fields},{size}");
        }
        let mut issues: Vec<Value> = Vec::new();
        loop {
            let page = c
                .get(
                    "/rest/api/2/search",
                    &[
                        ("jql", jql.clone()),
                        ("startAt", issues.len().to_string()),
                        ("maxResults", "100".into()),
                        ("fields", fields.clone()),
                    ],
                )
                .await?;
            let got = page["issues"].as_array().cloned().unwrap_or_default();
            let total = page["total"].as_u64().unwrap_or(0) as usize;
            let n = got.len();
            issues.extend(got);
            if n == 0 || issues.len() >= total {
                break;
            }
        }
        let mut keys: Vec<String> = issues
            .iter()
            .filter_map(|i| i["key"].as_str().and_then(|k| k.rsplit_once('-')).map(|(p, _)| p.to_string()))
            .collect();
        keys.sort();
        keys.dedup();
        let mut versions = Vec::new();
        for k in keys {
            versions.push((k.clone(), c.get(&format!("/rest/api/2/project/{k}/versions"), &[]).await?));
        }
        Ok(build_project(
            &self.cfg,
            &Inputs {
                viewer: myself["displayName"].as_str().unwrap_or("me").to_string(),
                board: board.as_ref(),
                priorities: &priorities,
                issues: &issues,
                versions: &versions,
            },
        ))
    }

    async fn load_comments(&self, key: &str) -> Result<Vec<Comment>> {
        let v = self.client.get(&format!("/rest/api/2/issue/{key}/comment"), &[]).await?;
        Ok(v["comments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| Comment {
                author: c["author"]["displayName"].as_str().unwrap_or("?").to_string(),
                body: crate::wiki::to_markdown(c["body"].as_str().unwrap_or("")),
                created_at: c["created"].as_str().unwrap_or("").to_string(),
            })
            .collect())
    }
}

impl Backend for Jira {
    fn name(&self) -> String {
        match &self.cfg.board {
            Some(b) => format!("{} board {}", self.host(), b.id),
            None => self.host().to_string(),
        }
    }
    fn cache_key(&self) -> String {
        // Host plus a hash of the scope: a different scope gets its own cache and groups.
        let safe: String = self.host().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        format!("jira-{safe}-{:016x}", fnv1a(&self.cfg.scope))
    }
    fn read_only(&self) -> Option<&'static str> {
        Some(READ_ONLY)
    }
    fn load(&self) -> BoxFut<'_, Project> {
        Box::pin(self.load_project())
    }
    fn comments<'a>(&'a self, content_id: &'a str) -> BoxFut<'a, Vec<Comment>> {
        Box::pin(self.load_comments(content_id))
    }
    fn create_issue<'a>(&'a self, _op: &'a RemoteOp) -> BoxFut<'a, Created> {
        Box::pin(async { Err(anyhow!(READ_ONLY)) })
    }
    fn create_milestone<'a>(&'a self, _r: &'a str, _t: &'a str, _d: Option<&'a str>) -> BoxFut<'a, Milestone> {
        Box::pin(async { Err(anyhow!(READ_ONLY)) })
    }
    fn execute<'a>(&'a self, _op: &'a RemoteOp) -> BoxFut<'a, ()> {
        Box::pin(async { Err(anyhow!(READ_ONLY)) })
    }
}

/// Stable 64-bit FNV-1a hash (std's hasher may change between Rust versions).
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

/// The raw answers `build_project` needs.
pub struct Inputs<'a> {
    pub viewer: String,
    /// `/rest/agile/1.0/board/{id}/configuration`
    pub board: Option<&'a Value>,
    /// `/rest/api/2/priority` (highest first)
    pub priorities: &'a Value,
    /// `issues` of all search pages, in rank order
    pub issues: &'a [Value],
    /// (project key, `/rest/api/2/project/{key}/versions`)
    pub versions: &'a [(String, Value)],
}

/// Symbol by position on the board: the shape fills up from left to right.
fn position_icon(i: usize, n: usize) -> &'static str {
    const FILL: [&str; 5] = ["○", "◔", "◑", "◕", "●"];
    if n <= 1 {
        return FILL[4];
    }
    FILL[(i as f32 * 4.0 / (n - 1) as f32).round() as usize]
}

/// Display order of the columns (status panel, list sections): the configured ones
/// first; then by role (active, done, muted, closed); within a role, the column
/// closest to done (furthest right on the board) first. "Off board" stays last.
fn sort_sections(columns: &mut [Column], order: &[String]) {
    let role_rank = |r: Role| match r {
        Role::Active => 0,
        Role::Done => 1,
        Role::Muted => 2,
        Role::Closed => 3,
    };
    let board_pos: HashMap<String, usize> = columns.iter().enumerate().map(|(i, c)| (c.name.clone(), i)).collect();
    columns.sort_by_key(|c| {
        let configured = order.iter().position(|n| *n == c.name).unwrap_or(usize::MAX);
        let off = c.name == OFF_BOARD;
        (configured, off, role_rank(c.role), std::cmp::Reverse(board_pos[&c.name]))
    });
}

fn category_role(cat: &str) -> Role {
    if cat == "done" { Role::Closed } else { Role::Active }
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str().map(String::from)
}

/// Turn Jira's answers into the lazysift model. Pure: no network, so it is tested
/// with made-up projects.
pub fn build_project(cfg: &JiraConfig, inp: &Inputs) -> Project {
    let mut warnings = Vec::new();
    let pattern = cfg.fields.milestone_pattern.as_deref().and_then(|p| regex::Regex::new(p).ok());
    let version_shown = |name: &str| pattern.as_ref().is_none_or(|r| r.is_match(name));

    // status id → category key, from the issues (board answers only have ids)
    let mut category: HashMap<String, String> = HashMap::new();
    for i in inp.issues {
        let st = &i["fields"]["status"];
        if let (Some(id), Some(cat)) = (str_of(&st["id"]), str_of(&st["statusCategory"]["key"])) {
            category.insert(id, cat);
        }
    }

    // Columns: the board's, or one per status found (ordered by category).
    let mut columns: Vec<Column> = Vec::new();
    let mut column_of: HashMap<String, String> = HashMap::new(); // status id → column name
    let mut off_board = false;
    match (inp.board, &cfg.board) {
        (Some(b), Some(bc)) => {
            let cols = b["columnConfig"]["columns"].as_array().cloned().unwrap_or_default();
            let n = cols.len();
            for (k, c) in cols.iter().enumerate() {
                let name = str_of(&c["name"]).unwrap_or_default();
                let ids: Vec<String> = c["statuses"].as_array().into_iter().flatten().filter_map(|s| str_of(&s["id"])).collect();
                let role = bc.columns.get(&name).copied().unwrap_or_else(|| {
                    let cats: Vec<&String> = ids.iter().filter_map(|id| category.get(id)).collect();
                    if !cats.is_empty() && cats.iter().all(|c| *c == "done") { Role::Closed } else { Role::Active }
                });
                let icon = bc.icons.get(&name).cloned().unwrap_or_else(|| position_icon(k, n).to_string());
                for id in ids {
                    column_of.insert(id, name.clone());
                }
                columns.push(Column { name, role, icon });
            }
            for name in bc.columns.keys().chain(bc.icons.keys()) {
                if !columns.iter().any(|c| &c.name == name) {
                    warnings.push(format!("Config names column \"{name}\", which board {} doesn't have", bc.id));
                }
            }
            off_board = true;
        }
        _ => {
            let mut seen: Vec<(String, String)> = Vec::new(); // (name, category)
            for i in inp.issues {
                let st = &i["fields"]["status"];
                let name = str_of(&st["name"]).unwrap_or_default();
                if !seen.iter().any(|(n, _)| *n == name) {
                    seen.push((name, str_of(&st["statusCategory"]["key"]).unwrap_or_default()));
                }
            }
            let rank = |c: &str| match c {
                "new" => 0,
                "indeterminate" => 1,
                _ => 2,
            };
            seen.sort_by_key(|(_, c)| rank(c));
            for (name, cat) in seen {
                let icon = ["○", "◑", "●"][rank(&cat)].to_string();
                columns.push(Column { name, role: category_role(&cat), icon });
            }
        }
    }
    let off_role = cfg.board.as_ref().and_then(|b| b.off_board).unwrap_or(Role::Closed);

    // priorities: Jira's order; the most common one gets no icon
    let priorities: Vec<String> = inp.priorities.as_array().into_iter().flatten().filter_map(|p| str_of(&p["name"])).collect();
    let mut prio_count: BTreeMap<String, usize> = BTreeMap::new();
    let mut types: Vec<IssueTypeDef> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    let mut items = Vec::new();
    let mut uses_off_board = false;
    for i in inp.issues {
        let f = &i["fields"];
        let key = str_of(&i["key"]).unwrap_or_default();
        let (project, number) = match key.rsplit_once('-') {
            Some((p, n)) => (p.to_string(), n.parse().ok()),
            None => (String::new(), None),
        };
        let status_name = str_of(&f["status"]["name"]);
        let status_id = str_of(&f["status"]["id"]).unwrap_or_default();
        let (status, role) = if off_board {
            match column_of.get(&status_id) {
                Some(c) => (c.clone(), columns.iter().find(|x| &x.name == c).map(|x| x.role).unwrap_or_default()),
                None => {
                    uses_off_board = true;
                    (OFF_BOARD.to_string(), off_role)
                }
            }
        } else {
            let name = status_name.clone().unwrap_or_default();
            let role = columns.iter().find(|c| c.name == name).map(|c| c.role).unwrap_or_default();
            (name, role)
        };
        let versions: Vec<String> = f["fixVersions"].as_array().into_iter().flatten().filter_map(|v| str_of(&v["name"])).collect();
        let milestone = versions.iter().filter(|v| version_shown(v)).max_by(|a, b| natural_cmp(a, b)).cloned();
        let issue_type = str_of(&f["issuetype"]["name"]);
        if let Some(t) = &issue_type {
            if !types.iter().any(|x| &x.name == t) {
                types.push(IssueTypeDef {
                    id: str_of(&f["issuetype"]["id"]).unwrap_or_default(),
                    name: t.clone(),
                    color: "GRAY".into(),
                });
            }
        }
        let item_labels: Vec<Label> = f["labels"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(str_of)
            .map(|name| Label { name, color: LABEL_COLOR.into() })
            .collect();
        for l in &item_labels {
            if !labels.contains(&l.name) {
                labels.push(l.name.clone());
            }
        }
        let priority = str_of(&f["priority"]["name"]);
        if let Some(p) = &priority {
            *prio_count.entry(p.clone()).or_default() += 1;
        }
        let size = cfg.fields.size.as_ref().and_then(|s| match &f[s.as_str()] {
            Value::Number(n) => Some(n.to_string()),
            Value::String(s) => Some(s.clone()),
            v => str_of(&v["value"]),
        });
        items.push(Item {
            id: key.clone(),
            content_id: Some(key.clone()),
            kind: Kind::Issue,
            number,
            title: str_of(&f["summary"]).unwrap_or_default(),
            body: crate::wiki::to_markdown(f["description"].as_str().unwrap_or("")),
            url: Some(format!("{}/browse/{key}", cfg.url)),
            repo: Some(project),
            closed: role == Role::Closed,
            state_reason: None,
            milestone,
            issue_type,
            labels: item_labels,
            assignees: str_of(&f["assignee"]["displayName"]).into_iter().collect(),
            author: str_of(&f["reporter"]["displayName"]),
            status: Some(status),
            size,
            parent: None,
            sub_issues: None,
            // Unknown without loading them; comments are fetched when the issue is focused.
            comment_count: 1,
            updated_at: str_of(&f["updated"]).unwrap_or_default(),
            created_at: str_of(&f["created"]).unwrap_or_default(),
            key: Some(key),
            priority,
            versions,
            status_name,
        });
    }
    if off_board && uses_off_board {
        columns.push(Column { name: OFF_BOARD.into(), role: off_role, icon: "✓".into() });
    }
    let order: &[String] = cfg.board.as_ref().map_or(&[], |b| b.section_order.as_slice());
    for name in order {
        if !columns.iter().any(|c| &c.name == name) {
            warnings.push(format!("Config: section_order names column \"{name}\", which the board doesn't have"));
        }
    }
    sort_sections(&mut columns, order);
    // Only the priorities in use, in Jira's order: icons depend on the distance to
    // the usual one, and unused levels would skew that.
    let priorities: Vec<String> = priorities.into_iter().filter(|p| prio_count.contains_key(p)).collect();
    let usual_priority = prio_count.into_iter().max_by_key(|(_, n)| *n).map(|(p, _)| p);

    labels.sort_by_key(|l| l.to_lowercase());
    let mut repos: Vec<RepoMeta> = inp
        .versions
        .iter()
        .map(|(key, vs)| RepoMeta {
            id: key.clone(),
            name: key.clone(),
            milestones: vs
                .as_array()
                .into_iter()
                .flatten()
                .filter(|v| v["archived"].as_bool() != Some(true))
                .filter_map(|v| {
                    let title = str_of(&v["name"])?;
                    version_shown(&title).then(|| Milestone {
                        id: str_of(&v["id"]).unwrap_or_default(),
                        title,
                        open: v["released"].as_bool() != Some(true),
                        number: 0,
                    })
                })
                .collect(),
            labels: vec![],
        })
        .collect();
    // labels are global in Jira: attach them to the first project
    let label_defs: Vec<LabelDef> = labels.into_iter().map(|name| LabelDef { id: name.clone(), name, color: LABEL_COLOR.into() }).collect();
    match repos.first_mut() {
        Some(r) => r.labels = label_defs,
        None => repos.push(RepoMeta { id: String::new(), name: String::new(), milestones: vec![], labels: label_defs }),
    }

    Project {
        id: cfg.board.as_ref().map(|b| b.id.to_string()).unwrap_or_default(),
        title: inp.board.and_then(|b| str_of(&b["name"])).unwrap_or_else(|| "Jira".into()),
        status_field: None,
        size_field: None,
        repos,
        items,
        viewer: inp.viewer.clone(),
        issue_types: types,
        columns,
        priorities,
        usual_priority,
        jira: true,
        warnings,
    }
}

/// Jira labels have no colors: all get one muted color (hex, as GitHub's).
const LABEL_COLOR: &str = "7f849c";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Companion, JiraBoard, JiraCreate, JiraFields};
    use serde_json::json;

    fn issue(key: &str, status: (&str, &str, &str), versions: &[&str], prio: &str) -> Value {
        json!({
            "key": key,
            "fields": {
                "summary": format!("Summary of {key}"),
                "status": { "id": status.0, "name": status.1, "statusCategory": { "key": status.2 } },
                "issuetype": { "id": "10", "name": if key.ends_with('1') { "Bug" } else { "Task" } },
                "fixVersions": versions.iter().map(|v| json!({ "name": v })).collect::<Vec<_>>(),
                "labels": ["Backend", "urgent"],
                "assignee": { "displayName": "Doe, Jane (ACME)" },
                "reporter": { "displayName": "Max Muster" },
                "priority": { "name": prio },
                "description": "h2. Goal\n* first *point*",
                "updated": "2026-01-02T10:00:00.000+0100",
                "created": "2026-01-01T10:00:00.000+0100"
            }
        })
    }

    fn cfg(board: Option<JiraBoard>, pattern: Option<&str>) -> JiraConfig {
        JiraConfig {
            url: "https://jira.example.com".into(),
            scope: "project = PROJ".into(),
            fields: JiraFields {
                milestone: None,
                size: None,
                milestone_pattern: pattern.map(String::from),
                companion: Some(Companion { pattern: "x".into(), set: "y".into() }),
            },
            create: JiraCreate::default(),
            board,
        }
    }

    /// Project 1: a board with five columns, a config that sets roles and an icon,
    /// two version schemes, and a status that is off the board.
    #[test]
    fn board_project_with_roles_versions_and_off_board() {
        let board = json!({
            "name": "Team board",
            "ranking": { "rankCustomFieldId": 12345 },
            "columnConfig": { "columns": [
                { "name": "Ideas", "statuses": [{ "id": "1" }] },
                { "name": "On hold", "statuses": [{ "id": "2" }] },
                { "name": "Doing", "statuses": [{ "id": "3" }] },
                { "name": "Testing", "statuses": [{ "id": "4" }] },
                { "name": "Shipped", "statuses": [{ "id": "5" }] }
            ]}
        });
        let mut roles = BTreeMap::new();
        roles.insert("On hold".to_string(), Role::Muted);
        roles.insert("Testing".to_string(), Role::Done);
        roles.insert("Nonexistent".to_string(), Role::Muted);
        let mut icons = BTreeMap::new();
        icons.insert("On hold".to_string(), "⊘".to_string());
        let c = cfg(
            Some(JiraBoard { id: 100, off_board: None, columns: roles, icons, section_order: vec![] }),
            Some(r"^\d{4}\.REL\d{2}\.\d+$"),
        );
        let issues = vec![
            issue("PROJ-11", ("3", "In Progress", "indeterminate"), &["R26.07", "2026.REL07.1"], "Medium"),
            issue("PROJ-12", ("2", "Waiting", "indeterminate"), &["2026.REL07.1", "2026.REL07.2"], "High"),
            issue("PROJ-13", ("5", "Released", "done"), &[], "Medium"),
            issue("PROJ-14", ("99", "Archived", "done"), &["R26.07"], "Low"),
        ];
        let prios = json!([{ "name": "Highest" }, { "name": "High" }, { "name": "Medium" }, { "name": "Low" }]);
        let versions = vec![(
            "PROJ".to_string(),
            json!([
                { "id": "1", "name": "2026.REL07.1", "released": true },
                { "id": "2", "name": "2026.REL07.2", "released": false },
                { "id": "3", "name": "R26.07", "released": false },
                { "id": "4", "name": "2025.REL01.1", "released": true, "archived": true }
            ]),
        )];
        let p = build_project(
            &c,
            &Inputs { viewer: "Me".into(), board: Some(&board), priorities: &prios, issues: &issues, versions: &versions },
        );

        let cols: Vec<(&str, Role, &str)> = p.columns.iter().map(|c| (c.name.as_str(), c.role, c.icon.as_str())).collect();
        // sorted by role, closest to done first; icons keep the board position
        assert_eq!(
            cols,
            vec![
                ("Doing", Role::Active, "◑"),
                ("Ideas", Role::Active, "○"),
                ("Testing", Role::Done, "◕"),
                ("On hold", Role::Muted, "⊘"),
                ("Shipped", Role::Closed, "●"),
                (OFF_BOARD, Role::Closed, "✓"),
            ]
        );
        assert_eq!(p.warnings.len(), 1);
        assert!(p.warnings[0].contains("Nonexistent"));

        let it = |k: &str| p.items.iter().find(|i| i.id == k).unwrap();
        assert_eq!(it("PROJ-11").status.as_deref(), Some("Doing"));
        assert_eq!(it("PROJ-11").status_name.as_deref(), Some("In Progress"));
        assert!(!it("PROJ-11").closed);
        assert!(it("PROJ-13").closed);
        assert_eq!(it("PROJ-14").status.as_deref(), Some(OFF_BOARD));
        assert!(it("PROJ-14").closed);

        // milestone: only the release scheme; the highest of several
        assert_eq!(it("PROJ-11").milestone.as_deref(), Some("2026.REL07.1"));
        assert_eq!(it("PROJ-12").milestone.as_deref(), Some("2026.REL07.2"));
        assert_eq!(it("PROJ-14").milestone, None);
        assert_eq!(it("PROJ-11").versions, vec!["R26.07", "2026.REL07.1"]);
        let ms = p.milestones();
        assert_eq!(ms, vec![("2026.REL07.1".to_string(), false), ("2026.REL07.2".to_string(), true)]);

        assert_eq!(p.priorities, vec!["High", "Medium", "Low"]);
        assert_eq!(p.usual_priority.as_deref(), Some("Medium"));
        assert_eq!(it("PROJ-11").number, Some(11));
        assert_eq!(it("PROJ-11").display_id(), "PROJ-11");
        assert_eq!(it("PROJ-11").url.as_deref(), Some("https://jira.example.com/browse/PROJ-11"));
        assert_eq!(it("PROJ-11").body, "## Goal\n- first **point**");
        assert_eq!(it("PROJ-11").assignees, vec!["Doe, Jane (ACME)"]);
        assert_eq!(p.labels().iter().map(|l| l.name.as_str()).collect::<Vec<_>>(), vec!["Backend", "urgent"]);
        assert!(p.jira);
    }

    /// Project 2: no board and no version pattern. Statuses become the columns,
    /// ordered by category; done means closed.
    #[test]
    fn project_without_board_uses_status_categories() {
        let issues = vec![
            issue("SHOP-21", ("7", "Ready", "done"), &["v2"], "P2"),
            issue("SHOP-22", ("8", "Open", "new"), &["v1", "v2"], "P1"),
            issue("SHOP-23", ("9", "Coding", "indeterminate"), &[], "P2"),
        ];
        let prios = json!([{ "name": "P1" }, { "name": "P2" }, { "name": "P3" }]);
        let versions = vec![("SHOP".to_string(), json!([{ "id": "1", "name": "v1" }, { "id": "2", "name": "v2" }]))];
        let p = build_project(
            &cfg(None, None),
            &Inputs { viewer: "Me".into(), board: None, priorities: &prios, issues: &issues, versions: &versions },
        );
        let cols: Vec<(&str, Role)> = p.columns.iter().map(|c| (c.name.as_str(), c.role)).collect();
        assert_eq!(cols, vec![("Coding", Role::Active), ("Open", Role::Active), ("Ready", Role::Closed)]);
        assert!(p.warnings.is_empty());
        let it = |k: &str| p.items.iter().find(|i| i.id == k).unwrap();
        assert!(it("SHOP-21").closed);
        assert_eq!(it("SHOP-22").status.as_deref(), Some("Open"));
        assert_eq!(it("SHOP-22").milestone.as_deref(), Some("v2"));
        assert_eq!(p.usual_priority.as_deref(), Some("P2"));
        assert_eq!(p.milestones().len(), 2);
    }

    #[test]
    fn configured_section_order_comes_first() {
        let mut cols: Vec<Column> = ["A", "B", "C", OFF_BOARD]
            .iter()
            .map(|n| Column { name: n.to_string(), role: if *n == "C" { Role::Muted } else { Role::Active }, icon: String::new() })
            .collect();
        sort_sections(&mut cols, &["C".to_string()]);
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["C", "B", "A", OFF_BOARD]);
    }

    #[test]
    fn position_icons_fill_up() {
        let v: Vec<&str> = (0..10).map(|i| position_icon(i, 10)).collect();
        assert_eq!(v, vec!["○", "○", "◔", "◔", "◑", "◑", "◕", "◕", "●", "●"]);
        assert_eq!(position_icon(0, 1), "●");
    }

    #[test]
    fn cache_key_is_stable_and_safe() {
        let j = Jira::new(cfg(None, None), "t".into());
        assert_eq!(j.cache_key(), format!("jira-jira_example_com-{:016x}", fnv1a("project = PROJ")));
        assert_eq!(fnv1a("a"), 0xaf63dc4c8601ec8c);
        assert_eq!(j.read_only(), Some(READ_ONLY));
    }
}
