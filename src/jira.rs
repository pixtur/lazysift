//! Jira Data Center / Server backend (REST API v2, personal access token).
//!
//! **Read-only, except the title and the rank of allowlisted issues** (`[jira.writes]` in
//! the personal config file, off by default, dry run by default). The client's only
//! write requests are `Client::put_summary` and `Client::put_rank`; every other write
//! method returns an error. A write passes these guards, in this order (see "Remote
//! writes" in CLAUDE.md): writes enabled, issue and field on the allowlists, session
//! limit, loaded in this session, (title: description unchanged), still inside the
//! scope, unchanged in Jira since loading (`updated` and title), journal entry on disk,
//! dry run, then the request with only that change, and reading back to verify it.
//!
//! Everything specific to one Jira installation (column roles, version scheme)
//! comes from the config file (rule 6 in CLAUDE.md). Defaults come from Jira's own
//! metadata: the board's column order, status categories, priority order.

use crate::backend::{Backend, BoxFut, Created, Delta, RemoteOp};
use crate::config::JiraConfig;
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

pub const READ_ONLY: &str = "Jira is read-only in this version of lazyissue";
pub const LIMITED: &str = "Jira: only the allowlisted fields of allowlisted issues can be changed";
/// Name of the status panel entry for statuses the board doesn't show.
pub const OFF_BOARD: &str = "Off board";

/// The token: `$JIRA_TOKEN`, otherwise `~/.config/lazyissue/jira-token`.
pub fn get_token() -> Result<String> {
    if let Ok(t) = std::env::var("JIRA_TOKEN") {
        if !t.trim().is_empty() {
            return Ok(t.trim().to_string());
        }
    }
    let path = dirs::config_dir()
        .ok_or_else(|| anyhow!("no config folder"))?
        .join(crate::cache::APP_DIR)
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

    /// Rank one issue directly after / before another (Jira Agile API).
    async fn put_rank(&self, key: &str, after: bool, reference: &str, field_id: u64) -> Result<()> {
        if !crate::config::is_issue_key(key) || !crate::config::is_issue_key(reference) {
            bail!("not an issue key: {key} / {reference}");
        }
        let path = "/rest/agile/1.0/issue/rank";
        let resp = self
            .http
            .put(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .json(&rank_body(key, after, reference, field_id))
            .send()
            .await
            .with_context(|| format!("PUT {path}"))?;
        let status = resp.status();
        // 204: done. 207 (multi-status) means at least one issue failed: an error here.
        if status.as_u16() != 204 {
            let v: Value = resp.json().await.unwrap_or_default();
            bail!("Jira HTTP {status} for PUT {path}: {v}");
        }
        Ok(())
    }

    /// Add a comment (wiki markup) to one issue; returns the new comment's id.
    async fn post_comment(&self, key: &str, body: &str) -> Result<String> {
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        let path = format!("/rest/api/2/issue/{key}/comment");
        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .json(&comment_body(body))
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_default();
        if status.as_u16() != 201 {
            bail!("Jira HTTP {status} for POST {path}: {} {}", v["errorMessages"], v["errors"]);
        }
        str_of(&v["id"]).ok_or_else(|| anyhow!("Jira created the comment but sent no id"))
    }

    /// Create one issue with these fields; returns its key. Nothing else is sent.
    async fn post_issue(&self, fields: &Value) -> Result<String> {
        let path = "/rest/api/2/issue";
        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .json(&serde_json::json!({ "fields": fields }))
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_default();
        if status.as_u16() != 201 {
            bail!("Jira HTTP {status} for POST {path}: {} {}", v["errorMessages"], v["errors"]);
        }
        str_of(&v["key"]).filter(|k| crate::config::is_issue_key(k)).ok_or_else(|| anyhow!("Jira created an issue but sent no key"))
    }

    /// Run one workflow transition (its id) on one issue. Nothing else is sent.
    async fn post_transition(&self, key: &str, id: &str) -> Result<()> {
        if !crate::config::is_issue_key(key) || id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
            bail!("not a valid transition: {key} / {id}");
        }
        let path = format!("/rest/api/2/issue/{key}/transitions");
        let resp = self
            .http
            .post(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .json(&serde_json::json!({ "transition": { "id": id } }))
            .send()
            .await
            .with_context(|| format!("POST {path}"))?;
        let status = resp.status();
        if status.as_u16() != 204 {
            let v: Value = resp.json().await.unwrap_or_default();
            bail!("Jira HTTP {status} for POST {path}: {} {}", v["errorMessages"], v["errors"]);
        }
        Ok(())
    }

    /// Set the summary of one issue. Nothing else is sent.
    async fn put_summary(&self, key: &str, summary: &str) -> Result<()> {
        self.put_issue(key, &summary_body(summary)).await
    }

    /// `PUT /issue/{key}` with a body built by `summary_body` or `list_body` (only the
    /// changed field).
    async fn put_issue(&self, key: &str, body: &Value) -> Result<()> {
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        let path = format!("/rest/api/2/issue/{key}");
        let resp = self
            .http
            .put(format!("{}{path}", self.base))
            .bearer_auth(&self.token)
            .header("Accept", "application/json")
            .json(body)
            .send()
            .await
            .with_context(|| format!("PUT {path}"))?;
        let status = resp.status();
        if !status.is_success() {
            let v: Value = resp.json().await.unwrap_or_default();
            bail!("Jira HTTP {status} for PUT {path}: {} {}", v["errorMessages"], v["errors"]);
        }
        Ok(())
    }
}

/// Add people (Jira user objects with `name` and `displayName`) to the display name →
/// login name table. A display name used by two logins maps to None (ambiguous).
fn learn_people<'a>(people: &mut HashMap<String, Option<String>>, users: impl Iterator<Item = &'a Value>) {
    for u in users {
        let (Some(display), Some(name)) = (str_of(&u["displayName"]), str_of(&u["name"])) else { continue };
        match people.get(&display) {
            Some(Some(n)) if *n != name => {
                people.insert(display, None);
            }
            Some(_) => {}
            None => {
                people.insert(display, Some(name));
            }
        }
    }
}

/// Issue types and components of the scope's issues, with counts: a new issue gets
/// the same kind of values, so it stays inside the scope.
#[derive(Default, Debug, Clone)]
struct ScopeStats {
    /// (id, name, issues)
    types: Vec<(String, String, usize)>,
    /// (name, issues)
    components: Vec<(String, usize)>,
    total: usize,
    without_component: usize,
}

impl ScopeStats {
    fn of(issues: &[Value]) -> Self {
        let mut s = ScopeStats { total: issues.len(), ..Default::default() };
        for i in issues {
            let f = &i["fields"];
            if let (Some(id), Some(name)) = (str_of(&f["issuetype"]["id"]), str_of(&f["issuetype"]["name"])) {
                match s.types.iter_mut().find(|t| t.0 == id) {
                    Some(t) => t.2 += 1,
                    None => s.types.push((id, name, 1)),
                }
            }
            let comps: Vec<String> = f["components"].as_array().into_iter().flatten().filter_map(|c| str_of(&c["name"])).collect();
            if comps.is_empty() {
                s.without_component += 1;
            }
            for c in comps {
                match s.components.iter_mut().find(|x| x.0 == c) {
                    Some(x) => x.1 += 1,
                    None => s.components.push((c, 1)),
                }
            }
        }
        // most used first (ties: by name), so the default is the first
        s.types.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
        s.components.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        s
    }
}

/// Type (id, name) and component of a new issue: the type of the active filter, else
/// `[jira.create] type`, else the scope's most used type; the component from
/// `[jira.create] component`, else, if every issue in the scope has one, the most used.
/// Values the scope's issues don't have are refused: the new issue would fall out.
fn create_kind(cfg: &JiraConfig, stats: &ScopeStats, filter_type: Option<&str>) -> Result<((String, String), Option<String>), String> {
    let pick_type = |name: &str, from: &str| {
        stats
            .types
            .iter()
            .find(|t| t.0 == name || t.1 == name)
            .map(|t| (t.0.clone(), t.1.clone()))
            .ok_or(format!("{from} \"{name}\" isn't a type of any issue in the scope; nothing sent"))
    };
    let ty = match (filter_type, &cfg.create.issue_type) {
        (Some(t), _) => pick_type(t, "issue type")?,
        (None, Some(t)) => pick_type(t, "[jira.create] type")?,
        (None, None) => stats.types.first().map(|t| (t.0.clone(), t.1.clone())).ok_or("no issue types known yet: reload first")?,
    };
    let component = match &cfg.create.component {
        Some(c) if stats.components.iter().any(|x| &x.0 == c) => Some(c.clone()),
        Some(c) => return Err(format!("[jira.create] component \"{c}\" isn't on any issue in the scope; nothing sent")),
        None if stats.total > 0 && stats.without_component == 0 => stats.components.first().map(|c| c.0.clone()),
        None => None,
    };
    Ok((ty, component))
}

/// The status ids of a board column (None without a board: sections are statuses).
fn column_status_ids(board: Option<&Value>, column: &str) -> Option<Vec<String>> {
    let cols = board?["columnConfig"]["columns"].as_array()?;
    let c = cols.iter().find(|c| c["name"].as_str() == Some(column))?;
    Some(c["statuses"].as_array().into_iter().flatten().filter_map(|s| str_of(&s["id"])).collect())
}

/// Does a status (id, name) belong to the section? A board column holds status ids;
/// without a board the section is the status name.
fn in_section(ids: Option<&[String]>, section: &str, status_id: &str, status_name: &str) -> bool {
    match ids {
        Some(ids) => ids.iter().any(|i| i == status_id),
        None => status_name == section,
    }
}

