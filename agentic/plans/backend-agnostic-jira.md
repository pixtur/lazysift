# Plan: backend-agnostic lazysift, with Jira as the second backend

Status: **Stage 0 in progress** (config file and `Backend` trait done) · last updated 2026-12-11

## Goal

Use lazysift with Jira as well as GitHub Projects. The first target is a self-hosted Jira
Data Center with a very large instance (100k+ issues). Only a small scope of it (a few
hundred to a few thousand issues, one project, a few issue types and components)
matters to the user. Board ranking (manual order) is the most important feature.

Real values of the user's installation (project key, components, host) are kept in
the git-ignored `CLAUDE.local.md`. This plan and everything in the repo use placeholders
(`PROJ`, `Frontend`, `jira.example.com`). See rule 2 in `CLAUDE.md`.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Configuration | `.lazysift.toml` (committed in the user's own project) plus `.lazysift.local.toml` (personal, git-ignored). Both are found by searching upward from the current folder. | Settings are shared with the team. Personal overrides and switches like `writes.enabled` stay private. |
| Tokens | Never in a config file. Jira: env `JIRA_TOKEN`, otherwise `~/.config/lazysift/jira-token`. GitHub: unchanged. | Config files get committed. |
| No config file | lazysift behaves exactly as today (GitHub, `ORG NUMBER` arguments). | No breaking change for existing users. |
| Scope | One JQL query. It defines what is loaded **and** what may be edited. lazysift appends its own `ORDER BY Rank` (an `ORDER BY` in the config is removed). | Keeps lazysift away from the rest of a huge instance. |
| Loaded fields | Only the fields lazysift uses (search parameter `fields=`). | Large instances have many custom fields. |
| Jira flavour | Data Center first: REST API v2, Bearer personal access token, text in wiki markup. Cloud (basic auth, ADF text) later, if needed. | That's the installation the work is for. |
| Order | Jira **Rank**, via `PUT /rest/agile/1.0/issue/rank` with `rankAfterIssue` / `rankBeforeIssue`. | Same "place after X" operation as GitHub's project order. |
| Milestone panel | Configurable field. Default for Jira: **Fix Version** (released = closed). Sprint can come later. | The first target uses Fix Versions. Other projects use sprints. |
| Several Fix Versions | The list shows all of them. Setting one with `m` replaces them all. | The lazysift model has one milestone per issue. |
| Status | Jira statuses can only be changed by workflow **transitions**. `d` / `x` pick a transition into the *Done* status category, chosen by category, not by name. | Workflows differ per issue type, and status names may be translated. |
| Components | Their own sidebar panel when the backend has them. | Components are often part of the scope. |
| Issue keys | When every issue in scope is from one project, the list shows only the number. The full key appears in the detail panel and when copying. | Saves width. |
| Creating issues | Defaults from the config (`[jira.create]`: type, component), overridden by active filters. A new issue must match the scope. | Otherwise it falls out of scope and disappears after the next refresh. |

## Stages

Each stage ends with a working, tested state. Writes are enabled one stage at a time,
and **only when the user says so**. The safety guards in `CLAUDE.md` (*Remote writes*)
apply from the first write.

### Stage 0: config file and read-only Jira

- [x] Config loading: search upward, merge `.local`, validate, clear error messages.
      GitHub reads `org` / `project` from it as an alternative to the arguments.
      `--show-config` prints the result. A `[jira]` config is validated and then refused.
      (`src/config.rs`; `deny_unknown_fields`, so typos are errors.)
- [x] `Backend` trait (`src/backend.rs`: `load`, `comments`, `create_issue`,
      `create_milestone`, `execute`, `name`, `cache_key`). GitHub moved behind it with no
      change in behavior. Cache file names unchanged (`ORG-NUMBER`). Verified with the
      live GitHub load test.
      **Deferred on purpose:** model fields keep their GitHub names (a Jira Fix Version
      is stored as `milestone`; `content_id` is an opaque backend id), and `RemoteOp`
      still carries GitHub ids. Renaming touches 100+ places and helps nothing while
      Jira is read-only. Revisit in Stage 1, when Jira needs its first `RemoteOp`.
- [ ] Jira client, **GET only**: `serverInfo`, `myself`, search (paged, `fields=`),
      project metadata (versions, components, issue types, statuses), comments.
- [ ] Wiki markup → the existing markdown renderer, for the detail panel.
- [ ] Every editing key reports "read-only" for Jira.
- [ ] Tests with anonymized sample responses (made-up keys and names).
- [ ] README: Jira setup (token, config file), with placeholder names only.

### Stage 1: the first write, the title of one allowlisted issue

- [ ] Write guards: `writes.enabled`, allowlists of issues and fields, scope check,
      `updated` check, session limit, journal, stop on first error, dry run.
- [ ] Change the sync worker so it stops at the first error (for every backend, or at least Jira).
- [ ] `PUT /rest/api/2/issue/{key}` with only `{"fields": {"summary": …}}`, then
      read the issue again and verify the change.
- [ ] Tested by the user on one test ticket created by hand.

### Stage 2: Rank

- [ ] Moves in the list, including moves inside a filtered list and group moves.
- [ ] Confirmation when a single action ranks more than a few issues.

### Stage 3: labels and Fix Version

### Stage 4: comments

### Stage 5: status transitions (`d`, `x`, status panel)

- [ ] Load transitions per issue (`/transitions`). Never guess a transition id.
- [ ] Handle transitions that need a screen or a required field: refuse with a message.

### Stage 6: descriptions (markdown → wiki markup)

## Open questions

- Will Jira **Cloud** be needed at all? If so: basic auth with email and token, ADF text,
  and `/rest/api/3/search/jql` paging.
- Refresh: reload everything (fine for a few thousand issues), or only what changed (`updated >= …`)?
- Does the company certificate (internal CA) work with the current TLS setup of `reqwest`?
  Check during Stage 0.
- Undo for Jira: replaying the old value works for fields and Rank. For transitions it
  may not, because the workflow may not allow going back.
