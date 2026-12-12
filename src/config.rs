//! Configuration file: `.lazyissue.toml` (shared, usually committed in the project it
//! belongs to) and `.lazyissue.local.toml` (personal, git-ignored). Both are looked up
//! from the current folder upwards, like `.git`; the local file overrides the shared one.
//! Tokens never go into either file.

use crate::model::Role;
use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SHARED_FILE: &str = ".lazyissue.toml";
pub const LOCAL_FILE: &str = ".lazyissue.local.toml";
/// The files' names from the tool's former name (lazysift): still read.
pub const OLD_SHARED_FILE: &str = ".lazysift.toml";
pub const OLD_LOCAL_FILE: &str = ".lazysift.local.toml";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    backend: Option<BackendKind>,
    github: Option<GithubConfig>,
    jira: Option<JiraConfig>,
    #[serde(default)]
    list: ListConfig,
    /// Display name → short name for the assignee column, e.g. "Doe, Jane (ACME)" = "JD".
    #[serde(default)]
    people: BTreeMap<String, String>,
}

/// What the issue list shows.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListConfig {
    /// Columns from left to right. None: the backend's default.
    pub columns: Option<Vec<ListColumn>>,
    /// Issue type name → symbol, e.g. `Bug = "󰃤"`. Others get a colored dot.
    #[serde(default)]
    pub type_icons: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListColumn {
    /// Open/closed icon (GitHub style).
    State,
    Type,
    Priority,
    /// `#123` / `123` (the number; the full key is in the detail panel).
    Key,
    Title,
    Assignee,
    Labels,
    /// Status as text.
    StatusName,
    Size,
    Milestone,
}

/// Settings for how issues look, independent of the backend.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Display {
    pub list: ListConfig,
    pub people: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BackendKind {
    Github,
    Jira,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubConfig {
    pub org: String,
    pub project: i64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JiraConfig {
    /// Base URL, e.g. `https://jira.example.com` (no trailing slash after loading).
    pub url: String,
    /// JQL that defines which issues are loaded and may be edited. Any `ORDER BY` is
    /// removed when loading: lazyissue orders by Rank itself.
    pub scope: String,
    #[serde(default)]
    pub fields: JiraFields,
    #[serde(default)]
    pub create: JiraCreate,
    /// The team's board: its columns become the status panel, and it names the Rank field.
    pub board: Option<JiraBoard>,
    /// Writes. Only allowed in `.lazyissue.local.toml`; off unless enabled there.
    #[serde(default)]
    pub writes: JiraWrites,
}

/// The fields lazyissue can write to Jira: the title, the rank (the order), the
/// milestone (Fix Versions matching the pattern, with their paired versions), labels,
/// new comments, the assignee, new issues (`create`: the issue allowlist doesn't apply
/// to them, they have no key yet), and the status (one workflow transition; so far only
/// to move a new issue into the section it was created in).
pub const WRITABLE_FIELDS: &[&str] = &["title", "rank", "milestone", "labels", "comments", "assignee", "create", "status"];

/// Switches and limits for changes sent to Jira. Every write must pass all of them.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct JiraWrites {
    /// Off by default: Jira is read-only.
    pub enabled: bool,
    /// On by default: a write is checked and written to the journal, but not sent.
    pub dry_run: bool,
    /// Issue keys that may be changed (allowlist; required when enabled). `"*"`: every
    /// issue inside the scope (each write still checks the scope right before sending).
    pub issues: Vec<String>,
    /// Fields that may be changed (allowlist; see `WRITABLE_FIELDS`).
    pub fields: Vec<String>,
    /// Most writes in one session (dry runs count too).
    pub session_limit: usize,
    /// More writes than this within a minute: lazyissue asks before the next one.
    pub per_minute: usize,
}

impl Default for JiraWrites {
    fn default() -> Self {
        Self { enabled: false, dry_run: true, issues: vec![], fields: vec![], session_limit: 5, per_minute: 3 }
    }
}

/// A Jira issue key such as `PROJ-123` (also keeps the key safe inside a URL path).
pub fn is_issue_key(s: &str) -> bool {
    let Some((proj, num)) = s.split_once('-') else { return false };
    proj.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && proj.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !num.is_empty()
        && num.chars().all(|c| c.is_ascii_digit())
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JiraBoard {
    pub id: u64,
    /// Role of issues whose status the board doesn't show (default: closed).
    pub off_board: Option<Role>,
    /// Role per column name. Columns not listed get one from the Jira status category.
    #[serde(default)]
    pub columns: BTreeMap<String, Role>,
    /// Order of the status panel and the list sections. Columns not listed follow, in
    /// the default order: by role (active, done, muted, closed), closest to done first.
    #[serde(default)]
    pub section_order: Vec<String>,
}

/// Paired versions: for a version matching `match`, the version `set` (with `$1`… from
/// the match) belongs to it. Used when changing versions (later stage).
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Companion {
    #[serde(rename = "match")]
    pub pattern: String,
    pub set: String,
}

/// Which Jira fields lazyissue's panels use.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JiraFields {
    /// Field for the milestone panel (default: `fixVersions`).
    pub milestone: Option<String>,
    /// Field for the size column, e.g. a story points custom field.
    pub size: Option<String>,
    /// Regex: only versions matching it appear in the milestone panel.
    pub milestone_pattern: Option<String>,
    pub companion: Option<Companion>,
}

/// Defaults for new issues, so they match the scope.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JiraCreate {
    #[serde(rename = "type")]
    pub issue_type: Option<String>,
    pub component: Option<String>,
}