/// The transition (id, target status name) into the section: the first of the
/// column's statuses (board order) that the issue can move to directly.
fn pick_transition(transitions: &Value, ids: Option<&[String]>, section: &str) -> Option<(String, String)> {
    let list: Vec<&Value> = transitions["transitions"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let fits = |t: &&Value| in_section(ids, section, t["to"]["id"].as_str().unwrap_or(""), t["to"]["name"].as_str().unwrap_or(""));
    let found = match ids {
        Some(ids) => ids.iter().find_map(|id| list.iter().find(|t| t["to"]["id"].as_str() == Some(id.as_str()))).copied(),
        None => list.iter().copied().find(fits),
    }?;
    Some((str_of(&found["id"])?, str_of(&found["to"]["name"]).unwrap_or_default()))
}

/// Fields a transition requires that have no default (e.g. a resolution on a screen),
/// by name, from `/transitions?expand=transitions.fields`.
fn required_fields(transitions: &Value, id: &str) -> Vec<String> {
    let Some(t) = transitions["transitions"].as_array().and_then(|a| a.iter().find(|t| t["id"].as_str() == Some(id))) else {
        return Vec::new();
    };
    let mut names: Vec<String> = t["fields"]
        .as_object()
        .map(|m| {
            m.iter()
                .filter(|(_, f)| f["required"].as_bool() == Some(true) && f["hasDefaultValue"].as_bool() != Some(true))
                .map(|(k, f)| str_of(&f["name"]).unwrap_or_else(|| k.clone()))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// A new issue, checked and ready to send.
struct NewIssue {
    project: String,
    summary: String,
    type_name: String,
    versions: Vec<String>,
    fields: Value,
}

/// Fields of a new issue: only these, empty ones left out.
#[allow(clippy::too_many_arguments)]
fn create_fields(project: &str, type_id: &str, summary: &str, reporter: Option<&str>, wiki: &str, component: Option<&str>, versions: &[String], labels: &[String]) -> Value {
    let mut f = serde_json::Map::new();
    f.insert("project".into(), serde_json::json!({ "key": project }));
    f.insert("issuetype".into(), serde_json::json!({ "id": type_id }));
    f.insert("summary".into(), serde_json::json!(summary));
    if let Some(r) = reporter {
        f.insert("reporter".into(), serde_json::json!({ "name": r }));
    }
    if !wiki.is_empty() {
        f.insert("description".into(), serde_json::json!(wiki));
    }
    if let Some(c) = component {
        f.insert("components".into(), serde_json::json!([{ "name": c }]));
    }
    if !versions.is_empty() {
        f.insert("fixVersions".into(), Value::Array(versions.iter().map(|v| serde_json::json!({ "name": v })).collect()));
    }
    if !labels.is_empty() {
        f.insert("labels".into(), serde_json::json!(labels));
    }
    Value::Object(f)
}

/// Check new-issue fields against Jira's create screen (`createmeta` of the type): every
/// field sent must be on it, every required field must be sent or have a default.
fn check_create_screen(meta: &Value, fields: &Value) -> Result<(), String> {
    let screen: Vec<&Value> = meta["values"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    if screen.is_empty() {
        return Err("Jira sent no create screen for this type; nothing sent".into());
    }
    let sent: Vec<&String> = fields.as_object().map(|o| o.keys().collect()).unwrap_or_default();
    let on_screen = |id: &str| screen.iter().any(|f| f["fieldId"].as_str() == Some(id));
    let off: Vec<&str> = sent.iter().map(|s| s.as_str()).filter(|s| !on_screen(s)).collect();
    if !off.is_empty() {
        return Err(format!("Jira's create screen has no field {}; nothing sent", off.join(", ")));
    }
    let missing: Vec<String> = screen
        .iter()
        .filter(|f| f["required"].as_bool() == Some(true) && f["hasDefaultValue"].as_bool() != Some(true))
        .filter(|f| !sent.iter().any(|s| Some(s.as_str()) == f["fieldId"].as_str()))
        .map(|f| str_of(&f["name"]).or_else(|| str_of(&f["fieldId"])).unwrap_or_default())
        .collect();
    if !missing.is_empty() {
        return Err(format!("Jira requires {} for a new issue; create it in Jira. Nothing sent", missing.join(", ")));
    }
    Ok(())
}

/// The JSON of an assignment: the assignee field only (null: nobody).
fn assignee_body(name: Option<&str>) -> Value {
    serde_json::json!({ "fields": { "assignee": name.map(|n| serde_json::json!({ "name": n })) } })
}

/// The JSON of a new comment: its text and nothing else (no visibility restriction).
fn comment_body(wiki: &str) -> Value {
    serde_json::json!({ "body": wiki })
}

/// The JSON of a rank write: one issue, placed directly after (or before) another.
fn rank_body(key: &str, after: bool, reference: &str, field_id: u64) -> Value {
    let side = if after { "rankAfterIssue" } else { "rankBeforeIssue" };
    serde_json::json!({ "issues": [key], side: reference, "rankCustomFieldId": field_id })
}

/// The JSON of a title write: the summary and nothing else.
fn summary_body(summary: &str) -> Value {
    serde_json::json!({ "fields": { "summary": summary } })
}

/// What lazyissue loaded of an issue: the base for "changed in Jira since loading?".
#[derive(Clone, Debug, PartialEq)]
struct Loaded {
    updated: String,
    summary: String,
    /// The description as shown (markdown), to detect description edits.
    body: String,
    /// All Fix Versions and labels (names), as loaded.
    versions: Vec<String>,
    labels: Vec<String>,
    /// The rank value, to notice moves in the refresh.
    rank: Option<String>,
}

impl Loaded {
    fn of(it: &Item) -> Self {
        Loaded {
            updated: it.updated_at.clone(),
            summary: it.title.clone(),
            body: it.body.clone(),
            versions: it.versions.clone(),
            labels: it.labels.iter().map(|l| l.name.clone()).collect(),
            rank: it.rank.clone(),
        }
    }
}

/// The Fix Versions after setting the milestone to `to`: versions matching
/// `milestone_pattern` (all, without a pattern) are replaced, and so are their paired
/// versions (`companion`); `to` and its paired version are added; other versions stay.
/// `known`: the project's version names. A version that doesn't exist is an error:
/// lazyissue never creates versions.
pub fn versions_after(cfg: &JiraConfig, known: &[String], current: &[String], to: Option<&str>) -> Result<Vec<String>, String> {
    let pattern = cfg.fields.milestone_pattern.as_deref().and_then(|p| regex::Regex::new(p).ok());
    let is_milestone = |v: &str| pattern.as_ref().is_none_or(|r| r.is_match(v));
    let companion = |v: &str| -> Option<String> {
        let c = cfg.fields.companion.as_ref()?;
        let re = regex::Regex::new(&c.pattern).ok()?;
        re.is_match(v).then(|| re.replace(v, c.set.as_str()).into_owned())
    };
    if let Some(t) = to {
        if !is_milestone(t) {
            return Err(format!("{t} is not a milestone version (jira.fields.milestone_pattern)"));
        }
    }
    let removed: Vec<&String> = current.iter().filter(|v| is_milestone(v) && Some(v.as_str()) != to).collect();
    let gone: Vec<String> = removed.iter().filter_map(|v| companion(v)).collect();
    let mut out: Vec<String> = current.iter().filter(|v| !removed.contains(v) && !gone.contains(v)).cloned().collect();
    for v in to.map(String::from).into_iter().chain(to.and_then(companion)) {
        if !known.contains(&v) {
            return Err(format!("version {v} doesn't exist in Jira (lazyissue doesn't create versions)"));
        }
        if !out.contains(&v) {
            out.push(v);
        }
    }
    Ok(out)
}

/// The list fields lazyissue can write: Fix Versions (by name) and labels.
#[derive(Clone, Copy, PartialEq, Debug)]
enum ListField {
    Versions,
    Labels,
}

impl ListField {
    fn jira(self) -> &'static str {
        match self {
            ListField::Versions => "fixVersions",
            ListField::Labels => "labels",
        }
    }
    /// The name on the `[jira.writes] fields` allowlist.
    fn allowlist(self) -> &'static str {
        match self {
            ListField::Versions => "milestone",
            ListField::Labels => "labels",
        }
    }
    fn wrap(self, v: &str) -> Value {
        match self {
            ListField::Versions => serde_json::json!({ "name": v }),
            ListField::Labels => serde_json::json!(v),
        }
    }
    /// The names in an issue's `fields`.
    fn names(self, f: &Value) -> Vec<String> {
        let list = f[self.jira()].as_array().cloned().unwrap_or_default();
        match self {
            ListField::Versions => list.iter().filter_map(|v| str_of(&v["name"])).collect(),
            ListField::Labels => list.iter().filter_map(str_of).collect(),
        }
    }
}

/// `old` with `remove` taken out and `add` appended (each once, order kept).
fn list_after(old: &[String], add: &[String], remove: &[String]) -> Vec<String> {
    let mut out: Vec<String> = old.iter().filter(|v| !remove.contains(v)).cloned().collect();
    for a in add {
        if !out.contains(a) {
            out.push(a.clone());
        }
    }
    out
}

/// The JSON of a list write: Jira's `update` verbs add and remove single values, so
/// values others set meanwhile stay; never the whole field.
fn list_body(field: ListField, old: &[String], new: &[String]) -> Value {
    let mut ops: Vec<Value> =
        old.iter().filter(|v| !new.contains(v)).map(|v| serde_json::json!({ "remove": field.wrap(v) })).collect();
    ops.extend(new.iter().filter(|v| !old.contains(v)).map(|v| serde_json::json!({ "add": field.wrap(v) })));
    serde_json::json!({ "update": { field.jira(): ops } })
}

/// Sorted copy, to compare lists regardless of order.
fn sorted(v: &[String]) -> Vec<String> {
    let mut v = v.to_vec();
    v.sort();
    v
}

/// The scope search for one issue (`key = X AND (scope)`) must find exactly that issue.
fn in_scope(key: &str, search: &Value) -> Result<()> {
    let found = search["issues"].as_array().cloned().unwrap_or_default();
    if found.len() != 1 || found[0]["key"].as_str() != Some(key) {
        bail!("{key} is not inside the scope (jira.scope) anymore; nothing sent");
    }
    Ok(())
}

/// `updated` to the second: the search answers `…:25.000+0100`, `GET /issue` the same
/// moment as `…:25.110+0100`.
fn to_second(updated: &str) -> String {
    match (updated.find('.'), updated.rfind(['+', '-', 'Z'])) {
        (Some(dot), Some(tz)) if tz > dot => format!("{}{}", &updated[..dot], &updated[tz..]),
        _ => updated.to_string(),
    }
}

/// The issue as Jira has it now (`fields` of `GET /issue`) must have the title and
/// `updated` it had when it was loaded (or last written by lazyissue), to the second.
fn unchanged(key: &str, before: &Loaded, fields: &Value) -> Result<()> {
    let updated = str_of(&fields["updated"]).unwrap_or_default();
    if to_second(&updated) != to_second(&before.updated) || str_of(&fields["summary"]).unwrap_or_default() != before.summary {
        bail!("{key} was changed in Jira since it was loaded; nothing sent, reloading");
    }
    Ok(())
}

/// The local journal: every write, with old and new value, before it is sent.
pub fn journal_path() -> std::path::PathBuf {
    dirs::data_dir().unwrap_or_else(std::env::temp_dir).join(crate::cache::APP_DIR).join("jira-journal.jsonl")
}

fn journal(path: &std::path::Path, entry: Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let mut e = entry;
    e["unix_time"] = secs.into();
    writeln!(f, "{e}")?;
    f.sync_all()?;
    Ok(())
}

/// One Jira scope (a JQL query, optionally with a board) as a `Backend`.
pub struct Jira {
    client: Client,
    cfg: JiraConfig,
    /// Issues as last loaded (key → updated, summary, description).
    loaded: Mutex<HashMap<String, Loaded>>,
    /// People seen in the scope (assignees, reporters, the viewer): display name →
    /// login name; None when two people share a display name.
    people: Mutex<HashMap<String, Option<String>>>,
    /// What the scope's issues look like (types, components), for new issues.
    stats: Mutex<ScopeStats>,
    /// The viewer's login name (the reporter of new issues).
    me: Mutex<Option<String>>,
    /// Writes in this session (dry runs included).
    writes: AtomicUsize,
    journal: std::path::PathBuf,
    /// Metadata of the last full load, to map issues of an incremental refresh.
    meta: Mutex<Option<Meta>>,
}

/// The non-issue answers of a full load.
#[derive(Clone)]
struct Meta {
    viewer: String,
    board: Option<Value>,
    priorities: Value,
    versions: Vec<(String, Value)>,
}

/// Issue fields lazyissue loads.
fn issue_fields(cfg: &JiraConfig, rank: Option<u64>) -> String {
    let mut fields = ["summary", "status", "issuetype", "fixVersions", "labels", "assignee", "reporter", "priority", "updated", "created", "description", "components"].join(",");
    if let Some(size) = &cfg.fields.size {
        fields = format!("{fields},{size}");
    }
    if let Some(id) = rank {
        fields = format!("{fields},customfield_{id}");
    }
    fields
}

/// The board's rank field id (`ranking.rankCustomFieldId` of the board configuration).
fn board_rank_field(board: Option<&Value>) -> Option<u64> {
    board?["ranking"]["rankCustomFieldId"].as_u64()
}

/// JQL of an incremental refresh: the scope, changed in the last `minutes` minutes.
fn changed_jql(scope: &str, minutes: u32) -> String {
    format!("({scope}) AND updated >= -{minutes}m")
}

impl Jira {
    pub fn new(cfg: JiraConfig, token: String) -> Self {
        Self {
            client: Client::new(&cfg.url, token),
            cfg,
            loaded: Mutex::new(HashMap::new()),
            people: Mutex::new(HashMap::new()),
            stats: Mutex::new(ScopeStats::default()),
            me: Mutex::new(None),
            writes: AtomicUsize::new(0),
            // tests never write the user's journal
            journal: if cfg!(test) {
                std::env::temp_dir().join(format!("lazyissue-test-journal-{}.jsonl", std::process::id()))
            } else {
                journal_path()
            },
            meta: Mutex::new(None),
        }
    }

    /// The checks that need no network: writes enabled, allowlists, session limit.
    fn allowed(&self, key: &str, field: &str) -> Result<(), String> {
        let w = &self.cfg.writes;
        if !w.enabled {
            return Err(READ_ONLY.into());
        }
        if !w.fields.iter().any(|f| f == field) {
            return Err(format!("Jira: {field} is not on the write allowlist (jira.writes.fields)"));
        }
        // a new issue has no key yet: only the field allowlist applies
        if field != "create" && !w.issues.iter().any(|k| k == key || k == "*") {
            return Err(format!("Jira: {key} is not on the write allowlist (jira.writes.issues)"));
        }
        if self.writes.load(Ordering::SeqCst) >= w.session_limit {
            return Err(format!("Jira: write limit of this session reached ({}); restart lazyissue to continue", w.session_limit));
        }
        Ok(())
    }

    /// The board's rank field (`ranking.rankCustomFieldId`), from the last full load.
    fn rank_field(&self) -> Option<u64> {
        board_rank_field(self.meta.lock().unwrap().as_ref()?.board.as_ref())
    }

    /// Place one issue directly after (or before) another, through every guard.
    async fn write_rank(&self, key: &str, after_id: Option<&str>, before_id: Option<&str>) -> Result<()> {
        self.allowed(key, "rank").map_err(|e| anyhow!(e))?;
        let (after, reference) = match (after_id, before_id) {
            (Some(a), _) => (true, a),
            (None, Some(b)) => (false, b),
            (None, None) => bail!("{key}: no issue to place it next to; nothing sent"),
        };
        if !crate::config::is_issue_key(key) || !crate::config::is_issue_key(reference) || key == reference {
            bail!("not a valid rank change: {key} next to {reference}");
        }
        let Some(field) = self.rank_field() else { bail!("ranking needs [jira.board] (its rank field); nothing sent") };
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        let now = self.check_current(key, &before, Some(&format!("customfield_{field}"))).await?;
        let old_rank = now[format!("customfield_{field}")].clone();
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let place = if after { serde_json::json!({ "after": reference }) } else { serde_json::json!({ "before": reference }) };
        let request = serde_json::json!({ "method": "PUT", "path": "/rest/agile/1.0/issue/rank", "body": rank_body(key, after, reference, field) });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "rank",
                "old": old_rank, "new": place, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would rank {key} {} {reference} (not sent; see {})", if after { "after" } else { "before" }, self.journal.display());
        }
        if let Err(e) = self.client.put_rank(key, after, reference, field).await {
            let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
            return Err(e);
        }
        // Read back: the two issues in rank order.
        let v = self
            .client
            .get(
                "/rest/api/2/search",
                &[
                    ("jql", format!("key in ({key}, {reference}) ORDER BY cf[{field}] ASC")),
                    ("maxResults", "2".into()),
                    ("fields", "updated".into()),
                ],
            )
            .await?;
        let order: Vec<String> = v["issues"].as_array().into_iter().flatten().filter_map(|i| str_of(&i["key"])).collect();
        let want = if after { vec![reference.to_string(), key.to_string()] } else { vec![key.to_string(), reference.to_string()] };
        if order != want {
            let _ = journal(&self.journal, entry(&format!("sent, but Jira's order is {order:?}")));
            bail!("{key}: Jira shows a different order after the change; reloading");
        }
        let updated = v["issues"].as_array().into_iter().flatten().find(|i| i["key"] == key).and_then(|i| str_of(&i["fields"]["updated"])).unwrap_or_default();
        // Does ranking change `updated`? (It decides whether the refresh sees reorders.)
        let _ = journal(&self.journal, entry(&format!("verified (updated changed: {})", updated != before.updated)));
        self.loaded.lock().unwrap().insert(key.to_string(), Loaded { updated, ..before });
        Ok(())
    }

    /// Set the title of one issue, through every guard (see the module docs).
    /// Before a write: still inside the scope (search), and unchanged since loaded. The
    /// latter reads the issue itself: the search index can lag behind a write, so right
    /// after an own change the search may still report the old `updated`.
    /// Returns the issue's current fields (with `extra`, e.g. the rank field).
    async fn check_current(&self, key: &str, before: &Loaded, extra: Option<&str>) -> Result<Value> {
        let search = self
            .client
            .get(
                "/rest/api/2/search",
                &[("jql", format!("key = {key} AND ({})", self.cfg.scope)), ("maxResults", "2".into()), ("fields", "updated".into())],
            )
            .await?;
        in_scope(key, &search)?;
        let fields = match extra {
            Some(x) => format!("summary,updated,{x}"),
            None => "summary,updated".into(),
        };
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", fields)]).await?;
        unchanged(key, before, &v["fields"])?;
        Ok(v["fields"].clone())
    }

    /// A comment (typed as markdown, sent as wiki markup): allowlisted issue, inside the
    /// scope; a comment doesn't need the issue unchanged (others may have edited it).
    /// Read back by its id to verify.
    async fn write_comment(&self, key: &str, markdown: &str) -> Result<()> {
        self.allowed(key, "comments").map_err(|e| anyhow!(e))?;
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        let wiki = crate::wiki::to_wiki(markdown.trim());
        if wiki.trim().is_empty() {
            bail!("empty comment; nothing sent");
        }
        if wiki.chars().count() > 30_000 {
            bail!("comment too long for Jira ({} characters); nothing sent", wiki.chars().count());
        }
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        let search = self
            .client
            .get(
                "/rest/api/2/search",
                &[("jql", format!("key = {key} AND ({})", self.cfg.scope)), ("maxResults", "2".into()), ("fields", "updated".into())],
            )
            .await?;
        in_scope(key, &search)?;
        // as loaded? then the snapshot may follow the comment's own `updated` (otherwise
        // the next field write must notice the other change)
        let now = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "summary,updated".into())]).await?;
        let was_unchanged = unchanged(key, &before, &now["fields"]).is_ok();
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let request = serde_json::json!({ "method": "POST", "path": format!("/rest/api/2/issue/{key}/comment"), "body": comment_body(&wiki) });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "comment",
                "old": Value::Null, "new": wiki, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would comment on {key} (not sent; see {})", self.journal.display());
        }
        let id = match self.client.post_comment(key, &wiki).await {
            Ok(id) => id,
            Err(e) => {
                let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
                return Err(e);
            }
        };
        let back = self.client.get(&format!("/rest/api/2/issue/{key}/comment/{id}"), &[]).await?;
        if str_of(&back["body"]).unwrap_or_default() != wiki {
            let _ = journal(&self.journal, entry(&format!("sent as comment {id}, but Jira shows other text")));
            bail!("{key}: Jira shows the comment differently; reloading");
        }
        let _ = journal(&self.journal, entry(&format!("verified (comment {id})")));
        if was_unchanged {
            let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "updated".into())]).await?;
            let updated = str_of(&v["fields"]["updated"]).unwrap_or_default();
            self.loaded.lock().unwrap().insert(key.to_string(), Loaded { updated, ..before });
        }
        Ok(())
    }

    /// Everything before sending a new issue (read-only: the create screen is read):
    /// checks, type, component, versions, the fields to send.
    async fn prepare_create(&self, op: &RemoteOp) -> Result<NewIssue> {
        let RemoteOp::CreateIssue { repo_id: project, title, body, milestone_id, issue_type_id, label_ids, .. } = op else {
            bail!("not a create");
        };
        let summary = title.trim();
        if summary.is_empty() || summary.contains('\n') || summary.chars().count() > 255 {
            bail!("a title must be one line of 1 to 255 characters; nothing sent");
        }
        let meta = self.meta.lock().unwrap().clone();
        let Some(meta) = meta else { bail!("not loaded yet; nothing sent") };
        let Some((_, project_versions)) = meta.versions.iter().find(|(k, _)| k == project) else {
            bail!("project {project:?} isn't in the scope; nothing sent");
        };
        // issue type: the filter's (an id from the loaded types), checked like the rest
        let filter_type = issue_type_id.as_deref();
        let stats = self.stats.lock().unwrap().clone();
        let ((type_id, type_name), component) = create_kind(&self.cfg, &stats, filter_type).map_err(|e| anyhow!(e))?;
        // the milestone (a version id) with its paired version
        let versions = match milestone_id {
            None => vec![],
            Some(id) => {
                let name = project_versions.as_array().into_iter().flatten().find(|v| str_of(&v["id"]).as_deref() == Some(id)).and_then(|v| str_of(&v["name"]));
                let Some(name) = name else { bail!("unknown version id {id}; nothing sent") };
                versions_after(&self.cfg, &self.known_versions(), &[], Some(&name)).map_err(|e| anyhow!(e))?
            }
        };
        let wiki = crate::wiki::to_wiki(body);
        if wiki.chars().count() > 30000 {
            bail!("the description is too long for lazyissue (over 30000 characters); nothing sent");
        }
        let reporter = self.me.lock().unwrap().clone();
        let fields = create_fields(project, &type_id, summary, reporter.as_deref(), &wiki, component.as_deref(), &versions, label_ids);
        let screen = self
            .client
            .get(&format!("/rest/api/2/issue/createmeta/{project}/issuetypes/{type_id}"), &[("maxResults", "500".into())])
            .await?;
        check_create_screen(&screen, &fields).map_err(|e| anyhow!(e))?;
        Ok(NewIssue { project: project.clone(), summary: summary.to_string(), type_name, versions, fields })
    }

    /// Tests (live, read-only): the transition lazyissue would use to move `key` into
    /// `section` (Jira is only asked which transitions exist).
    #[cfg(test)]
    pub fn preview_transition(&self, key: &str, section: &str) -> Result<Option<(String, String)>> {
        let rt = tokio::runtime::Runtime::new()?;
        let ts = rt.block_on(self.client.get(&format!("/rest/api/2/issue/{key}/transitions"), &[]))?;
        let board = self.meta.lock().unwrap().as_ref().and_then(|m| m.board.clone());
        Ok(pick_transition(&ts, column_status_ids(board.as_ref(), section).as_deref(), section))
    }

    /// Tests (live, read-only): what a new issue with this title would be sent as.
    #[cfg(test)]
    pub fn preview_create(&self, op: &RemoteOp) -> Result<Value> {
        let rt = tokio::runtime::Runtime::new()?;
        rt.block_on(self.prepare_create(op)).map(|n| n.fields)
    }

    /// Create one issue (a `RemoteOp::CreateIssue`): only in a project of the scope, with
    /// a type and component its issues have, checked against Jira's create screen;
    /// journaled before sending; read back; then placed after `after_id` (rank).
    async fn write_create(&self, op: &RemoteOp) -> Result<Created> {
        let RemoteOp::CreateIssue { body, label_ids, after_id, section, .. } = op else {
            bail!("not a create");
        };
        self.allowed("", "create").map_err(|e| anyhow!(e))?;
        let NewIssue { project, summary, type_name, versions, fields } = self.prepare_create(op).await?;
        let summary = summary.as_str();
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let request = serde_json::json!({ "method": "POST", "path": "/rest/api/2/issue", "body": { "fields": fields } });
        let entry = |key: Option<&str>, state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "create",
                "old": null, "new": summary, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(None, if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would create a {type_name} in {project}: \"{summary}\" (not sent; see {})", self.journal.display());
        }
        let key = match self.client.post_issue(&fields).await {
            Ok(k) => k,
            Err(e) => {
                let _ = journal(&self.journal, entry(None, &format!("failed: {e:#}")));
                return Err(e);
            }
        };
        let _ = journal(&self.journal, entry(Some(&key), "created"));
        // read back: the title, and whether it is inside the scope
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "summary,updated".into())]).await?;
        if str_of(&v["fields"]["summary"]).as_deref() != Some(summary) {
            let _ = journal(&self.journal, entry(Some(&key), "created, but Jira shows another title"));
            bail!("{key} was created, but Jira shows another title; reloading");
        }
        let search = self
            .client
            .get("/rest/api/2/search", &[("jql", format!("key = {key} AND ({})", self.cfg.scope)), ("maxResults", "2".into()), ("fields", "updated".into())])
            .await?;
        if in_scope(&key, &search).is_err() {
            let _ = journal(&self.journal, entry(Some(&key), "created, but outside the scope"));
            bail!("{key} was created, but it isn't inside the scope, so lazyissue won't show it; check [jira.create]");
        }
        let _ = journal(&self.journal, entry(Some(&key), "verified"));
        let updated = str_of(&v["fields"]["updated"]).unwrap_or_default();
        let labels: Vec<String> = label_ids.clone();
        self.loaded.lock().unwrap().insert(
            key.clone(),
            Loaded { updated, summary: summary.to_string(), body: body.trim().to_string(), versions, labels, rank: None },
        );
        // place it below the issue it was created after (a rank write with its guards)
        if let Some(after) = after_id.as_deref().filter(|a| crate::config::is_issue_key(a)) {
            if self.allowed(&key, "rank").is_ok() && self.rank_field().is_some() {
                self.write_rank(&key, Some(after), None).await.with_context(|| format!("{key} was created, but placing it failed"))?;
            }
        }
        // into the section it was created in (a transition with its guards)
        if let Some(section) = section.as_deref().filter(|s| !s.is_empty()) {
            if self.allowed(&key, "status").is_ok() {
                self.write_transition(&key, section).await.with_context(|| format!("{key} was created, but moving it to {section} failed"))?;
            }
        }
        // the issue as Jira has it now (status, rank, …), mapped like a load
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", issue_fields(&self.cfg, self.rank_field()))]).await?;
        let meta = self.meta.lock().unwrap().clone();
        let item = meta.and_then(|m| build_project(&self.cfg, &m.inputs(std::slice::from_ref(&v))).items.into_iter().next());
        if let Some(it) = &item {
            self.loaded.lock().unwrap().insert(key.clone(), Loaded::of(it));
        }
        let number = key.rsplit_once('-').and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
        Ok(Created { item_id: key.clone(), content_id: key.clone(), number, url: format!("{}/browse/{key}", self.cfg.url), key: Some(key), item })
    }

    /// Move one issue into a section (board column or status) with one workflow
    /// transition, through every guard. Jira decides which transitions exist.
    async fn write_transition(&self, key: &str, section: &str) -> Result<()> {
        self.allowed(key, "status").map_err(|e| anyhow!(e))?;
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        if section == OFF_BOARD {
            bail!("{key}: \"{section}\" isn't a status to move to; nothing sent");
        }
        let board = self.meta.lock().unwrap().as_ref().and_then(|m| m.board.clone());
        let ids = column_status_ids(board.as_ref(), section);
        if board.is_some() && ids.is_none() {
            bail!("{key}: the board has no column \"{section}\"; nothing sent");
        }
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        let now = self.check_current(key, &before, Some("status")).await?;
        let (cur_id, cur_name) = (str_of(&now["status"]["id"]).unwrap_or_default(), str_of(&now["status"]["name"]).unwrap_or_default());
        if in_section(ids.as_deref(), section, &cur_id, &cur_name) {
            return Ok(()); // already there
        }
        let transitions = self.client.get(&format!("/rest/api/2/issue/{key}/transitions"), &[("expand", "transitions.fields".into())]).await?;
        let Some((tid, to)) = pick_transition(&transitions, ids.as_deref(), section) else {
            bail!("{key}: Jira has no direct way from {cur_name} to {section}; nothing sent");
        };
        // a screen with required fields (e.g. a resolution): not filled in by lazyissue
        let required = required_fields(&transitions, &tid);
        if !required.is_empty() {
            bail!("{key}: moving to {section} needs {} in Jira, which lazyissue can't fill in yet; nothing sent", required.join(", "));
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let request = serde_json::json!({ "method": "POST", "path": format!("/rest/api/2/issue/{key}/transitions"), "body": { "transition": { "id": tid } } });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "status",
                "old": cur_name, "new": to, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would move {key} from {cur_name} to {to} (not sent; see {})", self.journal.display());
        }
        if let Err(e) = self.client.post_transition(key, &tid).await {
            let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
            return Err(e);
        }
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "status,updated".into())]).await?;
        let st = &v["fields"]["status"];
        if !in_section(ids.as_deref(), section, st["id"].as_str().unwrap_or(""), st["name"].as_str().unwrap_or("")) {
            let _ = journal(&self.journal, entry(&format!("sent, but Jira shows {:?}", str_of(&st["name"]))));
            bail!("{key}: Jira shows another status after the change; reloading");
        }
        let _ = journal(&self.journal, entry("verified"));
        let updated = str_of(&v["fields"]["updated"]).unwrap_or_default();
        self.loaded.lock().unwrap().insert(key.to_string(), Loaded { updated, ..before });
        Ok(())
    }

    /// Assign one issue (to a person seen in the scope, by display name) or unassign it.
    /// Same guards as the title; reads the assignee back to verify.
    async fn write_assignee(&self, key: &str, to: Option<&str>) -> Result<()> {
        self.allowed(key, "assignee").map_err(|e| anyhow!(e))?;
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        let name = match to {
            None => None,
            Some(display) => match self.people.lock().unwrap().get(display) {
                Some(Some(n)) => Some(n.clone()),
                Some(None) => bail!("two people are called \"{display}\" in Jira; assign in Jira instead. Nothing sent"),
                None => bail!("\"{display}\" isn't known from this scope; nothing sent"),
            },
        };
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        let now = self.check_current(key, &before, Some("assignee")).await?;
        let old = str_of(&now["assignee"]["displayName"]);
        if old.as_deref() == to {
            return Ok(()); // nothing to change
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let body = assignee_body(name.as_deref());
        let request = serde_json::json!({ "method": "PUT", "path": format!("/rest/api/2/issue/{key}"), "body": body });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "assignee",
                "old": old, "new": to, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would assign {key} to {} (not sent; see {})", to.unwrap_or("nobody"), self.journal.display());
        }
        if let Err(e) = self.client.put_issue(key, &body).await {
            let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
            return Err(e);
        }
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "assignee,updated".into())]).await?;
        let got = str_of(&v["fields"]["assignee"]["name"]);
        if got != name {
            let _ = journal(&self.journal, entry(&format!("sent, but Jira shows {got:?}")));
            bail!("{key}: Jira shows another assignee after the change; reloading");
        }
        let _ = journal(&self.journal, entry("verified"));
        let updated = str_of(&v["fields"]["updated"]).unwrap_or_default();
        self.loaded.lock().unwrap().insert(key.to_string(), Loaded { updated, ..before });
        Ok(())
    }

    async fn write_title(&self, key: &str, title: &str, body: &str) -> Result<()> {
        self.allowed(key, "title").map_err(|e| anyhow!(e))?;
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        if body != before.body {
            bail!("Jira: description changes are not enabled; nothing sent");
        }
        if title == before.summary {
            return Ok(()); // nothing changed
        }
        // Still inside the scope, and unchanged in Jira since it was loaded?
        self.check_current(key, &before, None).await?;
        // Counted before sending: a failed or dry-run write uses up the limit, too.
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let request = serde_json::json!({ "method": "PUT", "path": format!("/rest/api/2/issue/{key}"), "body": summary_body(title) });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": "summary",
                "old": before.summary, "new": title, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would set the title of {key} (not sent; see {})", self.journal.display());
        }
        if let Err(e) = self.client.put_summary(key, title).await {
            let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
            return Err(e);
        }
        // Read it back.
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", "summary,updated".into())]).await?;
        let got = str_of(&v["fields"]["summary"]).unwrap_or_default();
        if got != title {
            let _ = journal(&self.journal, entry(&format!("sent, but Jira shows \"{got}\"")));
            bail!("{key}: Jira shows a different title after the change; reloading");
        }
        let _ = journal(&self.journal, entry("verified"));
        self.loaded.lock().unwrap().insert(
            key.to_string(),
            Loaded { updated: str_of(&v["fields"]["updated"]).unwrap_or_default(), summary: got, ..before },
        );
        Ok(())
    }

    /// Tests: (people known, ambiguous display names, the viewer is known).
    #[cfg(test)]
    pub fn people_summary(&self, viewer: &str) -> (usize, usize, bool) {
        let p = self.people.lock().unwrap();
        (p.len(), p.values().filter(|v| v.is_none()).count(), matches!(p.get(viewer), Some(Some(_))))
    }

    /// Tests: pretend a load found these versions (and no board).
    #[cfg(test)]
    pub fn with_versions(self, names: &[&str]) -> Self {
        let list: Vec<Value> = names.iter().enumerate().map(|(i, n)| serde_json::json!({ "id": i.to_string(), "name": n })).collect();
        *self.meta.lock().unwrap() =
            Some(Meta { viewer: String::new(), board: None, priorities: Value::Null, versions: vec![("PROJ".into(), Value::Array(list))] });
        self
    }

    /// The project's version names (from the last full load).
    fn known_versions(&self) -> Vec<String> {
        let meta = self.meta.lock().unwrap();
        let Some(m) = meta.as_ref() else { return vec![] };
        m.versions.iter().flat_map(|(_, a)| a.as_array().cloned().unwrap_or_default()).filter_map(|v| str_of(&v["name"])).collect()
    }

    /// Fix Versions or labels of one issue: same guards as the title; sends only the
    /// values to add and remove; reads the field back to verify.
    async fn write_list(&self, key: &str, field: ListField, add: &[String], remove: &[String]) -> Result<()> {
        self.allowed(key, field.allowlist()).map_err(|e| anyhow!(e))?;
        if !crate::config::is_issue_key(key) {
            bail!("not an issue key: {key}");
        }
        match field {
            ListField::Versions => {
                let known = self.known_versions();
                if let Some(v) = add.iter().find(|v| !known.contains(v)) {
                    bail!("version {v} doesn't exist in Jira (lazyissue doesn't create versions); nothing sent");
                }
            }
            ListField::Labels => {
                if let Some(l) = add.iter().find(|l| l.is_empty() || l.chars().any(char::is_whitespace)) {
                    bail!("\"{l}\" is not a Jira label (no spaces); nothing sent");
                }
            }
        }
        let before = self.loaded.lock().unwrap().get(key).cloned();
        let Some(before) = before else { bail!("{key} was not loaded in this session: reload first") };
        let old = match field {
            ListField::Versions => before.versions.clone(),
            ListField::Labels => before.labels.clone(),
        };
        let new = list_after(&old, add, remove);
        if sorted(&new) == sorted(&old) {
            return Ok(()); // nothing changed
        }
        self.check_current(key, &before, None).await?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        let dry = self.cfg.writes.dry_run;
        let body = list_body(field, &old, &new);
        let request = serde_json::json!({ "method": "PUT", "path": format!("/rest/api/2/issue/{key}"), "body": body });
        let entry = |state: &str| {
            serde_json::json!({
                "host": self.host(), "key": key, "field": field.jira(),
                "old": old, "new": new, "state": state, "request": request,
            })
        };
        journal(&self.journal, entry(if dry { "dry run (not sent)" } else { "sending" }))
            .with_context(|| format!("can't write the journal {}; nothing sent", self.journal.display()))?;
        if dry {
            bail!("Dry run: would set {} of {key} to {} (not sent; see {})", field.jira(), new.join(", "), self.journal.display());
        }
        if let Err(e) = self.client.put_issue(key, &body).await {
            let _ = journal(&self.journal, entry(&format!("failed: {e:#}")));
            return Err(e);
        }
        let v = self.client.get(&format!("/rest/api/2/issue/{key}"), &[("fields", format!("{},updated", field.jira()))]).await?;
        let got = field.names(&v["fields"]);
        if sorted(&got) != sorted(&new) {
            let _ = journal(&self.journal, entry(&format!("sent, but Jira shows {got:?}")));
            bail!("{key}: Jira shows different {} after the change; reloading", field.jira());
        }
        let _ = journal(&self.journal, entry("verified"));
        let updated = str_of(&v["fields"]["updated"]).unwrap_or_default();
        let after = match field {
            ListField::Versions => Loaded { updated, versions: got, ..before },
            ListField::Labels => Loaded { updated, labels: got, ..before },
        };
        self.loaded.lock().unwrap().insert(key.to_string(), after);
        Ok(())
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
        let rank = board_rank_field(board.as_ref());
        let order = match rank {
            Some(id) => format!("cf[{id}]"),
            None => "Rank".into(),
        };
        let jql = format!("({}) ORDER BY {order} ASC", self.cfg.scope);
        let fields = issue_fields(&self.cfg, rank);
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
        let meta = Meta { viewer: myself["displayName"].as_str().unwrap_or("me").to_string(), board, priorities, versions };
        *self.stats.lock().unwrap() = ScopeStats::of(&issues);
        *self.me.lock().unwrap() = str_of(&myself["name"]);
        {
            let mut people = self.people.lock().unwrap();
            people.clear();
            learn_people(&mut people, issues.iter().flat_map(|i| [&i["fields"]["assignee"], &i["fields"]["reporter"]]).chain([&myself]));
        }
        let p = build_project(&self.cfg, &meta.inputs(&issues));
        self.remember(&p);
        *self.meta.lock().unwrap() = Some(meta);
        Ok(p)
    }

    /// Incremental refresh (read-only): changed issues, and optionally all keys in scope.
    async fn poll_changes(&self, minutes: u32, keys: bool) -> Result<Option<Delta>> {
        let Some(meta) = self.meta.lock().unwrap().clone() else { return Ok(None) };
        let c = &self.client;
        let page = c
            .get(
                "/rest/api/2/search",
                &[
                    ("jql", changed_jql(&self.cfg.scope, minutes)),
                    ("maxResults", "100".into()),
                    ("fields", issue_fields(&self.cfg, board_rank_field(meta.board.as_ref()))),
                ],
            )
            .await?;
        let issues = page["issues"].as_array().cloned().unwrap_or_default();
        let mut delta = Delta { too_many: page["total"].as_u64().unwrap_or(0) as usize > issues.len(), ..Default::default() };
        learn_people(&mut self.people.lock().unwrap(), issues.iter().flat_map(|i| [&i["fields"]["assignee"], &i["fields"]["reporter"]]));
        delta.changed = build_project(&self.cfg, &meta.inputs(&issues)).items;
        // A move (own or by others) can change other issues' rank values, too: then fetch
        // all of them, so the list can be sorted exactly.
        let rank_field = board_rank_field(meta.board.as_ref());
        let moved = rank_field.is_some() && {
            let l = self.loaded.lock().unwrap();
            delta.changed.iter().any(|it| l.get(&it.id).is_some_and(|b| b.rank != it.rank))
        };
        if keys || moved {
            let fields = match rank_field {
                Some(id) => format!("customfield_{id}"),
                None => "updated".into(),
            };
            let jql = format!("({})", self.cfg.scope);
            let mut all: Vec<(String, Option<String>)> = Vec::new();
            loop {
                let page = c
                    .get(
                        "/rest/api/2/search",
                        &[("jql", jql.clone()), ("startAt", all.len().to_string()), ("maxResults", "1000".into()), ("fields", fields.clone())],
                    )
                    .await?;
                let got: Vec<(String, Option<String>)> = page["issues"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|i| Some((str_of(&i["key"])?, str_of(&i["fields"][&fields]))))
                    .collect();
                let total = page["total"].as_u64().unwrap_or(0) as usize;
                let n = got.len();
                all.extend(got);
                if n == 0 || all.len() >= total {
                    break;
                }
            }
            if rank_field.is_some() {
                delta.ranks = Some(all.iter().filter_map(|(k, r)| Some((k.clone(), r.clone()?))).collect());
            }
            delta.keys = Some(all.into_iter().map(|(k, _)| k).collect());
        }
        Ok(Some(delta))
    }

    /// Remember what was loaded: writes compare against it.
    fn remember(&self, p: &Project) {
        let mut l = self.loaded.lock().unwrap();
        l.clear();
        for it in &p.items {
            l.insert(it.id.clone(), Loaded::of(it));
        }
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
        Some(if self.cfg.writes.enabled { LIMITED } else { READ_ONLY })
    }
    fn check_write(&self, content_id: &str, field: &str) -> Result<(), String> {
        self.allowed(content_id, field)
    }
    fn writes_per_minute(&self) -> Option<usize> {
        self.cfg.writes.enabled.then_some(self.cfg.writes.per_minute)
    }
    fn poll(&self, minutes: u32, keys: bool) -> BoxFut<'_, Option<Delta>> {
        Box::pin(self.poll_changes(minutes, keys))
    }
    fn merged(&self, items: &[Item]) {
        let mut l = self.loaded.lock().unwrap();
        for it in items {
            l.insert(it.id.clone(), Loaded::of(it));
        }
    }
    fn versions_after(&self, _content_id: &str, current: &[String], to: Option<&str>) -> Result<Option<Vec<String>>, String> {
        versions_after(&self.cfg, &self.known_versions(), current, to).map(Some)
    }
    fn write_mode(&self) -> Option<String> {
        let w = &self.cfg.writes;
        w.enabled.then(|| format!("{} · {}", w.fields.join(", "), if w.dry_run { "dry run" } else { "LIVE" }))
    }
    fn load(&self) -> BoxFut<'_, Project> {
        Box::pin(self.load_project())
    }
    fn comments<'a>(&'a self, content_id: &'a str) -> BoxFut<'a, Vec<Comment>> {
        Box::pin(self.load_comments(content_id))
    }
    fn create_issue<'a>(&'a self, op: &'a RemoteOp) -> BoxFut<'a, Created> {
        Box::pin(async move {
            let r = self.write_create(op).await;
            if let Err(e) = &r {
                if !e.to_string().starts_with("Dry run") {
                    let _ = journal(&self.journal, serde_json::json!({ "host": self.host(), "key": null, "field": "create", "state": format!("not done: {e:#}") }));
                }
            }
            r
        })
    }
    fn create_milestone<'a>(&'a self, _r: &'a str, _t: &'a str, _d: Option<&'a str>) -> BoxFut<'a, Milestone> {
        Box::pin(async { Err(anyhow!(READ_ONLY)) })
    }
    fn execute<'a>(&'a self, op: &'a RemoteOp) -> BoxFut<'a, ()> {
        Box::pin(async move {
            let r = self.execute_inner(op).await;
            // every write that didn't happen is in the journal, with its reason (a
            // refusal before sending has no entry of its own; a dry run has one)
            if let Err(e) = &r {
                let msg = format!("{e:#}");
                if !msg.starts_with("Dry run") {
                    let key = match op {
                        RemoteOp::UpdateText { content_id, .. }
                        | RemoteOp::SetVersions { content_id, .. }
                        | RemoteOp::AddLabels { content_id, .. }
                        | RemoteOp::RemoveLabels { content_id, .. }
                        | RemoteOp::AddComment { content_id, .. }
                        | RemoteOp::SetAssignee { content_id, .. }
                        | RemoteOp::Transition { content_id, .. } => content_id.clone(),
                        RemoteOp::Move { item_id, .. } => item_id.clone(),
                        _ => String::new(),
                    };
                    let op_json = serde_json::to_value(op).unwrap_or_default();
                    let _ = journal(&self.journal, serde_json::json!({ "host": self.host(), "key": key, "field": "-", "state": format!("not done: {msg}"), "op": op_json }));
                }
            }
            r
        })
    }
}

