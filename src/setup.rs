//! Starting without a config: pick or create a GitHub project, then save the choice.
//! A plain question-and-answer dialog before the UI starts (plan: github-setup.md).

use crate::config::{LOCAL_FILE, SHARED_FILE, Target};
use anyhow::{Result, bail};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// `owner/repo` from a GitHub remote URL (ssh, https or ssh://).
pub fn parse_remote(url: &str) -> Option<(String, String)> {
    let url = url.trim();
    let path = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com:443/"))?;
    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    (!owner.is_empty() && !repo.is_empty() && !repo.contains('/')).then(|| (owner.to_string(), repo.to_string()))
}

/// What the token may do with projects, from GitHub's `X-OAuth-Scopes` header (classic
/// and OAuth tokens). None: no header (fine-grained token): not known, GitHub decides.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Access {
    Write,
    Read,
    Unknown,
}

pub fn project_access(scopes: Option<&str>) -> Result<Access> {
    let Some(h) = scopes else { return Ok(Access::Unknown) };
    let has = |s: &str| h.split(',').any(|x| x.trim() == s);
    if has("project") {
        Ok(Access::Write)
    } else if has("read:project") {
        Ok(Access::Read)
    } else {
        bail!("the GitHub token has no access to projects (scopes: {h}).\n  With the GitHub CLI: gh auth refresh -s project")
    }
}

/// A project the dialog offers.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectInfo {
    pub owner: String,
    pub number: i64,
    pub title: String,
    pub public: bool,
    pub closed: bool,
    /// linked to the current repository
    pub linked: bool,
}

/// What GitHub knows for the dialog.
#[derive(Debug, Default)]
pub struct SetupInfo {
    pub owner_id: String,
    pub repo_id: Option<String>,
    /// linked to the repository, then the owner's own (closed ones left out)
    pub projects: Vec<ProjectInfo>,
}

/// Linked projects first, then the owner's others; each once, closed ones left out.
pub fn order_projects(linked: Vec<ProjectInfo>, owned: Vec<ProjectInfo>) -> Vec<ProjectInfo> {
    let mut out: Vec<ProjectInfo> = Vec::new();
    for p in linked.into_iter().map(|p| ProjectInfo { linked: true, ..p }).chain(owned) {
        if !p.closed && !out.iter().any(|o| o.owner == p.owner && o.number == p.number) {
            out.push(p);
        }
    }
    out
}

/// What the person chose.
#[derive(Debug, PartialEq)]
pub enum Choice {
    Existing { owner: String, number: i64 },
    Create { title: String, public: bool },
    Quit,
}

/// Questions and answers over any reader / writer (the terminal, or a test script).
pub struct Dialog<R: BufRead, W: Write> {
    pub input: R,
    pub out: W,
    /// colors and bold (a terminal without NO_COLOR)
    pub color: bool,
}

/// How a piece of dialog text looks (on a terminal).
#[derive(Clone, Copy)]
enum Look {
    /// a key to type: bold
    Key,
    /// a question
    Question,
    /// a default answer, notes
    Dim,
    /// a heading, a name
    Strong,
    Done,
    Problem,
}

impl<R: BufRead, W: Write> Dialog<R, W> {
    fn paint(&self, text: &str, look: Look) -> String {
        use ratatui::crossterm::style::{Color, Stylize};
        if !self.color {
            return text.to_string();
        }
        let rgb = |r, g, b| Color::Rgb { r, g, b };
        match look {
            Look::Key => text.with(rgb(0xb4, 0xbe, 0xfe)).bold().to_string(),
            Look::Question => text.with(rgb(0x89, 0xb4, 0xfa)).bold().to_string(),
            Look::Dim => text.with(rgb(0x7f, 0x84, 0x9c)).to_string(),
            Look::Strong => text.bold().to_string(),
            Look::Done => text.with(rgb(0xa6, 0xe3, 0xa1)).to_string(),
            Look::Problem => text.with(rgb(0xf3, 0x8b, 0xa8)).to_string(),
        }
    }

    /// The answer, trimmed; the default for an empty one. End of input: cancelled.
    fn ask(&mut self, prompt: &str, default: &str) -> Result<String> {
        let q = self.paint(prompt, Look::Question);
        if default.is_empty() {
            write!(self.out, "{q}: ")?;
        } else {
            let d = self.paint(&format!("[{default}]"), Look::Dim);
            write!(self.out, "{q} {d}: ")?;
        }
        self.out.flush()?;
        let mut line = String::new();
        if self.input.read_line(&mut line)? == 0 {
            bail!("cancelled");
        }
        let a = line.trim();
        Ok(if a.is_empty() { default.to_string() } else { a.to_string() })
    }