/// What lazyissue should open.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    GitHub { org: String, number: i64 },
    Jira(JiraConfig),
}

/// A configuration found on disk.
#[derive(Debug)]
pub struct Loaded {
    pub target: Target,
    pub display: Display,
    /// The files it was read from, shared file first.
    pub files: Vec<PathBuf>,
}

/// Look for configuration files in `start` and its parent folders. The first folder
/// that has either file wins. `Ok(None)` if there is none.
pub fn find(start: &Path) -> Result<Option<Loaded>> {
    for dir in start.ancestors() {
        // each file under its name, else under the former name
        let files: Vec<PathBuf> = [(SHARED_FILE, OLD_SHARED_FILE), (LOCAL_FILE, OLD_LOCAL_FILE)]
            .iter()
            .filter_map(|(new, old)| [dir.join(new), dir.join(old)].into_iter().find(|p| p.is_file()))
            .collect();
        if !files.is_empty() {
            return load(&files).map(Some);
        }
    }
    Ok(None)
}

/// The files still under the tool's former name, for a note to rename them.
pub fn old_names(files: &[PathBuf]) -> Vec<String> {
    files
        .iter()
        .filter_map(|f| f.file_name()?.to_str())
        .filter(|n| *n == OLD_SHARED_FILE || *n == OLD_LOCAL_FILE)
        .map(str::to_string)
        .collect()
}

/// Read and merge the given files (later ones override earlier ones), then validate.
fn load(files: &[PathBuf]) -> Result<Loaded> {
    let mut merged = toml::Table::new();
    for f in files {
        let text = std::fs::read_to_string(f).with_context(|| format!("can't read {}", f.display()))?;
        let table: toml::Table = toml::from_str(&text).with_context(|| format!("error in {}", f.display()))?;
        // Writes are personal: a committed file must never switch them on for the team.
        let writes = table.get("jira").and_then(|j| j.get("writes")).is_some();
        if writes && f.file_name().is_some_and(|n| n == SHARED_FILE || n == OLD_SHARED_FILE) {
            bail!("{}: [jira.writes] belongs in {LOCAL_FILE} (personal, not committed)", f.display());
        }
        merge(&mut merged, table);
    }
    let names = files.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(" + ");
    let raw: RawConfig = toml::Value::Table(merged)
        .try_into()
        .with_context(|| format!("error in {names}"))?;
    let display = Display { list: raw.list.clone(), people: raw.people.clone() };
    let target = resolve(raw).with_context(|| format!("error in {names}"))?;
    Ok(Loaded { target, display, files: files.to_vec() })
}

/// Deep merge: tables are merged key by key, every other value is replaced.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (k, v) in over {
        match (base.get_mut(&k), v) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