impl Jira {
    async fn execute_inner(&self, op: &RemoteOp) -> Result<()> {
        {
            match op {
                RemoteOp::UpdateText { content_id, title, body, .. } => self.write_title(content_id, title, body).await,
                RemoteOp::Move { item_id, after_id, before_id, .. } => self.write_rank(item_id, after_id.as_deref(), before_id.as_deref()).await,
                RemoteOp::SetVersions { content_id, add, remove } => self.write_list(content_id, ListField::Versions, add, remove).await,
                RemoteOp::AddLabels { content_id, label_ids } => self.write_list(content_id, ListField::Labels, label_ids, &[]).await,
                RemoteOp::RemoveLabels { content_id, label_ids } => self.write_list(content_id, ListField::Labels, &[], label_ids).await,
                RemoteOp::AddComment { content_id, body } => self.write_comment(content_id, body).await,
                RemoteOp::SetAssignee { content_id, to } => self.write_assignee(content_id, to.as_deref()).await,
                RemoteOp::Transition { content_id, to } => self.write_transition(content_id, to).await,
                _ => Err(anyhow!(LIMITED)),
            }
        }
    }
}

/// Stable 64-bit FNV-1a hash (std's hasher may change between Rust versions).
fn fnv1a(s: &str) -> u64 {
    s.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3))
}