    pub fn say(&mut self, text: &str) -> Result<()> {
        writeln!(self.out, "{text}")?;
        Ok(())
    }

    /// The owner, when there is no GitHub remote. Empty: quit.
    pub fn ask_owner(&mut self) -> Result<Option<String>> {
        let a = self.ask("GitHub owner (user or organization), empty to quit", "")?;
        Ok((!a.is_empty()).then_some(a))
    }

    /// Pick one of the projects or create one.
    pub fn choose_project(&mut self, owner: &str, repo: Option<&str>, projects: &[ProjectInfo], access: Access) -> Result<Choice> {
        let can_create = access != Access::Read;
        if projects.is_empty() {
            self.say(&format!("No open projects for {}.", repo.unwrap_or(owner)))?;
        } else {
            let h = self.paint("Projects", Look::Strong);
            self.say(&h)?;
            let w = projects.iter().map(|p| p.title.chars().count()).max().unwrap_or(0).min(40);
            for (i, p) in projects.iter().enumerate() {
                let mut notes = vec![format!("{}/{}", p.owner, p.number)];
                if p.linked {
                    notes.push("linked to this repository".into());
                }
                notes.push(if p.public { "public" } else { "private" }.into());
                let title: String = p.title.chars().take(40).collect();
                let line = format!(
                    "  {}  {title:<w$}  {}",
                    self.paint(&format!("{:>2}", i + 1), Look::Key),
                    self.paint(&notes.join(" · "), Look::Dim)
                );
                self.say(&line)?;
            }
        }
        if can_create {
            let target = repo.map_or(format!("for {owner}"), |r| format!("for {r}"));
            let line = format!("   {}  create a new project {target}", self.paint("n", Look::Key));
            self.say(&line)?;
        } else {
            let line = self.paint("      (creating needs the token scope `project`: gh auth refresh -s project)", Look::Dim);
            self.say(&line)?;
        }
        let line = format!("   {}  quit", self.paint("q", Look::Key));
        self.say(&line)?;
        let default = if !projects.is_empty() { "1" } else if can_create { "n" } else { "q" };
        loop {
            let a = self.ask("Choose", default)?.to_lowercase();
            match a.as_str() {
                "q" => return Ok(Choice::Quit),
                "n" if can_create => return self.ask_create(owner, repo),
                _ => match a.parse::<usize>() {
                    Ok(i) if i >= 1 && i <= projects.len() => {
                        let p = &projects[i - 1];
                        return Ok(Choice::Existing { owner: p.owner.clone(), number: p.number });
                    }
                    _ => {
                        let m = self.paint("  a number from the list, n or q", Look::Problem);
                        self.say(&m)?
                    }
                },
            }
        }
    }

    fn ask_create(&mut self, owner: &str, repo: Option<&str>) -> Result<Choice> {
        let default_title = repo.and_then(|r| r.split('/').nth(1)).unwrap_or(owner);
        let title = self.ask("Title", default_title)?;
        let public = loop {
            match self.ask("Visibility: private or public", "private")?.to_lowercase().as_str() {
                "private" | "p" => break false,
                "public" | "u" => break true,
                _ => {
                    let m = self.paint("  private or public", Look::Problem);
                    self.say(&m)?
                }
            }
        };
        let link = repo.map_or(String::new(), |r| format!(" and link it to {r}"));
        let vis = if public { "public" } else { "private" };
        let yes = self.ask(&format!("Create the {vis} project \"{title}\" for {owner}{link}? [y/N]"), "")?;
        Ok(if matches!(yes.to_lowercase().as_str(), "y" | "yes") { Choice::Create { title, public } } else { Choice::Quit })
    }

    /// Which file the choice goes to.
    pub fn choose_file(&mut self) -> Result<&'static str> {
        let h = self.paint("Save the choice in", Look::Strong);
        self.say(&h)?;
        for (k, file, note) in [("1", SHARED_FILE, "shared: commit it with the repository"), ("2", LOCAL_FILE, "only on this machine (keep it out of git)")] {
            let line = format!("   {}  {file:<21} {}", self.paint(k, Look::Key), self.paint(note, Look::Dim));
            self.say(&line)?;
        }
        loop {
            match self.ask("Choose", "1")?.as_str() {
                "1" => return Ok(SHARED_FILE),
                "2" => return Ok(LOCAL_FILE),
                _ => {
                    let m = self.paint("  1 or 2", Look::Problem);
                    self.say(&m)?
                }
            }
        }
    }
}

