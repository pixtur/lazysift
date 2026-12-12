use crate::backend::{Backend, BoxFut, Created, RemoteOp};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

pub struct Client {
    http: reqwest::Client,
    token: String,
}

pub fn get_token() -> Result<String> {
    for var in ["GITHUB_TOKEN", "GH_TOKEN"] {
        if let Ok(t) = std::env::var(var) {
            if !t.trim().is_empty() {
                return Ok(t.trim().to_string());
            }
        }
    }
    let out = std::process::Command::new("gh")
        .args(["auth", "token"])
        .output()
        .context("could not run `gh auth token` (is the GitHub CLI installed?)")?;
    if !out.status.success() {
        bail!(
            "`gh auth token` failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8(out.stdout)?.trim().to_string())
}

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(String::from)
}

fn nodes<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k)
        .and_then(|x| x.get("nodes"))
        .and_then(|x| x.as_array())
        .map(|a| a.iter())
        .into_iter()
        .flatten()
        .filter(|n| !n.is_null())
}

const META_QUERY: &str = r#"
query($org:String!,$num:Int!){ viewer{ login }
  repositoryOwner(login:$org){ ... on ProjectV2Owner{ projectV2(number:$num){ id title
    repositories(first:20){ nodes{ nameWithOwner } }
    fields(first:50){ nodes{ __typename
      ... on ProjectV2FieldCommon{ id name }
      ... on ProjectV2SingleSelectField{ options{ id name } } } } } } } }"#;

const ITEMS_QUERY: &str = r#"
query($org:String!,$num:Int!,$after:String){
  repositoryOwner(login:$org){ ... on ProjectV2Owner{ projectV2(number:$num){
    items(first:100, after:$after){ pageInfo{ hasNextPage endCursor }
      nodes{ id type
        fieldValues(first:30){ nodes{ ... on ProjectV2ItemFieldSingleSelectValue{
          name field{ ... on ProjectV2FieldCommon{ name } } } } }
        content{
          ... on Issue{ id number title body url state stateReason updatedAt createdAt issueType{name}
            author{login} repository{nameWithOwner} milestone{title}
            labels(first:30){nodes{name color}} assignees(first:10){nodes{login}}
            parent{number title} subIssuesSummary{total completed} comments{totalCount} }
          ... on PullRequest{ id number title body url state updatedAt createdAt
            author{login} repository{nameWithOwner} milestone{title}
            labels(first:30){nodes{name color}} assignees(first:10){nodes{login}}
            comments{totalCount} }
          ... on DraftIssue{ id title body updatedAt createdAt }
        } } } } } } }"#;

const SETUP_QUERY: &str = r#"
query($owner:String!,$name:String!,$withRepo:Boolean!){
  repositoryOwner(login:$owner){ id login
    ... on ProjectV2Owner{ projectsV2(first:50){ nodes{ number title closed public } } } }
  repository(owner:$owner,name:$name) @include(if:$withRepo){ id
    projectsV2(first:50){ nodes{ number title closed public
      owner{ ... on Organization{ login } ... on User{ login } } } } } }"#;

/// The setup dialog's data from a `SETUP_QUERY` answer.
fn setup_info_from(d: &Value, owner: &str) -> crate::setup::SetupInfo {
    use crate::setup::ProjectInfo;
    let info = |p: &Value, owner: &str| ProjectInfo {
        owner: p["owner"]["login"].as_str().unwrap_or(owner).to_string(),
        number: p["number"].as_i64().unwrap_or(0),
        title: s(p, "title").unwrap_or_default(),
        public: p["public"].as_bool().unwrap_or(false),
        closed: p["closed"].as_bool().unwrap_or(false),
        linked: false,
    };
    let login = d["repositoryOwner"]["login"].as_str().unwrap_or(owner);
    let linked = nodes(&d["repository"], "projectsV2").map(|p| info(p, login)).collect();
    let owned = nodes(&d["repositoryOwner"], "projectsV2").map(|p| info(p, login)).collect();
    crate::setup::SetupInfo {
        owner_id: s(&d["repositoryOwner"], "id").unwrap_or_default(),
        repo_id: s(&d["repository"], "id"),
        projects: crate::setup::order_projects(linked, owned),
    }
}