impl Meta {
    fn inputs<'a>(&'a self, issues: &'a [Value]) -> Inputs<'a> {
        Inputs { viewer: self.viewer.clone(), board: self.board.as_ref(), priorities: &self.priorities, issues, versions: &self.versions }
    }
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

/// Turn Jira's answers into the lazyissue model. Pure: no network, so it is tested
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
            for c in &cols {
                let name = str_of(&c["name"]).unwrap_or_default();
                let ids: Vec<String> = c["statuses"].as_array().into_iter().flatten().filter_map(|s| str_of(&s["id"])).collect();
                let role = bc.columns.get(&name).copied().unwrap_or_else(|| {
                    let cats: Vec<&String> = ids.iter().filter_map(|id| category.get(id)).collect();
                    if !cats.is_empty() && cats.iter().all(|c| *c == "done") { Role::Closed } else { Role::Active }
                });
                for id in ids {
                    column_of.insert(id, name.clone());
                }
                columns.push(Column { name, role });
            }
            for name in bc.columns.keys() {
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
                columns.push(Column { name, role: category_role(&cat) });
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
            rank: board_rank_field(inp.board).and_then(|id| str_of(&f[format!("customfield_{id}")])),
        });
    }
    if off_board && uses_off_board {
        columns.push(Column { name: OFF_BOARD.into(), role: off_role });
    }
    let order: &[String] = cfg.board.as_ref().map_or(&[], |b| b.section_order.as_slice());
    for name in order {
        if !columns.iter().any(|c| &c.name == name) {
            warnings.push(format!("Config: section_order names column \"{name}\", which the board doesn't have"));
        }
    }
    let board_order: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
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
        board_order,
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
            writes: Default::default(),
        }
    }

    /// Required transition fields without a default block a move; optional ones and
    /// ones with a default don't.
    #[test]
    fn transition_required_fields() {
        let ts = json!({ "transitions": [
            { "id": "31", "to": { "id": "3", "name": "Closed" }, "fields": {
                "resolution": { "required": true, "name": "Resolution" },
                "comment": { "required": false, "name": "Comment" },
                "assignee": { "required": true, "hasDefaultValue": true, "name": "Assignee" },
            } },
            { "id": "21", "to": { "id": "2", "name": "Doing" }, "fields": {} },
        ] });
        assert_eq!(required_fields(&ts, "31"), ["Resolution"]);
        assert!(required_fields(&ts, "21").is_empty());
        assert!(required_fields(&ts, "99").is_empty());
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
        let c = cfg(
            Some(JiraBoard { id: 100, off_board: None, columns: roles, section_order: vec![] }),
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

        let cols: Vec<(&str, Role)> = p.columns.iter().map(|c| (c.name.as_str(), c.role)).collect();
        // sorted by role, closest to done first
        assert_eq!(
            cols,
            vec![
                ("Doing", Role::Active),
                ("Ideas", Role::Active),
                ("Testing", Role::Done),
                ("On hold", Role::Muted),
                ("Shipped", Role::Closed),
                (OFF_BOARD, Role::Closed),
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

    fn writes_cfg(enabled: bool) -> JiraConfig {
        let mut c = cfg(None, None);
        c.writes = crate::config::JiraWrites {
            enabled,
            issues: vec!["PROJ-2".into()],
            fields: vec!["title".into()],
            session_limit: 2,
            ..Default::default()
        };
        c
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Runtime::new().unwrap()
    }

    /// Off by default; enabled: only allowlisted issues and fields, up to the session limit.
    #[test]
    fn write_allowlists_and_limit() {
        let off = Jira::new(writes_cfg(false), "t".into());
        assert_eq!(off.read_only(), Some(READ_ONLY));
        assert_eq!(off.check_write("PROJ-2", "title"), Err(READ_ONLY.to_string()));
        assert_eq!(off.write_mode(), None);
        let j = Jira::new(writes_cfg(true), "t".into());
        assert_eq!(j.read_only(), Some(LIMITED), "everything else stays refused");
        assert_eq!(j.write_mode().as_deref(), Some("title · dry run"));
        assert!(j.check_write("PROJ-2", "title").is_ok());
        assert!(j.check_write("PROJ-3", "title").unwrap_err().contains("allowlist"));
        assert!(j.check_write("PROJ-2", "labels").unwrap_err().contains("allowlist"));
        j.writes.store(2, Ordering::SeqCst);
        assert!(j.check_write("PROJ-2", "title").unwrap_err().contains("limit"));
        // "*": every issue (of the scope: checked before each write), still per field
        let mut c = writes_cfg(true);
        c.writes.issues = vec!["*".into()];
        let all = Jira::new(c, "t".into());
        assert!(all.check_write("PROJ-3", "title").is_ok());
        assert!(all.check_write("PROJ-3", "rank").unwrap_err().contains("allowlist"));
    }

    /// Refusals that happen before anything is sent (no network in these cases).
    #[test]
    fn write_refusals_before_sending() {
        let j = Jira::new(writes_cfg(true), "t".into());
        let text = |key: &str, title: &str, body: &str| RemoteOp::UpdateText {
            content_id: key.into(),
            is_pr: false,
            title: title.into(),
            body: body.into(),
        };
        let err = |op: RemoteOp| rt().block_on(j.execute(&op)).map_err(|e| e.to_string());
        // other ops: never (closing is a status transition)
        let close = RemoteOp::SetClosed { content_id: "PROJ-2".into(), is_pr: false, closed: true, not_planned: false };
        assert_eq!(err(close).unwrap_err(), LIMITED);
        // comments: not on this field allowlist
        let comment = RemoteOp::AddComment { content_id: "PROJ-2".into(), body: "x".into() };
        assert!(err(comment).unwrap_err().contains("comments is not on the write allowlist"));
        // rank: not on the field allowlist (this config allows the title only)
        let mv = RemoteOp::Move { project_id: "p".into(), item_id: "PROJ-2".into(), after_id: Some("PROJ-1".into()), before_id: None };
        assert!(err(mv).unwrap_err().contains("rank is not on the write allowlist"));
        // not on the allowlist
        assert!(err(text("PROJ-3", "New", "")).unwrap_err().contains("allowlist"));
        // not loaded in this session
        assert!(err(text("PROJ-2", "New", "")).unwrap_err().contains("not loaded"));
        let mut p = Project::default();
        let mut it = Item::default();
        it.id = "PROJ-2".into();
        it.title = "Old".into();
        it.body = "The *description*".into();
        it.updated_at = "2026-01-02T10:00:00.000+0100".into();
        p.items.push(it);
        j.remember(&p);
        // a changed description is never sent
        assert!(err(text("PROJ-2", "New", "Other")).unwrap_err().contains("description"));
        // same title: nothing to do
        assert!(err(text("PROJ-2", "Old", "The *description*")).is_ok());
        assert_eq!(j.writes.load(Ordering::SeqCst), 0, "refusals don't count");
    }

    /// Setting the milestone replaces only versions matching the pattern, and their
    /// paired versions; other versions stay. Two made-up schemes per project.
    #[test]
    fn versions_after_with_pattern_and_companion() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        // project 1: releases "2026.REL07.1", paired "R26.07"
        let mut c = cfg(None, Some(r"^\d{4}\.REL\d{2}\.\d+$"));
        c.fields.companion = Some(Companion { pattern: r"^\d{2}(\d{2})\.REL(\d{2})\.\d+$".into(), set: "R$1.$2".into() });
        let known = s(&["2026.REL07.1", "2026.REL08.1", "R26.07", "R26.08", "Legacy"]);
        let after = |cur: &[&str], to: Option<&str>| versions_after(&c, &known, &s(cur), to);
        assert_eq!(after(&["2026.REL07.1", "R26.07", "Legacy"], Some("2026.REL08.1")).unwrap(), s(&["Legacy", "2026.REL08.1", "R26.08"]));
        assert_eq!(after(&[], Some("2026.REL07.1")).unwrap(), s(&["2026.REL07.1", "R26.07"]));
        assert_eq!(after(&["2026.REL07.1", "R26.07", "Legacy"], None).unwrap(), s(&["Legacy"]));
        // a paired version set by hand without its release stays
        assert_eq!(after(&["R26.08"], Some("2026.REL07.1")).unwrap(), s(&["R26.08", "2026.REL07.1", "R26.07"]));
        // same milestone: unchanged
        assert_eq!(after(&["2026.REL07.1", "R26.07"], Some("2026.REL07.1")).unwrap(), s(&["2026.REL07.1", "R26.07"]));
        assert!(after(&[], Some("2026.REL09.1")).unwrap_err().contains("doesn't exist"));
        assert!(after(&[], Some("Legacy")).unwrap_err().contains("not a milestone version"));
        // paired version missing in Jira: refused, nothing half-done
        let few = s(&["2026.REL07.1"]);
        assert!(versions_after(&c, &few, &[], Some("2026.REL07.1")).unwrap_err().contains("R26.07"));
        // project 2: no pattern, no companion: every version is a milestone
        let mut c2 = cfg(None, None);
        c2.fields.companion = None;
        let known2 = s(&["v1", "v2"]);
        assert_eq!(versions_after(&c2, &known2, &s(&["v1", "v2"]), Some("v2")).unwrap(), s(&["v2"]));
    }

    /// List writes send only add/remove verbs; refusals happen before anything is sent.
    #[test]
    fn list_body_and_refusals() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            list_body(ListField::Versions, &s(&["A", "B"]), &s(&["B", "C"])).to_string(),
            r#"{"update":{"fixVersions":[{"remove":{"name":"A"}},{"add":{"name":"C"}}]}}"#
        );
        assert_eq!(list_body(ListField::Labels, &s(&["x"]), &s(&["x", "y"])).to_string(), r#"{"update":{"labels":[{"add":"y"}]}}"#);
        assert_eq!(list_after(&s(&["a", "b"]), &s(&["c", "a"]), &s(&["b"])), s(&["a", "c"]));
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["milestone".into(), "labels".into()];
        let j = Jira::new(c, "t".into()).with_versions(&["v1"]);
        let err = |op: RemoteOp| rt().block_on(j.execute(&op)).unwrap_err().to_string();
        let ver = |key: &str, add: &[&str]| RemoteOp::SetVersions { content_id: key.into(), add: s(add), remove: vec![] };
        let lab = |key: &str, add: &[&str]| RemoteOp::AddLabels { content_id: key.into(), label_ids: s(add) };
        assert!(err(ver("PROJ-3", &["v1"])).contains("allowlist"));
        assert!(err(ver("PROJ-2", &["v9"])).contains("doesn't exist"));
        assert!(err(lab("PROJ-2", &["two words"])).contains("not a Jira label"));
        assert!(err(lab("PROJ-2", &["ok"])).contains("not loaded"));
        assert!(err(ver("PROJ-2", &["v1"])).contains("not loaded"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// New issues get the kind of type and component the scope's issues have; two
    /// made-up projects with different names.
    #[test]
    fn create_kind_follows_the_scope() {
        let issue = |tid: &str, ty: &str, comps: &[&str]| {
            json!({ "fields": { "issuetype": { "id": tid, "name": ty }, "components": comps.iter().map(|c| json!({ "name": c })).collect::<Vec<_>>() } })
        };
        // project 1: mostly Tasks, every issue has a component
        let s1 = ScopeStats::of(&[issue("3", "Task", &["Frontend"]), issue("3", "Task", &["Frontend"]), issue("1", "Bug", &["Backend"])]);
        // project 2: Stories and Defects, some without component
        let s2 = ScopeStats::of(&[issue("20", "Story", &[]), issue("21", "Defect", &["Core"]), issue("21", "Defect", &[])]);
        let mut c = cfg(None, None);
        assert_eq!(create_kind(&c, &s1, None).unwrap(), (("3".into(), "Task".into()), Some("Frontend".into())));
        assert_eq!(create_kind(&c, &s2, None).unwrap(), (("21".into(), "Defect".into()), None), "no component when not every issue has one");
        assert_eq!(create_kind(&c, &s1, Some("1")).unwrap().0, ("1".into(), "Bug".into()), "the filter's type (by id)");
        c.create.issue_type = Some("Story".into());
        c.create.component = Some("Core".into());
        assert_eq!(create_kind(&c, &s2, None).unwrap(), (("20".into(), "Story".into()), Some("Core".into())));
        assert!(create_kind(&c, &s1, None).unwrap_err().contains("Story"), "a type the scope doesn't have");
        c.create.issue_type = None;
        assert!(create_kind(&c, &s1, None).unwrap_err().contains("Core"), "a component the scope doesn't have");
        assert!(create_kind(&cfg(None, None), &ScopeStats::default(), None).is_err());
    }

    /// The create request holds only the given fields; the create screen decides what
    /// may be sent and what is missing.
    #[test]
    fn create_fields_and_screen() {
        let f = create_fields("PROJ", "3", "New thing", Some("jdoe"), "", Some("Frontend"), &["R1".into()], &[]);
        assert_eq!(
            f.to_string(),
            r#"{"components":[{"name":"Frontend"}],"fixVersions":[{"name":"R1"}],"issuetype":{"id":"3"},"project":{"key":"PROJ"},"reporter":{"name":"jdoe"},"summary":"New thing"}"#
        );
        let field = |id: &str, required: bool, default: bool| json!({ "fieldId": id, "name": id.to_uppercase(), "required": required, "hasDefaultValue": default });
        let base = ["project", "issuetype", "summary", "reporter", "components", "fixVersions"].map(|id| field(id, ["project", "issuetype", "summary"].contains(&id), false));
        let screen = |extra: Vec<Value>| json!({ "values": base.iter().cloned().chain(extra).collect::<Vec<_>>() });
        assert!(check_create_screen(&screen(vec![field("priority", true, true)]), &f).is_ok(), "required with a default is fine");
        assert!(check_create_screen(&screen(vec![field("customfield_1", true, false)]), &f).unwrap_err().contains("CUSTOMFIELD_1"));
        let no_versions = json!({ "values": base.iter().filter(|v| v["fieldId"] != "fixVersions").cloned().collect::<Vec<_>>() });
        assert!(check_create_screen(&no_versions, &f).unwrap_err().contains("fixVersions"));
        assert!(check_create_screen(&json!({}), &f).is_err());
    }

    /// Into a section: the first of the column's statuses (board order) with a direct
    /// transition; without a board, the status of that name. Two made-up workflows.
    #[test]
    fn transition_into_a_section() {
        let board = json!({ "columnConfig": { "columns": [
            { "name": "Ideas", "statuses": [{ "id": "1" }, { "id": "2" }] },
            { "name": "Doing", "statuses": [{ "id": "3" }, { "id": "4" }] },
        ] } });
        let t = |list: &[(&str, &str, &str)]| json!({ "transitions": list.iter().map(|(id, to_id, to)| json!({ "id": id, "to": { "id": to_id, "name": to } })).collect::<Vec<_>>() });
        let ids = column_status_ids(Some(&board), "Doing");
        assert_eq!(ids.as_deref(), Some(&["3".to_string(), "4".to_string()][..]));
        assert_eq!(column_status_ids(Some(&board), "Shipped"), None);
        // the column's first status wins over the transition order
        let ts = t(&[("11", "4", "Testing"), ("12", "3", "Coding"), ("13", "1", "New")]);
        assert_eq!(pick_transition(&ts, ids.as_deref(), "Doing"), Some(("12".into(), "Coding".into())));
        assert_eq!(pick_transition(&t(&[("13", "1", "New")]), ids.as_deref(), "Doing"), None, "no direct way");
        // project 2 without a board: sections are status names
        let ts = t(&[("31", "7", "Selected"), ("32", "8", "Waiting")]);
        assert_eq!(pick_transition(&ts, None, "Waiting"), Some(("32".into(), "Waiting".into())));
        assert!(in_section(None, "Waiting", "8", "Waiting") && !in_section(ids.as_deref(), "Doing", "1", "Doing"));
        // refusals before anything is sent
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["status".into()];
        c.writes.issues = vec!["*".into()];
        let j = Jira::new(c, "t".into());
        let err = |key: &str, s: &str| rt().block_on(j.write_transition(key, s)).unwrap_err().to_string();
        assert!(err("PROJ-1", OFF_BOARD).contains("isn't a status"));
        assert!(err("PROJ-1", "Doing").contains("not loaded"));
        let j = Jira::new(writes_cfg(true), "t".into());
        assert!(rt().block_on(j.write_transition("PROJ-2", "Doing")).unwrap_err().to_string().contains("status is not on the write allowlist"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// Creating: only with `create` on the field allowlist (the issue allowlist doesn't
    /// apply); refused before anything is sent when not loaded or the title is bad.
    #[test]
    fn create_refusals_before_sending() {
        let op = |title: &str| RemoteOp::CreateIssue {
            temp_item: "tmp:item:1".into(),
            temp_content: "tmp:content:1".into(),
            repo_id: "PROJ".into(),
            title: title.into(),
            body: String::new(),
            milestone_id: None,
            issue_type_id: None,
            label_ids: vec![],
            project_id: String::new(),
            status: None,
            after_id: None,
            section: None,
        };
        let j = Jira::new(writes_cfg(true), "t".into());
        let err = |j: &Jira, t: &str| rt().block_on(j.create_issue(&op(t))).unwrap_err().to_string();
        assert!(err(&j, "New").contains("create is not on the write allowlist"));
        assert!(j.check_write("", "create").is_err());
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["create".into()];
        let j = Jira::new(c, "t".into());
        assert!(j.check_write("", "create").is_ok(), "no key needed");
        assert!(err(&j, "  ").contains("one line"));
        assert!(err(&j, &"x".repeat(256)).contains("one line"));
        assert!(err(&j, "New").contains("not loaded"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// Assigning: the body names the login only; people come from the scope, a display
    /// name two people share is refused; refusals before sending.
    #[test]
    fn assignee_body_people_and_refusals() {
        assert_eq!(assignee_body(Some("jdoe")).to_string(), r#"{"fields":{"assignee":{"name":"jdoe"}}}"#);
        assert_eq!(assignee_body(None).to_string(), r#"{"fields":{"assignee":null}}"#);
        let mut people = HashMap::new();
        let u = |name: &str, display: &str| json!({ "name": name, "displayName": display });
        let users = [u("jdoe", "Doe, Jane"), u("jdoe", "Doe, Jane"), u("mz1", "Martin Z"), u("mz2", "Martin Z"), json!(null)];
        learn_people(&mut people, users.iter());
        assert_eq!(people.get("Doe, Jane"), Some(&Some("jdoe".to_string())));
        assert_eq!(people.get("Martin Z"), Some(&None));
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["assignee".into()];
        let j = Jira::new(c, "t".into());
        *j.people.lock().unwrap() = people;
        let err = |key: &str, to: Option<&str>| {
            rt().block_on(j.execute(&RemoteOp::SetAssignee { content_id: key.into(), to: to.map(String::from) })).unwrap_err().to_string()
        };
        assert!(err("PROJ-3", Some("Doe, Jane")).contains("allowlist"));
        assert!(err("PROJ-2", Some("Martin Z")).contains("two people"));
        assert!(err("PROJ-2", Some("Nobody Known")).contains("isn't known"));
        assert!(err("PROJ-2", Some("Doe, Jane")).contains("not loaded"));
        assert!(err("PROJ-2", None).contains("not loaded"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// Comments: only the text is sent (as wiki markup); refusals before sending.
    #[test]
    fn comment_body_and_refusals() {
        assert_eq!(comment_body("*hi*").to_string(), r#"{"body":"*hi*"}"#);
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["comments".into()];
        let j = Jira::new(c, "t".into());
        let err = |key: &str, body: &str| {
            rt().block_on(j.execute(&RemoteOp::AddComment { content_id: key.into(), body: body.into() })).unwrap_err().to_string()
        };
        assert!(err("PROJ-3", "hello").contains("allowlist"));
        assert!(err("PROJ-2", "  \n ").contains("empty comment"));
        assert!(err("PROJ-2", &"x".repeat(30_001)).contains("too long"));
        assert!(err("PROJ-2", "hello").contains("not loaded"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// Rank writes: the JSON names one issue and one neighbour; refusals happen before
    /// anything is sent.
    #[test]
    fn rank_body_and_refusals() {
        assert_eq!(
            rank_body("PROJ-2", true, "PROJ-1", 10019).to_string(),
            r#"{"issues":["PROJ-2"],"rankAfterIssue":"PROJ-1","rankCustomFieldId":10019}"#
        );
        assert_eq!(
            rank_body("PROJ-2", false, "PROJ-3", 10019).to_string(),
            r#"{"issues":["PROJ-2"],"rankBeforeIssue":"PROJ-3","rankCustomFieldId":10019}"#
        );
        let mut c = writes_cfg(true);
        c.writes.fields = vec!["rank".into()];
        let j = Jira::new(c, "t".into());
        let mv = |item: &str, after: Option<&str>, before: Option<&str>| RemoteOp::Move {
            project_id: "p".into(),
            item_id: item.into(),
            after_id: after.map(String::from),
            before_id: before.map(String::from),
        };
        let err = |op: RemoteOp| rt().block_on(j.execute(&op)).unwrap_err().to_string();
        assert!(err(mv("PROJ-3", Some("PROJ-2"), None)).contains("allowlist"));
        assert!(err(mv("PROJ-2", None, None)).contains("no issue to place it next to"));
        assert!(err(mv("PROJ-2", Some("x/../y"), None)).contains("not a valid rank change"));
        assert!(err(mv("PROJ-2", Some("PROJ-2"), None)).contains("not a valid rank change"));
        // no board loaded: no rank field, nothing sent
        assert!(err(mv("PROJ-2", Some("PROJ-1"), None)).contains("needs [jira.board]"));
        // title is not on this field allowlist
        let t = RemoteOp::UpdateText { content_id: "PROJ-2".into(), is_pr: false, title: "x".into(), body: String::new() };
        assert!(err(t).contains("title is not on the write allowlist"));
        assert_eq!(j.writes.load(Ordering::SeqCst), 0);
    }

    /// The incremental refresh asks for the scope, changed in the last minutes.
    #[test]
    fn incremental_query() {
        assert_eq!(changed_jql("project = PROJ AND type = Bug", 3), "(project = PROJ AND type = Bug) AND updated >= -3m");
    }

    /// Changed in Jira since loading, or outside the scope: refused.
    #[test]
    fn changed_or_out_of_scope_is_refused() {
        let before = Loaded { updated: "U1".into(), summary: "Old".into(), body: String::new(), versions: vec![], labels: vec![], rank: None };
        let fields = |updated: &str, summary: &str| serde_json::json!({ "updated": updated, "summary": summary });
        assert!(unchanged("PROJ-2", &before, &fields("U1", "Old")).is_ok());
        // the search gives seconds, GET /issue milliseconds: the same moment
        let mut b2 = before.clone();
        b2.updated = "2026-01-05T10:20:30.000+0100".into();
        assert!(unchanged("PROJ-2", &b2, &fields("2026-01-05T10:20:30.123+0100", "Old")).is_ok());
        assert!(unchanged("PROJ-2", &b2, &fields("2026-01-05T10:20:31.000+0100", "Old")).is_err());
        assert_eq!(to_second("2026-01-05T10:20:30.123-0500"), "2026-01-05T10:20:30-0500");
        let e = |v: Value| unchanged("PROJ-2", &before, &v).unwrap_err().to_string();
        assert!(e(fields("U2", "Old")).contains("changed in Jira"));
        assert!(e(fields("U1", "Renamed by someone")).contains("changed in Jira"));
        let hit = |key: &str| serde_json::json!({ "issues": [ { "key": key } ] });
        assert!(in_scope("PROJ-2", &hit("PROJ-2")).is_ok());
        let e = |v: Value| in_scope("PROJ-2", &v).unwrap_err().to_string();
        assert!(e(serde_json::json!({ "issues": [] })).contains("scope"));
        assert!(e(hit("PROJ-9")).contains("scope"));
    }

    /// A title write sends the summary and nothing else.
    #[test]
    fn write_body_is_the_summary_only() {
        assert_eq!(summary_body("New title").to_string(), r#"{"fields":{"summary":"New title"}}"#);
        let e = rt().block_on(Client::new("https://jira.example.com", "t".into()).put_summary("PROJ-1/../x", "t"));
        assert!(e.unwrap_err().to_string().contains("not an issue key"));
    }

    /// The journal is appended to and keeps old and new value.
    #[test]
    fn journal_appends_lines() {
        let path = std::env::temp_dir().join(format!("ls-journal-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        journal(&path, serde_json::json!({ "key": "PROJ-2", "old": "A", "new": "B" })).unwrap();
        journal(&path, serde_json::json!({ "key": "PROJ-2", "state": "verified" })).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["old"], "A");
        assert!(lines[1]["unix_time"].as_u64().unwrap() > 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn configured_section_order_comes_first() {
        let mut cols: Vec<Column> = ["A", "B", "C", OFF_BOARD]
            .iter()
            .map(|n| Column { name: n.to_string(), role: if *n == "C" { Role::Muted } else { Role::Active } })
            .collect();
        sort_sections(&mut cols, &["C".to_string()]);
        let names: Vec<&str> = cols.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["C", "B", "A", OFF_BOARD]);
    }

    #[test]
    fn cache_key_is_stable_and_safe() {
        let j = Jira::new(cfg(None, None), "t".into());
        assert_eq!(j.cache_key(), format!("jira-jira_example_com-{:016x}", fnv1a("project = PROJ")));
        assert_eq!(fnv1a("a"), 0xaf63dc4c8601ec8c);
        assert_eq!(j.read_only(), Some(READ_ONLY));
    }
}
