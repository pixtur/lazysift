use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

pub struct Client {
    http: reqwest::Client,
    token: String,
}

/// Remote mutations. Executed sequentially by the sync worker.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum RemoteOp {
    /// Create an issue, add it to the project, set its status and position.
    /// `temp_item` / `temp_content` are local placeholder ids; later ops may use
    /// them and are translated by the worker once the issue exists.
    CreateIssue {
        temp_item: String,
        temp_content: String,
        repo_id: String,
        title: String,
        body: String,
        milestone_id: Option<String>,
        issue_type_id: Option<String>,
        label_ids: Vec<String>,
        project_id: String,
        /// (field id, option id)
        status: Option<(String, String)>,
        after_id: Option<String>,
    },
    SetSelect {
        project_id: String,
        item_id: String,
        field_id: String,
        option_id: Option<String>,
    },
    SetMilestone {
        content_id: String,
        is_pr: bool,
        milestone_id: Option<String>,
    },
    /// Organization issue type (None clears it). Issues only.
    SetIssueType {
        content_id: String,
        type_id: Option<String>,
    },
    AddLabels {
        content_id: String,
        label_ids: Vec<String>,
    },
    RemoveLabels {
        content_id: String,
        label_ids: Vec<String>,
    },
    SetClosed {
        content_id: String,
        is_pr: bool,
        closed: bool,
        not_planned: bool,
    },
    Move {
        project_id: String,
        item_id: String,
        after_id: Option<String>,
    },
    UpdateText {
        content_id: String,
        is_pr: bool,
        title: String,
        body: String,
    },
    AddComment {
        content_id: String,
        body: String,
    },
    /// GraphQL can't close milestones; this goes through REST.
    SetMilestoneOpen {
        repo: String,
        number: u64,
        open: bool,
    },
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
  organization(login:$org){ projectV2(number:$num){ id title
    fields(first:50){ nodes{ __typename
      ... on ProjectV2FieldCommon{ id name }
      ... on ProjectV2SingleSelectField{ options{ id name } } } } } } }"#;

const ITEMS_QUERY: &str = r#"
query($org:String!,$num:Int!,$after:String){
  organization(login:$org){ projectV2(number:$num){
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
        } } } } } }"#;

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
            .header("User-Agent", "lazysift")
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
            .header("User-Agent", "lazysift")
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
            .header("User-Agent", "lazysift")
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

    pub async fn load_project(&self, org: &str, num: i64) -> Result<Project> {
        let meta = self
            .graphql(META_QUERY, json!({"org": org, "num": num}))
            .await?;
        let p = &meta["organization"]["projectV2"];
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
                let conn = &d["organization"]["projectV2"]["items"];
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

        let mut repo_names: Vec<String> = items.iter().filter_map(|i| i.repo.clone()).collect();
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
        self.execute(&RemoteOp::Move { project_id: project_id.clone(), item_id: item_id.clone(), after_id: after_id.clone() })
            .await?;
        Ok(Created { item_id, content_id, number, url })
    }

    pub async fn execute(&self, op: &RemoteOp) -> Result<()> {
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
            RemoteOp::Move { project_id, item_id, after_id } => (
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
            RemoteOp::SetMilestoneOpen { .. } => unreachable!(),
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
    }
}

/// Result of creating an issue.
#[derive(Clone, Debug)]
pub struct Created {
    pub item_id: String,
    pub content_id: String,
    pub number: u64,
    pub url: String,
}

impl RemoteOp {
    /// Replace placeholder ids (from issues created earlier in this session) by real ones.
    pub fn translate(self, ids: &std::collections::HashMap<String, String>) -> RemoteOp {
        if ids.is_empty() {
            return self;
        }
        fn walk(v: &mut Value, ids: &std::collections::HashMap<String, String>) {
            match v {
                Value::String(s) => {
                    if let Some(real) = ids.get(s.as_str()) {
                        *s = real.clone();
                    }
                }
                Value::Array(a) => a.iter_mut().for_each(|x| walk(x, ids)),
                Value::Object(o) => o.values_mut().for_each(|x| walk(x, ids)),
                _ => {}
            }
        }
        let Ok(mut v) = serde_json::to_value(&self) else { return self };
        walk(&mut v, ids);
        serde_json::from_value(v).unwrap_or(self)
    }
}