fn resolve(raw: RawConfig) -> Result<Target> {
    let kind = match raw.backend {
        Some(k) => k,
        None => match (&raw.github, &raw.jira) {
            (Some(_), None) => BackendKind::Github,
            (None, Some(_)) => BackendKind::Jira,
            (None, None) => bail!("no [github] or [jira] section"),
            (Some(_), Some(_)) => bail!("both [github] and [jira] are set: add backend = \"github\" or \"jira\""),
        },
    };
    match kind {
        BackendKind::Github => {
            let g = raw.github.ok_or_else(|| anyhow!("backend = \"github\" needs a [github] section"))?;
            if g.org.trim().is_empty() {
                bail!("github.org is empty");
            }
            if g.project <= 0 {
                bail!("github.project must be a positive project number");
            }
            Ok(Target::GitHub { org: g.org.trim().to_string(), number: g.project })
        }
        BackendKind::Jira => {
            let mut j = raw.jira.ok_or_else(|| anyhow!("backend = \"jira\" needs a [jira] section"))?;
            j.url = j.url.trim().trim_end_matches('/').to_string();
            if !j.url.starts_with("https://") {
                bail!("jira.url must start with https:// (the token must not be sent unencrypted)");
            }
            j.scope = strip_order_by(&j.scope);
            if j.scope.is_empty() {
                bail!("jira.scope is empty: it must limit which issues lazyissue loads and edits");
            }
            if let Some(p) = &j.fields.milestone_pattern {
                regex::Regex::new(p).with_context(|| "jira.fields.milestone_pattern is not a valid regex")?;
            }
            if let Some(c) = &j.fields.companion {
                regex::Regex::new(&c.pattern).with_context(|| "jira.fields.companion.match is not a valid regex")?;
            }
            let w = &j.writes;
            if let Some(k) = w.issues.iter().find(|k| !is_issue_key(k) && k.as_str() != "*") {
                bail!("jira.writes.issues: \"{k}\" is not an issue key like PROJ-123 (or \"*\" for the whole scope)");
            }
            if let Some(f) = w.fields.iter().find(|f| !WRITABLE_FIELDS.contains(&f.as_str())) {
                bail!("jira.writes.fields: \"{f}\" can't be written (possible: {})", WRITABLE_FIELDS.join(", "));
            }
            if w.enabled && (w.issues.is_empty() || w.fields.is_empty()) {
                bail!("jira.writes.enabled needs the allowlists jira.writes.issues and jira.writes.fields");
            }
            if w.session_limit == 0 || w.per_minute == 0 {
                bail!("jira.writes.session_limit and per_minute must be at least 1");
            }
            Ok(Target::Jira(j))
        }
    }
}

/// Remove a trailing `ORDER BY …` (outside of quotes) from a JQL query and trim it.
pub fn strip_order_by(jql: &str) -> String {
    // Works on bytes: the keywords are ASCII, and a cut before a space or at the
    // start always lies on a character boundary.
    let b = jql.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match quote {
            Some(_) if c == b'\\' => i += 1, // skip the escaped character
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if (i == 0 || b[i - 1].is_ascii_whitespace()) && is_order_by(&b[i..]) => {
                return jql[..i].trim().to_string();
            }
            None => {}
        }
        i += 1;
    }
    jql.trim().to_string()
}