const REPO_QUERY: &str = r#"
query($owner:String!,$name:String!){ repository(owner:$owner,name:$name){ id
  milestones(first:100, states:[OPEN,CLOSED]){ nodes{ id number title state } }
  labels(first:100){ nodes{ id name color } } } }"#;

const COMMENTS_QUERY: &str = r#"
query($id:ID!){ node(id:$id){
  ... on Issue{ comments(last:50){ nodes{ author{login} body createdAt } } }
  ... on PullRequest{ comments(last:50){ nodes{ author{login} body createdAt } } } } }"#;

impl Client {
    pub fn new(token: String) -> Self {
        Self {
            // Without timeouts a dead connection (sleep, network switch) would block the
            // sequential sync queue forever, leaving later edits local-only.
            http: reqwest::Client::builder()
                .connect_timeout(std::time::Duration::from_secs(10))
                .timeout(std::time::Duration::from_secs(30))
                .build()
                .expect("http client"),
            token,
        }
    }

    async fn rest_patch(&self, path: &str, body: Value) -> Result<()> {
        let resp = self
            .http
            .patch(format!("https://api.github.com/{path}"))
            .bearer_auth(&self.token)
            .header("User-Agent", "lazyissue")
            .header("Accept", "application/vnd.github+json")
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let v: Value = resp.json().await.unwrap_or_default();
            bail!("GitHub HTTP {status}: {}", s(&v, "message").unwrap_or_default());
        }
        Ok(())
    }

    /// GraphQL has no milestone mutations; create via REST.
    pub async fn create_milestone(&self, repo: &str, title: &str, due: Option<&str>) -> Result<Milestone> {
        let mut body = json!({ "title": title });
        if let Some(d) = due {
            body["due_on"] = json!(format!("{d}T00:00:00Z"));
        }
        let resp = self
            .http
            .post(format!("https://api.github.com/repos/{repo}/milestones"))
            .bearer_auth(&self.token)
            .header("User-Agent", "lazyissue")
            .header("Accept", "application/vnd.github+json")
            .json(&body)
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or_default();
        if !status.is_success() {
            let detail = v["errors"][0]["code"].as_str().unwrap_or("");
            bail!("GitHub HTTP {status}: {} {detail}", s(&v, "message").unwrap_or_default());
        }
        Ok(Milestone {
            id: s(&v, "node_id").unwrap_or_default(),
            title: s(&v, "title").unwrap_or_default(),
            open: s(&v, "state").as_deref() == Some("open"),
            number: v["number"].as_u64().unwrap_or(0),
        })
    }

    async fn graphql(&self, query: &str, variables: Value) -> Result<Value> {
        let resp = self
            .http
            .post("https://api.github.com/graphql")
            .bearer_auth(&self.token)
            .header("User-Agent", "lazyissue")
            .json(&json!({ "query": query, "variables": variables }))
            .send()
            .await?;
        let status = resp.status();
        let v: Value = resp.json().await.context("invalid response from GitHub")?;
        if let Some(errs) = v.get("errors").and_then(|e| e.as_array()) {
            let msg: Vec<String> = errs.iter().filter_map(|e| s(e, "message")).collect();
            bail!("GitHub: {}", msg.join("; "));
        }
        if !status.is_success() {
            bail!("GitHub HTTP {}: {}", status, v);
        }
        v.get("data").cloned().ok_or_else(|| anyhow!("no data in response"))
    }

    /// The token's scopes (`X-OAuth-Scopes`); None for tokens that don't report them.
    pub async fn scopes(&self) -> Result<Option<String>> {
        let resp = self
            .http
            .get("https://api.github.com/user")
            .bearer_auth(&self.token)
            .header("User-Agent", "lazyissue")
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("GitHub HTTP {}: is the token valid?", resp.status());
        }
        Ok(resp.headers().get("x-oauth-scopes").and_then(|h| h.to_str().ok()).map(str::to_string))
    }

    /// The owner's projects and those linked to the repository (setup dialog).
    pub async fn setup_info(&self, owner: &str, repo: Option<&str>) -> Result<crate::setup::SetupInfo> {
        let d = self
            .graphql(SETUP_QUERY, json!({"owner": owner, "name": repo.unwrap_or(""), "withRepo": repo.is_some()}))
            .await?;
        if d["repositoryOwner"].is_null() {
            bail!("no GitHub user or organization {owner}");
        }
        Ok(setup_info_from(&d, owner))
    }

    /// Create a project (linked to the repository when given); public only when asked.
    /// Returns its number.
    pub async fn create_project(&self, owner_id: &str, repo_id: Option<&str>, title: &str, public: bool) -> Result<i64> {
        let d = self
            .graphql(
                "mutation($owner:ID!,$title:String!,$repo:ID){ createProjectV2(input:{ownerId:$owner,title:$title,repositoryId:$repo}){ projectV2{ id number } } }",
                json!({"owner": owner_id, "title": title, "repo": repo_id}),
            )
            .await?;
        let p = &d["createProjectV2"]["projectV2"];
        let number = p["number"].as_i64().ok_or_else(|| anyhow!("GitHub did not return the new project"))?;
        if public {
            self.graphql(
                "mutation($id:ID!){ updateProjectV2(input:{projectId:$id, public:true}){ projectV2{ id } } }",
                json!({"id": s(p, "id").unwrap_or_default()}),
            )
            .await
            .context("the project was created, but making it public failed")?;
        }
        Ok(number)
    }

    pub async fn load_project(&self, org: &str, num: i64) -> Result<Project> {
        let meta = self
            .graphql(META_QUERY, json!({"org": org, "num": num}))
            .await?;
        // organizations and users alike (both are a ProjectV2Owner)
        let p = &meta["repositoryOwner"]["projectV2"];
        if p.is_null() {
            bail!("project {org}/{num} not found");
        }
        let mut status_field = None;
        let mut size_field = None;
        for f in nodes(p, "fields") {
            if s(f, "__typename").as_deref() != Some("ProjectV2SingleSelectField") {
                continue;
            }
            let sf = SelectField {
                id: s(f, "id").unwrap_or_default(),
                options: f["options"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|o| (s(o, "id").unwrap_or_default(), s(o, "name").unwrap_or_default()))
                            .collect()
                    })
                    .unwrap_or_default(),
            };
            match s(f, "name").as_deref() {
                Some("Status") => status_field = Some(sf),
                Some("Size") => size_field = Some(sf),
                _ => {}
            }
        }

        // Items come in pages of 100 in project order. If the order changes on GitHub
        // while paging (e.g. our own sync queue moving items), an item can appear on two
        // pages or on none. Detect duplicates and re-fetch; dedup as a last resort.
        let mut items = Vec::new();
        for attempt in 0..3 {
            items.clear();
            let mut after: Option<String> = None;
            loop {
                let d = self
                    .graphql(ITEMS_QUERY, json!({"org": org, "num": num, "after": after}))
                    .await?;
                let conn = &d["repositoryOwner"]["projectV2"]["items"];
                for n in conn["nodes"].as_array().into_iter().flatten() {
                    items.push(parse_item(n));
                }
                if conn["pageInfo"]["hasNextPage"].as_bool() == Some(true) {
                    after = s(&conn["pageInfo"], "endCursor");
                } else {
                    break;
                }
            }
            if crate::model::dedup_items(&mut items) == 0 || attempt == 2 {
                break;
            }
        }

        // the repositories of the issues, and those linked to the project (a new,
        // empty project knows only these: new issues go there)
        let mut repo_names: Vec<String> = items.iter().filter_map(|i| i.repo.clone()).collect();
        repo_names.extend(nodes(p, "repositories").filter_map(|r| s(r, "nameWithOwner")));
        repo_names.sort();
        repo_names.dedup();
        let mut repos = Vec::new();
        for full in repo_names {
            let Some((owner, name)) = full.split_once('/') else { continue };
            let d = self
                .graphql(REPO_QUERY, json!({"owner": owner, "name": name}))
                .await?;
            let r = &d["repository"];
            repos.push(RepoMeta {
                id: s(r, "id").unwrap_or_default(),
                name: full.clone(),
                milestones: nodes(r, "milestones")
                    .map(|m| Milestone {
                        id: s(m, "id").unwrap_or_default(),
                        title: s(m, "title").unwrap_or_default(),
                        open: s(m, "state").as_deref() == Some("OPEN"),
                        number: m["number"].as_u64().unwrap_or(0),
                    })
                    .collect(),
                labels: nodes(r, "labels")
                    .map(|l| LabelDef {
                        id: s(l, "id").unwrap_or_default(),
                        name: s(l, "name").unwrap_or_default(),
                        color: s(l, "color").unwrap_or_default(),
                    })
                    .collect(),
            });
        }

        // Organization issue types (not available for user-owned projects → none).
        let issue_types = self
            .graphql(
                "query($org:String!){organization(login:$org){issueTypes(first:50){nodes{id name color isEnabled}}}}",
                json!({"org": org}),
            )
            .await
            .map(|d| {
                nodes(&d["organization"], "issueTypes")
                    .filter(|t| t["isEnabled"].as_bool() != Some(false))
                    .map(|t| IssueTypeDef {
                        id: s(t, "id").unwrap_or_default(),
                        name: s(t, "name").unwrap_or_default(),
                        color: s(t, "color").unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Project {
            id: s(p, "id").unwrap_or_default(),
            title: s(p, "title").unwrap_or_default(),
            status_field,
            size_field,
            repos,
            items,
            viewer: meta["viewer"]["login"].as_str().unwrap_or("me").to_string(),
            issue_types,
            ..Default::default()
        })
    }

    pub async fn comments(&self, content_id: &str) -> Result<Vec<Comment>> {
        let d = self.graphql(COMMENTS_QUERY, json!({"id": content_id})).await?;
        Ok(nodes(&d["node"], "comments")
            .map(|c| Comment {
                author: c["author"]["login"].as_str().unwrap_or("ghost").to_string(),
                body: s(c, "body").unwrap_or_default(),
                created_at: s(c, "createdAt").unwrap_or_default(),
            })
            .collect())
    }

    /// Runs a CreateIssue op. Returns the real ids and number.
    pub async fn create_issue(&self, op: &RemoteOp) -> Result<Created> {
        let RemoteOp::CreateIssue { repo_id, title, body, milestone_id, issue_type_id, label_ids, project_id, status, after_id, .. } = op else {
            anyhow::bail!("not a CreateIssue op");
        };
        let d = self
            .graphql(
                "mutation($r:ID!,$t:String!,$b:String,$m:ID,$y:ID,$l:[ID!]){createIssue(input:{repositoryId:$r,title:$t,body:$b,milestoneId:$m,issueTypeId:$y,labelIds:$l}){issue{id number url}}}",
                json!({"r": repo_id, "t": title, "b": body, "m": milestone_id, "y": issue_type_id, "l": label_ids}),
            )
            .await?;
        let issue = &d["createIssue"]["issue"];
        let content_id = s(issue, "id").ok_or_else(|| anyhow::anyhow!("createIssue returned no id"))?;
        let number = issue["number"].as_u64().unwrap_or(0);
        let url = s(issue, "url").unwrap_or_default();
        let d = self
            .graphql(
                "mutation($p:ID!,$c:ID!){addProjectV2ItemById(input:{projectId:$p,contentId:$c}){item{id}}}",
                json!({"p": project_id, "c": content_id}),
            )
            .await?;
        let item_id = s(&d["addProjectV2ItemById"]["item"], "id")
            .ok_or_else(|| anyhow::anyhow!("issue #{number} created, but adding it to the project failed"))?;
        if let Some((field, option)) = status {
            self.execute(&RemoteOp::SetSelect {
                project_id: project_id.clone(),
                item_id: item_id.clone(),
                field_id: field.clone(),
                option_id: Some(option.clone()),
            })
            .await?;
        }
        self.execute(&RemoteOp::Move { project_id: project_id.clone(), item_id: item_id.clone(), after_id: after_id.clone(), before_id: None })
            .await?;
        Ok(Created { item_id, content_id, number, url, key: None, item: None })
    }

    pub async fn execute(&self, op: &RemoteOp) -> Result<()> {
        if let RemoteOp::SetVersions { .. } = op {
            anyhow::bail!("GitHub has no version lists");
        }
        if let RemoteOp::SetAssignee { .. } = op {
            anyhow::bail!("assigning isn't supported for GitHub yet");
        }
        if let RemoteOp::Transition { .. } = op {
            anyhow::bail!("GitHub has no workflow transitions (the Status field is set instead)");
        }
        if let RemoteOp::SetMilestoneOpen { repo, number, open } = op {
            let state = if *open { "open" } else { "closed" };
            return self
                .rest_patch(&format!("repos/{repo}/milestones/{number}"), json!({ "state": state }))
                .await;
        }
        let (q, v) = match op {
            RemoteOp::SetSelect { project_id, item_id, field_id, option_id: Some(opt) } => (
                "mutation($p:ID!,$i:ID!,$f:ID!,$o:String!){updateProjectV2ItemFieldValue(input:{projectId:$p,itemId:$i,fieldId:$f,value:{singleSelectOptionId:$o}}){clientMutationId}}",
                json!({"p": project_id, "i": item_id, "f": field_id, "o": opt}),
            ),
            RemoteOp::SetSelect { project_id, item_id, field_id, option_id: None } => (
                "mutation($p:ID!,$i:ID!,$f:ID!){clearProjectV2ItemFieldValue(input:{projectId:$p,itemId:$i,fieldId:$f}){clientMutationId}}",
                json!({"p": project_id, "i": item_id, "f": field_id}),
            ),
            RemoteOp::SetMilestone { content_id, is_pr: false, milestone_id } => (
                "mutation($id:ID!,$m:ID){updateIssue(input:{id:$id,milestoneId:$m}){clientMutationId}}",
                json!({"id": content_id, "m": milestone_id}),
            ),
            RemoteOp::SetMilestone { content_id, is_pr: true, milestone_id } => (
                "mutation($id:ID!,$m:ID){updatePullRequest(input:{pullRequestId:$id,milestoneId:$m}){clientMutationId}}",
                json!({"id": content_id, "m": milestone_id}),
            ),
            RemoteOp::SetIssueType { content_id, type_id } => (
                "mutation($id:ID!,$t:ID){updateIssueIssueType(input:{issueId:$id,issueTypeId:$t}){clientMutationId}}",
                json!({"id": content_id, "t": type_id}),
            ),
            RemoteOp::AddLabels { content_id, label_ids } => (
                "mutation($id:ID!,$l:[ID!]!){addLabelsToLabelable(input:{labelableId:$id,labelIds:$l}){clientMutationId}}",
                json!({"id": content_id, "l": label_ids}),
            ),
            RemoteOp::RemoveLabels { content_id, label_ids } => (
                "mutation($id:ID!,$l:[ID!]!){removeLabelsFromLabelable(input:{labelableId:$id,labelIds:$l}){clientMutationId}}",
                json!({"id": content_id, "l": label_ids}),
            ),
            RemoteOp::SetClosed { content_id, is_pr: false, closed: true, not_planned } => (
                "mutation($id:ID!,$r:IssueClosedStateReason!){closeIssue(input:{issueId:$id,stateReason:$r}){clientMutationId}}",
                json!({"id": content_id, "r": if *not_planned { "NOT_PLANNED" } else { "COMPLETED" }}),
            ),
            RemoteOp::SetClosed { content_id, is_pr: false, closed: false, .. } => (
                "mutation($id:ID!){reopenIssue(input:{issueId:$id}){clientMutationId}}",
                json!({"id": content_id}),
            ),
            RemoteOp::SetClosed { content_id, is_pr: true, closed: true, .. } => (
                "mutation($id:ID!){closePullRequest(input:{pullRequestId:$id}){clientMutationId}}",
                json!({"id": content_id}),
            ),
            RemoteOp::SetClosed { content_id, is_pr: true, closed: false, .. } => (
                "mutation($id:ID!){reopenPullRequest(input:{pullRequestId:$id}){clientMutationId}}",
                json!({"id": content_id}),
            ),
            RemoteOp::Move { project_id, item_id, after_id, .. } => (
                "mutation($p:ID!,$i:ID!,$a:ID){updateProjectV2ItemPosition(input:{projectId:$p,itemId:$i,afterId:$a}){clientMutationId}}",
                json!({"p": project_id, "i": item_id, "a": after_id}),
            ),
            RemoteOp::UpdateText { content_id, is_pr: false, title, body } => (
                "mutation($id:ID!,$t:String!,$b:String!){updateIssue(input:{id:$id,title:$t,body:$b}){clientMutationId}}",
                json!({"id": content_id, "t": title, "b": body}),
            ),
            RemoteOp::UpdateText { content_id, is_pr: true, title, body } => (
                "mutation($id:ID!,$t:String!,$b:String!){updatePullRequest(input:{pullRequestId:$id,title:$t,body:$b}){clientMutationId}}",
                json!({"id": content_id, "t": title, "b": body}),
            ),
            RemoteOp::SetMilestoneOpen { .. } | RemoteOp::SetVersions { .. } | RemoteOp::SetAssignee { .. } | RemoteOp::Transition { .. } => unreachable!(),
            RemoteOp::CreateIssue { .. } => anyhow::bail!("CreateIssue must go through create_issue"),
            RemoteOp::AddComment { content_id, body } => (
                "mutation($id:ID!,$b:String!){addComment(input:{subjectId:$id,body:$b}){clientMutationId}}",
                json!({"id": content_id, "b": body}),
            ),
        };
        self.graphql(q, v).await.map(|_| ())
    }
}

fn parse_item(n: &Value) -> Item {
    let c = &n["content"];
    let kind = match n["type"].as_str() {
        Some("ISSUE") => Kind::Issue,
        Some("PULL_REQUEST") => Kind::PullRequest,
        Some("DRAFT_ISSUE") => Kind::Draft,
        _ => Kind::Other,
    };
    let mut status = None;
    let mut size = None;
    for fv in nodes(n, "fieldValues") {
        match fv["field"]["name"].as_str() {
            Some("Status") => status = s(fv, "name"),
            Some("Size") => size = s(fv, "name"),
            _ => {}
        }
    }
    let state = s(c, "state");
    let closed = matches!(state.as_deref(), Some("CLOSED") | Some("MERGED"));
    let state_reason = if state.as_deref() == Some("MERGED") {
        Some("MERGED".into())
    } else {
        s(c, "stateReason")
    };
    let sub = &c["subIssuesSummary"];
    Item {
        id: s(n, "id").unwrap_or_default(),
        content_id: s(c, "id"),
        kind,
        number: c["number"].as_u64(),
        title: s(c, "title").unwrap_or_else(|| "(redacted)".into()),
        body: s(c, "body").unwrap_or_default(),
        url: s(c, "url"),
        repo: c["repository"]["nameWithOwner"].as_str().map(String::from),
        closed,
        state_reason,
        milestone: c["milestone"]["title"].as_str().map(String::from),
        issue_type: s(&c["issueType"], "name"),
        labels: nodes(c, "labels")
            .map(|l| Label {
                name: s(l, "name").unwrap_or_default(),
                color: s(l, "color").unwrap_or_default(),
            })
            .collect(),
        assignees: nodes(c, "assignees").filter_map(|a| s(a, "login")).collect(),
        author: c["author"]["login"].as_str().map(String::from),
        status,
        size,
        parent: c["parent"]["number"]
            .as_u64()
            .map(|num| (num, s(&c["parent"], "title").unwrap_or_default())),
        sub_issues: match (sub["completed"].as_u64(), sub["total"].as_u64()) {
            (Some(done), Some(total)) if total > 0 => Some((done as u32, total as u32)),
            _ => None,
        },
        comment_count: c["comments"]["totalCount"].as_u64().unwrap_or(0) as u32,
        updated_at: s(c, "updatedAt").unwrap_or_default(),
        created_at: s(c, "createdAt").unwrap_or_default(),
        key: None,
        priority: None,
        versions: Vec::new(),
        status_name: None,
        rank: None,
    }
}

/// One GitHub organization project (v2) as a `Backend`.
pub struct GitHub {
    client: Client,
    org: String,
    number: i64,
}

impl GitHub {
    pub fn new(client: Client, org: String, number: i64) -> Self {
        Self { client, org, number }
    }
}

impl Backend for GitHub {
    fn name(&self) -> String {
        format!("{}/projects/{}", self.org, self.number)
    }
    fn cache_key(&self) -> String {
        // Same file names as before the Backend trait existed.
        format!("{}-{}", self.org, self.number)
    }
    fn load(&self) -> BoxFut<'_, Project> {
        Box::pin(self.client.load_project(&self.org, self.number))
    }
    fn comments<'a>(&'a self, content_id: &'a str) -> BoxFut<'a, Vec<Comment>> {
        Box::pin(self.client.comments(content_id))
    }
    fn create_issue<'a>(&'a self, op: &'a RemoteOp) -> BoxFut<'a, Created> {
        Box::pin(self.client.create_issue(op))
    }
    fn create_milestone<'a>(&'a self, repo: &'a str, title: &'a str, due: Option<&'a str>) -> BoxFut<'a, Milestone> {
        Box::pin(self.client.create_milestone(repo, title, due))
    }
    fn execute<'a>(&'a self, op: &'a RemoteOp) -> BoxFut<'a, ()> {
        Box::pin(self.client.execute(op))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A made-up setup answer: the repository's linked project first, the owner's own
    /// after it, closed ones left out; a user works like an organization.
    #[test]
    fn setup_info_from_answer() {
        let d = json!({
            "repositoryOwner": { "id": "U_1", "login": "someone", "projectsV2": { "nodes": [
                { "number": 1, "title": "Ideas", "closed": false, "public": true },
                { "number": 2, "title": "Old", "closed": true, "public": false },
                { "number": 3, "title": "Tool board", "closed": false, "public": false } ] } },
            "repository": { "id": "R_1", "projectsV2": { "nodes": [
                { "number": 3, "title": "Tool board", "closed": false, "public": false, "owner": { "login": "someone" } } ] } }
        });
        let i = setup_info_from(&d, "someone");
        assert_eq!((i.owner_id.as_str(), i.repo_id.as_deref()), ("U_1", Some("R_1")));
        let got: Vec<(i64, bool, bool)> = i.projects.iter().map(|p| (p.number, p.linked, p.public)).collect();
        assert_eq!(got, vec![(3, true, false), (1, false, true)]);
        // no repository asked for
        let d = json!({ "repositoryOwner": { "id": "O_1", "login": "example-org", "projectsV2": { "nodes": [] } } });
        let i = setup_info_from(&d, "example-org");
        assert!(i.repo_id.is_none() && i.projects.is_empty());
    }
}