/// The config lines for a GitHub project.
pub fn config_text(owner: &str, number: i64) -> String {
    format!("[github]\norg = \"{owner}\"   # user or organization\nproject = {number}\n")
}

/// Write the config file, unless one is there already: then the lines are shown to add
/// by hand. Returns whether it was written.
pub fn save_config<R: BufRead, W: Write>(dlg: &mut Dialog<R, W>, dir: &Path, file: &str, owner: &str, number: i64) -> Result<bool> {
    let path = dir.join(file);
    let text = config_text(owner, number);
    if path.exists() {
        let m = dlg.paint(&format!("{} exists and stays as it is. Add these lines to it:", path.display()), Look::Problem);
        dlg.say(&format!("{m}\n\n{text}"))?;
        return Ok(false);
    }
    std::fs::write(&path, &text)?;
    let m = dlg.paint(&format!("Saved {}", path.display()), Look::Done);
    dlg.say(&m)?;
    Ok(true)
}

/// `git remote get-url origin` and the repository root, if this is a git repository.
fn git_info(dir: &Path) -> (Option<String>, Option<PathBuf>) {
    let run = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    (run(&["remote", "get-url", "origin"]), run(&["rev-parse", "--show-toplevel"]).map(PathBuf::from))
}

/// The whole dialog on the terminal. `owner`: given on the command line. Returns the
/// project to open, or None when the person quit.
pub fn run(dir: &Path, owner: Option<String>) -> Result<Option<Target>> {
    let stdin = std::io::stdin();
    use std::io::IsTerminal;
    let color = std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    let mut dlg = Dialog { input: stdin.lock(), out: std::io::stdout(), color };
    let (remote, root) = git_info(dir);
    let repo = remote.as_deref().and_then(parse_remote);
    let head = format!("{} {}", dlg.paint("lazyissue", Look::Strong), dlg.paint(crate::VERSION, Look::Dim));
    dlg.say(&format!("{head}: no config file ({SHARED_FILE} or {LOCAL_FILE}) here or above.\n"))?;
    let (owner, repo_name) = match (owner, &repo) {
        (Some(o), Some((ro, r))) if o.eq_ignore_ascii_case(ro) => (o, Some(r.clone())),
        (Some(o), _) => (o, None),
        (None, Some((o, r))) => {
            let line = format!("GitHub repository: {}", dlg.paint(&format!("{o}/{r}"), Look::Strong));
            dlg.say(&line)?;
            (o.clone(), Some(r.clone()))
        }
        (None, None) => match dlg.ask_owner()? {
            Some(o) => (o, None),
            None => return Ok(None),
        },
    };
    let full_repo = repo_name.as_ref().map(|r| format!("{owner}/{r}"));

    let client = crate::github::Client::new(crate::github::get_token()?);
    let rt = tokio::runtime::Runtime::new()?;
    let access = project_access(rt.block_on(client.scopes())?.as_deref())?;
    let info = rt.block_on(client.setup_info(&owner, repo_name.as_deref()))?;

    let (owner_of, number) = match dlg.choose_project(&owner, full_repo.as_deref(), &info.projects, access)? {
        Choice::Quit => return Ok(None),
        Choice::Existing { owner, number } => (owner, number),
        Choice::Create { title, public } => {
            let number = rt.block_on(client.create_project(&info.owner_id, info.repo_id.as_deref(), &title, public))?;
            let m = dlg.paint(&format!("Created project {owner}/{number}"), Look::Done);
            dlg.say(&m)?;
            (owner.clone(), number)
        }
    };
    let file = dlg.choose_file()?;
    let dir = root.unwrap_or_else(|| dir.to_path_buf());
    save_config(&mut dlg, &dir, file, &owner_of, number)?;
    Ok(Some(Target::GitHub { org: owner_of, number }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(owner: &str, number: i64, title: &str) -> ProjectInfo {
        ProjectInfo { owner: owner.into(), number, title: title.into(), public: false, closed: false, linked: false }
    }

    fn dialog(answers: &str) -> Dialog<std::io::Cursor<Vec<u8>>, Vec<u8>> {
        Dialog { input: std::io::Cursor::new(answers.as_bytes().to_vec()), out: Vec::new(), color: false }
    }

    #[test]
    fn remote_urls() {
        for url in [
            "git@github.com:example-org/tool.git",
            "https://github.com/example-org/tool",
            "https://github.com/example-org/tool.git/",
            "ssh://git@github.com/example-org/tool.git",
        ] {
            assert_eq!(parse_remote(url), Some(("example-org".into(), "tool".into())), "{url}");
        }
        assert_eq!(parse_remote("git@gitlab.com:example-org/tool.git"), None);
        assert_eq!(parse_remote("https://github.com/example-org"), None);
    }

    #[test]
    fn scopes() {
        assert_eq!(project_access(Some("repo, project, read:org")).unwrap(), Access::Write);
        assert_eq!(project_access(Some("repo, read:project")).unwrap(), Access::Read);
        assert_eq!(project_access(None).unwrap(), Access::Unknown);
        let e = project_access(Some("repo, gist")).unwrap_err().to_string();
        assert!(e.contains("gh auth refresh -s project"), "{e}");
    }

    #[test]
    fn linked_projects_first_once_without_closed() {
        let mut closed = p("someone", 9, "Old");
        closed.closed = true;
        let got = order_projects(vec![p("example-org", 2, "Roadmap")], vec![p("example-org", 1, "Ideas"), p("example-org", 2, "Roadmap"), closed]);
        let short: Vec<(i64, bool)> = got.iter().map(|p| (p.number, p.linked)).collect();
        assert_eq!(short, vec![(2, true), (1, false)]);
    }

    #[test]
    fn pick_an_existing_project() {
        let ps = [p("example-org", 2, "Roadmap"), p("other-user", 5, "Board")];
        let mut d = dialog("x\n2\n");
        let c = d.choose_project("example-org", Some("example-org/tool"), &ps, Access::Write).unwrap();
        assert_eq!(c, Choice::Existing { owner: "other-user".into(), number: 5 });
        let out = String::from_utf8(d.out).unwrap();
        assert!(out.contains("Roadmap") && out.contains("create a new project for example-org/tool"), "{out}");
        assert!(out.contains("a number from the list"), "a wrong answer asks again: {out}");
        // Enter takes the first
        let mut d = dialog("\n");
        assert_eq!(d.choose_project("o", None, &ps, Access::Write).unwrap(), Choice::Existing { owner: "example-org".into(), number: 2 });
    }

    #[test]
    fn create_asks_title_visibility_and_confirmation() {
        let mut d = dialog("n\n\npublic\ny\n");
        let c = d.choose_project("someone", Some("someone/tool"), &[], Access::Write).unwrap();
        assert_eq!(c, Choice::Create { title: "tool".into(), public: true });
        let out = String::from_utf8(d.out).unwrap();
        assert!(out.contains("Create the public project \"tool\" for someone and link it to someone/tool?"), "{out}");
        // no yes: nothing is created
        let mut d = dialog("n\nIdeas\n\n\n");
        assert_eq!(d.choose_project("someone", None, &[], Access::Write).unwrap(), Choice::Quit);
        // a read-only token can't create
        let mut d = dialog("n\nq\n");
        assert_eq!(d.choose_project("someone", None, &[p("someone", 1, "A")], Access::Read).unwrap(), Choice::Quit);
        // input ends: cancelled
        assert!(dialog("").choose_project("someone", None, &[], Access::Write).is_err());
    }

    /// On a terminal keys are bold and questions colored; plain text otherwise.
    #[test]
    fn colors_only_on_a_terminal() {
        let mut d = dialog("q\n");
        d.color = true;
        d.choose_project("someone", None, &[p("someone", 1, "A")], Access::Write).unwrap();
        let out = String::from_utf8(d.out).unwrap();
        assert!(out.contains("\x1b[") && out.contains("create a new project"), "{out:?}");
        let mut d = dialog("q\n");
        d.choose_project("someone", None, &[p("someone", 1, "A")], Access::Write).unwrap();
        assert!(!String::from_utf8(d.out).unwrap().contains('\x1b'));
    }

    #[test]
    fn config_file_choice_and_no_overwrite() {
        let dir = std::env::temp_dir().join(format!("ls-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = dialog("3\n2\n");
        let file = d.choose_file().unwrap();
        assert_eq!(file, LOCAL_FILE);
        assert!(save_config(&mut d, &dir, file, "example-org", 4).unwrap());
        let text = std::fs::read_to_string(dir.join(LOCAL_FILE)).unwrap();
        assert_eq!(crate::config::find(&dir).unwrap().unwrap().target, Target::GitHub { org: "example-org".into(), number: 4 }, "{text}");
        // an existing file stays
        assert!(!save_config(&mut d, &dir, file, "other", 9).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join(LOCAL_FILE)).unwrap(), text);
        assert!(String::from_utf8(d.out).unwrap().contains("project = 9"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