/// `s` starts with `ORDER <spaces> BY` followed by a space or the end (any case).
fn is_order_by(s: &[u8]) -> bool {
    let word = |s: &[u8], w: &[u8]| s.len() >= w.len() && s[..w.len()].eq_ignore_ascii_case(w);
    if !word(s, b"order") {
        return false;
    }
    let rest = &s[5..];
    let spaces = rest.iter().take_while(|c| c.is_ascii_whitespace()).count();
    let rest = &rest[spaces..];
    spaces > 0 && word(rest, b"by") && rest.get(2).is_none_or(|c| c.is_ascii_whitespace())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ls-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn no_file_means_none() {
        let d = dir("none");
        // The temp folder's parents normally have no config file.
        assert!(find(&d).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn found_from_a_subfolder_and_merged_with_local() {
        let d = dir("merge");
        std::fs::write(
            d.join(SHARED_FILE),
            "[jira]\nurl = \"https://jira.example.com/\"\nscope = \"project = PROJ ORDER BY created\"\n[jira.create]\ntype = \"Task\"\n",
        )
        .unwrap();
        std::fs::write(d.join(LOCAL_FILE), "[jira.create]\ncomponent = \"Frontend\"\n").unwrap();
        let sub = d.join("src/deep");
        std::fs::create_dir_all(&sub).unwrap();
        let l = find(&sub).unwrap().unwrap();
        assert_eq!(l.files.len(), 2);
        let Target::Jira(j) = l.target else { panic!("expected jira") };
        assert_eq!(j.url, "https://jira.example.com");
        assert_eq!(j.scope, "project = PROJ");
        assert_eq!(j.create.issue_type.as_deref(), Some("Task"));
        assert_eq!(j.create.component.as_deref(), Some("Frontend"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn local_file_alone_is_enough() {
        let d = dir("local");
        std::fs::write(d.join(LOCAL_FILE), "[github]\norg = \"example-org\"\nproject = 7\n").unwrap();
        let l = find(&d).unwrap().unwrap();
        assert_eq!(l.target, Target::GitHub { org: "example-org".into(), number: 7 });
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Writes: only from the local file, off and dry-run by default, allowlists required.
    #[test]
    fn writes_only_from_the_local_file_and_validated() {
        let base = "[jira]\nurl = \"https://jira.example.com\"\nscope = \"project = PROJ\"\n";
        let d = dir("writes");
        let shared = d.join(SHARED_FILE);
        let local = d.join(LOCAL_FILE);
        let jira = |d: &Path| match find(d).unwrap().unwrap().target {
            Target::Jira(j) => j,
            _ => panic!(),
        };
        // default: off, dry run
        std::fs::write(&shared, base).unwrap();
        let w = jira(&d).writes;
        assert!(!w.enabled && w.dry_run && w.issues.is_empty());
        // in the shared file: refused
        std::fs::write(&shared, format!("{base}[jira.writes]\nenabled = false\n")).unwrap();
        assert!(format!("{:#}", find(&d).unwrap_err()).contains(LOCAL_FILE));
        // in the local file: fine
        std::fs::write(&shared, base).unwrap();
        std::fs::write(&local, "[jira.writes]\nenabled = true\nissues = [\"PROJ-7\"]\nfields = [\"title\"]\n").unwrap();
        let w = jira(&d).writes;
        assert!(w.enabled && w.dry_run);
        assert_eq!(w.issues, vec!["PROJ-7"]);
        // validation
        for (bad, why) in [
            ("enabled = true\nfields = [\"title\"]\n", "allowlists"),
            ("issues = [\"PROJ-7\"]\nfields = [\"description\"]\n", "can't be written"),
            ("issues = [\"proj 7\"]\n", "not an issue key"),
            ("issues = [\"PROJ-*\"]\n", "not an issue key"),
            ("session_limit = 0\n", "at least 1"),
        ] {
            std::fs::write(&local, format!("[jira.writes]\n{bad}")).unwrap();
            let e = format!("{:#}", find(&d).unwrap_err());
            assert!(e.contains(why), "{bad}: {e}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn issue_keys() {
        for k in ["PROJ-1", "AB2-345", "A_B-9"] {
            assert!(is_issue_key(k), "{k}");
        }
        for k in ["proj-1", "PROJ", "PROJ-", "PROJ-1/../x", "-1", "PROJ-1a", "PROJ 1"] {
            assert!(!is_issue_key(k), "{k}");
        }
    }

    /// Config files under the former names (lazysift) are still read and reported;
    /// the new name wins when both are there.
    #[test]
    fn old_file_names_still_read() {
        let d = std::env::temp_dir().join(format!("ls-oldnames-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(OLD_SHARED_FILE), "[github]\norg = \"example-org\"\nproject = 2\n").unwrap();
        let l = find(&d).unwrap().unwrap();
        assert_eq!(l.target, Target::GitHub { org: "example-org".into(), number: 2 });
        assert_eq!(old_names(&l.files), vec![OLD_SHARED_FILE.to_string()]);
        std::fs::write(d.join(SHARED_FILE), "[github]\norg = \"other-org\"\nproject = 5\n").unwrap();
        let l = find(&d).unwrap().unwrap();
        assert_eq!(l.target, Target::GitHub { org: "other-org".into(), number: 5 });
        assert!(old_names(&l.files).is_empty());
        // writes stay out of the shared file under its old name too
        std::fs::remove_file(d.join(SHARED_FILE)).unwrap();
        std::fs::write(d.join(OLD_SHARED_FILE), "[github]\norg = \"o\"\nproject = 1\n[jira.writes]\n").unwrap();
        assert!(find(&d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    fn parse(text: &str) -> Result<Target> {
        let d = dir(&format!("p{}", text.len()));
        std::fs::write(d.join(SHARED_FILE), text).unwrap();
        let r = find(&d).map(|l| l.unwrap().target);
        let _ = std::fs::remove_dir_all(&d);
        r
    }

    #[test]
    fn rejects_typos_and_unsafe_settings() {
        let err = |t: &str| format!("{:#}", parse(t).unwrap_err());
        assert!(err("[github]\norg = \"o\"\nprojcet = 3\n").contains("projcet"));
        assert!(err("[jira]\nurl = \"http://jira.example.com\"\nscope = \"project = PROJ\"\n").contains("https"));
        assert!(err("[jira]\nurl = \"https://jira.example.com\"\nscope = \"ORDER BY Rank\"\n").contains("scope is empty"));
        assert!(err("[github]\norg = \"o\"\nproject = 3\n[jira]\nurl = \"https://x\"\nscope = \"a\"\n").contains("backend ="));
        assert!(err("backend = \"jira\"\n[github]\norg = \"o\"\nproject = 3\n").contains("[jira] section"));
        assert!(err("backend = \"gitlab\"\n").contains("gitlab"));
    }

    #[test]
    fn board_list_and_people() {
        let d = dir("board");
        std::fs::write(
            d.join(SHARED_FILE),
            r#"
[jira]
url = "https://jira.example.com"
scope = "project = PROJ"
[jira.board]
id = 100
off_board = "closed"
[jira.board.columns]
"On hold" = "muted"
"Shipped" = "closed"
[jira.fields]
milestone_pattern = '^\d{4}\.REL\d{2}\.\d+$'
companion = { match = '^\d{2}(\d{2})\.REL(\d{2})\.\d+$', set = 'R$1.$2' }
[list]
columns = ["type", "priority", "key", "title", "assignee", "labels"]
[list.type_icons]
Bug = "b"
"#,
        )
        .unwrap();
        std::fs::write(d.join(LOCAL_FILE), "[people]\n\"Doe, Jane (ACME)\" = \"JD\"\n").unwrap();
        let l = find(&d).unwrap().unwrap();
        let Target::Jira(j) = l.target else { panic!("expected jira") };
        let b = j.board.unwrap();
        assert_eq!(b.id, 100);
        assert_eq!(b.off_board, Some(Role::Closed));
        assert_eq!(b.columns.get("On hold"), Some(&Role::Muted));
        assert_eq!(l.display.list.columns.as_ref().unwrap()[1], ListColumn::Priority);
        assert_eq!(l.display.list.type_icons.get("Bug").map(String::as_str), Some("b"));
        assert_eq!(l.display.people.get("Doe, Jane (ACME)").map(String::as_str), Some("JD"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rejects_bad_roles_columns_and_regexes() {
        let err = |t: &str| format!("{:#}", parse(t).unwrap_err());
        let base = "[jira]\nurl = \"https://jira.example.com\"\nscope = \"project = PROJ\"\n";
        assert!(err(&format!("{base}[jira.board]\nid = 1\n[jira.board.columns]\nDoing = \"busy\"\n")).contains("busy"));
        assert!(err(&format!("{base}[list]\ncolumns = [\"title\", \"colour\"]\n")).contains("colour"));
        assert!(err(&format!("{base}[jira.fields]\nmilestone_pattern = \"(\"\n")).contains("milestone_pattern"));
    }

    #[test]
    fn explicit_backend_picks_one_of_two_sections() {
        let t = parse("backend = \"github\"\n[github]\norg = \"o\"\nproject = 3\n[jira]\nurl = \"https://x\"\nscope = \"a\"\n");
        assert_eq!(t.unwrap(), Target::GitHub { org: "o".into(), number: 3 });
    }

    #[test]
    fn order_by_is_removed_outside_quotes_only() {
        assert_eq!(strip_order_by("project = PROJ ORDER BY Rank ASC"), "project = PROJ");
        assert_eq!(strip_order_by("project = PROJ order  by created"), "project = PROJ");
        assert_eq!(strip_order_by("summary ~ \"order by\" AND project = PROJ"), "summary ~ \"order by\" AND project = PROJ");
        assert_eq!(strip_order_by("summary ~ 'x\\' order by' "), "summary ~ 'x\\' order by'");
        assert_eq!(strip_order_by("reorder = 1"), "reorder = 1");
        assert_eq!(strip_order_by("order = bystander"), "order = bystander");
        assert_eq!(strip_order_by("summary ~ \"Übergröße\" ORDER BY Rank"), "summary ~ \"Übergröße\"");
        assert_eq!(strip_order_by("ORDER BY Rank"), "");
        assert_eq!(strip_order_by("  project = PROJ  "), "project = PROJ");
    }
}
