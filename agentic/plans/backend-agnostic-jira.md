# Plan: backend-agnostic lazyissue, with Jira as the second backend

Status: **Stage 0 done**, accepted · **Stage 1 done** (title writes, tested live) · **Stage 2 done** (rank, tested live) · **Stage 3 built** (milestone + paired version, labels) · next: the user tests it, then Stage 4 · last updated 2026-12-11

## Goal

Use lazyissue with Jira as well as GitHub Projects. The first target is a self-hosted Jira
Data Center with a very large instance (100k+ issues). Only a small scope of it (a few
hundred to a few thousand issues, one project, a few issue types and components)
matters to the user. Board ranking (manual order) is the most important feature.

Real values of the user's installation (project key, components, host) are kept in
the git-ignored `CLAUDE.local.md`. This plan and everything in the repo use placeholders
(`PROJ`, `Frontend`, `jira.example.com`). See rule 2 in `CLAUDE.md`.

Open ideas and next steps live in the project's GitHub issues
(<https://github.com/pixtur/lazyissue/issues>); this plan keeps the decisions and what
was built. Jira items there: [#11](https://github.com/pixtur/lazyissue/issues/11), [#12](https://github.com/pixtur/lazyissue/issues/12), [#13](https://github.com/pixtur/lazyissue/issues/13), Sprint as
milestone [#20](https://github.com/pixtur/lazyissue/issues/20), label colors [#21](https://github.com/pixtur/lazyissue/issues/21), Jira Cloud [#19](https://github.com/pixtur/lazyissue/issues/19), links
[#4](https://github.com/pixtur/lazyissue/issues/4).

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Configuration | `.lazyissue.toml` (committed in the user's own project) plus `.lazyissue.local.toml` (personal, git-ignored). Both are found by searching upward from the current folder. | Settings are shared with the team. Personal overrides and switches like `writes.enabled` stay private. |
| Tokens | Never in a config file. Jira: env `JIRA_TOKEN`, otherwise `~/.config/lazyissue/jira-token`. GitHub: unchanged. | Config files get committed. |
| No config file | lazyissue behaves exactly as today (GitHub, `ORG NUMBER` arguments). | No breaking change for existing users. |
| Scope | One JQL query. It defines what is loaded **and** what may be edited. lazyissue appends its own `ORDER BY Rank` (an `ORDER BY` in the config is removed). | Keeps lazyissue away from the rest of a huge instance. |
| Loaded fields | Only the fields lazyissue uses (search parameter `fields=`). | Large instances have many custom fields. |
| Jira flavour | Data Center first: REST API v2, Bearer personal access token, text in wiki markup. Cloud (basic auth, ADF text) later, if needed. | That's the installation the work is for. |
| Order | Jira **Rank**, via `PUT /rest/agile/1.0/issue/rank` with `rankAfterIssue` / `rankBeforeIssue`. | Same "place after X" operation as GitHub's project order. |
| Milestone panel | Configurable field. Default for Jira: **Fix Version** (released = closed). Sprint can come later. An optional regex (`milestone_pattern`) limits which versions the panel shows. Other versions appear only in the detail panel. | The first target uses Fix Versions, with two naming schemes for the same cycle (release and planning increment). Other projects use sprints. |
| Several Fix Versions | An issue matches a milestone entry if any of its versions does. `m` replaces only the versions that match `milestone_pattern` and keeps the others. An optional regex rewrite (`companion`) also sets a paired version (e.g. `2025.REL07.1` → `R25.07`). | Most issues of the first target have one version of each scheme. Replacing all of them would delete the other scheme. |
| Status shown | Based on the **board columns** of one configured board (`[jira.board] id`), not on raw statuses. The status panel lists the columns in board order, plus "Off board" for statuses the board doesn't show. Each column has a **role**: `muted`, `active`, `done` or `closed`. The role sets the color. Default role: from the Jira status category. No status icons: the list's status sections name the column, the role colors carry the rest (icons were tried and dropped as noise). | Columns are how the team sees its work. Many raw statuses map to one column, and many issues sit in statuses the board doesn't show. |
| Closed | An issue is closed if its column has the role `closed`, or if it's off the board and `off_board = "closed"`. Default without a board: the Jira *Done* category. The State panel's *Open* / *Closed* use this. | Jira's *Done* category can include review columns that the team still works in. |
| Mismatch | No "Mismatch" entry for Jira. | Resolution is set too inconsistently to compare with status. |
| Status changes | Jira statuses can only be changed by workflow **transitions**. `d` / `x` pick a transition into a column with the right role, chosen by role and category, never by name. | Workflows differ per issue type, and status names may be translated. |
| Components | A sidebar panel only when the config enables it. | Useful only when components vary within the scope. |
| List columns | Configurable list: `[list] columns = ["status", "type", "priority", "key", "title", "assignee", "labels"]`. The default per backend matches today's GitHub list. | Teams care about different fields. |
| Size | Not shown for Jira unless `fields.size` is set. | Estimates are often not maintained. |
| Priority | An icon by Jira's priority order: the highest ones stand out (`‼`, `↑`), the middle one stays blank, the lowest are dimmed (`↓`). Optional icon per priority name in the config. | Most issues are "medium", and an icon on each would be noise. |
| Assignee | Colored initials, like lazygit authors, without an arrow. Handles `Last, First (…)` display names. On a clash, a third letter (`MaZ` / `MiZ`). The color is derived from the initials, so two accounts of one person share it. Optional `[people]` alias table (usually in `.lazyissue.local.toml`). | Company Jiras often have several accounts per person and similar names. |
| Labels | One muted color for all labels. Later: highlight a configured few. | Jira labels have no colors, and there can be 100+. |
| Icons | Unicode shapes and Nerd Font glyphs in subdued colors, never emoji. ASCII fallback with `GP_NO_ICONS=1`. | Emoji are double width and loud. |
| Issue keys | When every issue in scope is from one project, the list shows only the number. The full key appears in the detail panel and when copying. | Saves width. |
| Creating issues | Defaults from the config (`[jira.create]`: type, component), overridden by active filters. A new issue must match the scope. | Otherwise it falls out of scope and disappears after the next refresh. |

## General code, specific config

Rule 6 in `CLAUDE.md`. Everything specific to one installation (column names, version
schemes, people, colors per column) lives in that project's `.lazyissue.toml`. lazyissue
contains only the mechanisms (roles, regex filter, regex rewrite, alias table) and
defaults derived from Jira's metadata. Example with made-up names:

```toml
[list]
columns = ["status", "type", "priority", "key", "title", "assignee", "labels"]

[jira.board]
id = 100
off_board = "closed"

[jira.board.columns]       # role per column; others: from the status category
"Ideas"     = "muted"
"On hold"   = "muted"
"Selected"  = "active"
"Doing"     = "active"
"Testing"   = "done"
"Shipped"   = "closed"

[jira.fields]
milestone = "fixVersions"
milestone_pattern = '^\d{4}\.REL\d{2}\.\d+$'
companion = { match = '^\d{2}(\d{2})\.REL(\d{2})\.\d+$', set = 'R$1.$2' }
```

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
- [x] Jira client, **GET only**: `serverInfo`, `myself`, search (paged, `fields=`),
      project metadata (versions, components, issue types, statuses, priorities),
      board configuration (`/rest/agile/1.0/board/{id}/configuration`: columns with
      their status ids), comments.
- [x] Config: `[jira.board]` (id, column roles, `off_board`), `milestone_pattern`,
      `[list] columns`, `[people]`. Warnings for names the board or project doesn't have.
- [x] Mapping to the model: status → board column and role, closed, versions filtered by
      the pattern, assignee initials, priority rank.
- [x] List: configurable columns. New columns: status (shape and role color), priority,
      assignee (initials). The key shows only the number when all issues share a project.
- [x] Status panel: board columns in order, plus "Off board".
- [x] Wiki markup → the existing markdown renderer, for the detail panel.
- [x] Every editing key reports "read-only" for Jira.
- [x] Tests with sample responses for **two made-up projects** with different columns,
      versions and priorities (rule 6). No real responses in the repo.
- [x] README: Jira setup (token, config file), with placeholder names only.

Notes from Stage 0:
- `src/jira.rs` (client + `build_project`), `src/wiki.rs`, `src/people.rs`.
- Read-only is enforced three times: a list of allowed keys (anything else is refused),
  a refusal in `apply_group` / `send_op`, and a backend whose write methods only
  return errors. Tested in `read_only_refuses_every_edit_key`.
- `milestone` is the highest version matching `milestone_pattern`. An issue with two
  matching versions is filtered under the higher one only ("matches any" is not built).
- Comments are not counted while loading (too heavy); they load when an issue is focused.
- Live check: `LS_LIVE_JIRA=<folder with .lazyissue.toml> cargo test --release live_jira -- --nocapture`.
  First target: ~900 issues in ~1.3 s, rustls TLS works.
- `companion` is used by Stage 3 (milestone writes).

### Read-only follow-ups (from the user's first use)

Accepted by the user on 2026-12-11. The open items moved to GitHub issues (2026-12-12).

- [x] Comment count from the loaded comments; single counts in the milestone panel;
      "No milestone" / "No version"; search covers
      descriptions, highlights matches, shows the match count; frame color per mode.
- [x] **Status sections:** with Status *All*, the list is split into one foldable section
      per column (`RowRef::Section`; `Space` / `Enter` / click folds; muted and closed start
      folded; remembered in the UI state; all open while searching), rank order inside.
      Separators show inside the section of the issue they are attached to.
      Column order (status panel and sections): role (active, done, muted, closed), then
      closest to done first; `[jira.board] section_order` overrides. The status icons
      (per row, panel, headers; `[jira.board.icons]`) were dropped with the sections:
      the headers name the column, so the icons were noise. Moving issues across sections (= a status change) comes with Stage 5;
      until then, moves inside sections only once ranking (Stage 2) exists.
- [ ] Searching comments on demand: [#14](https://github.com/pixtur/lazyissue/issues/14).
- [x] Detail panel: wrapped lines of list items (`1.`, `•`) continue indented under the
      item's text, not at the left margin (hanging indent).
- [ ] Wiki → markdown, `{*}` shows as `{**}`: [#15](https://github.com/pixtur/lazyissue/issues/15).
- [ ] Image previews or a key for attachments: [#16](https://github.com/pixtur/lazyissue/issues/16).

### Incremental refresh (read-only, done 2026-12-11)

- [x] `Backend::poll(minutes, keys)` (Jira only): `(scope) AND updated >= -Nm` every 10 s
      (window = since the last success + margin), the keys of the whole scope every 2 min.
      Measured on the first target: ~2 KB / 0.1 s per poll when nothing changed, the key
      list ~230 KB / 0.2 s; a full load ~2.8 MB / 1.3 s.
- [x] Merged in place (order and cursor stay); new or vanished issues, more than 100
      changes, or a pause of over 10 min → full reload. Nothing merges while own changes
      are in flight. The write guard learns a remote version only once it is merged
      (`Backend::merged`).
- [x] Rows that differ from what was shown flash (sapphire, 2 s), after a poll, a full
      reload, and at startup. Own changes don't flash (compared by visible fields, not `updated`).
- [x] Footer: `⚠ offline · 2m` for connection errors (reqwest "error sending request", DNS,
      timeouts), `⚠ sync error` for error answers; cleared by the next success. While
      offline the 10 s poll keeps trying.
- [x] A rank change **does** update `updated` (Jira, also in its own web UI; seen in the
      journal of the first live rank writes). So the poll sees reorders by others:
      items carry the board's rank value (`Item::rank`, LexoRank strings sort like
      Jira), and a changed rank moves the issue to its place. Own moves are already in
      place: no flash. Downside: every move changes `updated` for everyone (as on the board).
- [x] A rank move can change the rank values of *other* issues too, without `updated`
      (seen live: an issue landed one place off, in the group above). So when a refresh
      brings a changed rank, the backend also fetches the rank values of all issues
      (`Delta::ranks`, ~1 s) and the app sorts by them; never by stale local values.

### Stage 1: the first write, the title of one allowlisted issue

- [x] Write guards: `[jira.writes]` (only in `.lazyissue.local.toml`, an error in the shared
      file): `enabled` (off), `dry_run` (on), allowlists `issues` and `fields` (only
      `title`), `session_limit` (5), `per_minute` (3, then the app asks y/n).
      The app allows only `r` on an allowlisted issue (checked before the local change)
      and refuses description changes. The backend checks again, then: loaded in this
      session, description unchanged, scope query `key = X AND (scope)`, `updated` and
      title unchanged, journal (`~/.local/share/lazyissue/jira-journal.jsonl`, fsync)
      before sending, dry run stops there.
- [x] The sync worker (`app::sync_worker`, all backends) stops at the first error: later
      ops get `NOT_SENT` until a reload clears the flag.
- [x] `PUT /rest/api/2/issue/{key}` with only `{"fields": {"summary": …}}` (`Client::put_summary`,
      the client's only write), then the issue is read back and verified.
- [x] Confirmation for actions on many issues: not reachable (a rename touches one issue);
      required from Stage 2 (rank moves of a selection).
- [x] Tested by the user on one test ticket (2026-12-11): dry run (journal entry, nothing
      sent, `updated` unchanged), then live (title changed, journal `sending` + `verified`,
      only `summary` in the request, description untouched).

### Stage 2: Rank

- [x] Moves in the list, including moves inside a filtered list and group moves:
      `RemoteOp::Move` (+ `before_id` for the top), `PUT /rest/agile/1.0/issue/rank` with
      one issue and `rankAfterIssue` / `rankBeforeIssue` and the board's rank field
      (`Client::put_rank`). Same guards as titles; field `rank` on the allowlist.
      Verified by reading both issues in rank order; the journal notes whether
      `updated` changed (the open question of the incremental refresh).
- [x] Status sections: neighbours from the own section only (`placements`), the first
      issue of a section goes before the next one; a move across a header is refused
      (that is a status change, Stage 5).
- [x] Confirmation when a single action changes more than `CONFIRM_OVER` (3) issues,
      naming them. Undo (`u`) allowed; its changes pass the same checks.
- [x] Tested by the user (2026-12-11): dry run, then three live moves of the test ticket,
      each verified.
- [x] The user widened the allowlist (2026-12-11): `issues = ["*"]` = every issue inside
      the scope (the scope query before each write keeps it there). Fields stay explicit.

### Stage 3: labels and Fix Version

- [x] `m` / `M` / `<` / `>` replace only versions matching `milestone_pattern`, and their
      paired versions (`companion`); the new milestone's pair is added; other versions stay
      (`jira::versions_after`, pure, tested with two made-up schemes). A version missing in
      Jira refuses the change (lazyissue never creates versions). The detail panel shows
      the paired version under *Versions*; the confirmation (over 3 issues) names them.
- [x] The app turns a `Milestone` change into `Versions { milestone, to: full list }`
      (`Backend::versions_after`), so undo restores the exact list. `RemoteOp::SetVersions`
      carries names to add and remove.
- [x] Labels: `AddLabels` / `RemoveLabels` (names), existing labels only, no spaces.
- [x] `write_list`: same guards as titles; `PUT /issue/{key}` with `update` add/remove
      verbs only (values others set meanwhile stay); read back and compared as a set.
- [x] Live read-only check: 13 of 17 milestones settable; the 4 refused are old releases
      whose paired version doesn't exist.
- [x] Tested by the user (2026-12-11): dry runs, then live label changes.
- [x] Found live: two writes in a row on one issue were refused ("changed since
      loaded"). Jira's search gives `updated` to the second (`.000`), `GET /issue` with
      milliseconds; the snapshot had the latter after an own write. Now `check_current`:
      scope via search, unchanged via `GET /issue`, compared to the second.
- [x] Every write that didn't happen goes to the journal ("not done: reason"); tests
      write a temp journal, never the user's.

### Stage 4: comments

- [x] `c` on an issue with `comments` on the field allowlist; `RemoteOp::AddComment` →
      `write_comment`: allowlist, scope (search), journal, dry run, `POST
      /issue/{key}/comment` with only `body`, read back by id. The issue needn't be
      unchanged (others' edits don't block a comment); the snapshot follows the
      comment's `updated` only if it was current.
- [x] Markdown → wiki (`wiki::to_wiki`), round trip through `to_markdown` tested.
      Never edits or deletes comments.
- [ ] Tested by the user: dry run, then live on the test ticket.

### Stage 4b: assignee (asked for by the user, 2026-12-11)

- [x] `a` (popup: nobody, me, people assigned in the project) and `A` (assign to me /
      unassign; the user's choice: `a` no longer means new issue, no extra `i`); `Change::Assignee` with undo; `RemoteOp::SetAssignee` with the display
      name. The backend maps display name → login from the users seen in the scope
      (assignee, reporter, myself); a display name two logins share is refused.
      `PUT /issue/{key}` with only `fields.assignee`, read back to verify.
- [x] Live read-only check: 23 people known, none ambiguous, the viewer among them.
- [ ] Tested by the user: dry run, then live.

### Stage 4c: creating issues (asked for by the user, 2026-12-11)

Read-only check of a real project (`GET /issue/createmeta/{project}/issuetypes[/{id}]`,
the Data Center API since Jira 9):

- Required for Task and Bug: summary, issue type, project, **reporter**. Everything
  else is optional; priority has a default. The scope's components can be chosen.
- Components, Fix Versions, labels, assignee, priority and description are on the create
  screen. **Rank is not**: the new issue is placed with a rank write afterwards.
- Project-specific custom fields exist but none is required there. Other projects may
  differ: read createmeta at create time and refuse (nothing sent) when a required
  field has no value and no default.

Plan:

- [x] `create` on the field allowlist. Issue allowlists don't apply (no key yet);
      writes stay limited to the project of the scope.
- [x] Fields: type from the filter / `[jira.create] type` / the scope's most used type;
      component from config, else the most used one if every issue in the scope has
      one; summary, reporter = the viewer, description, Fix Version (+ paired), labels
      from the filters. Nothing else is sent. Values no issue in the scope has are
      refused (the issue would fall out).
- [x] Before sending: Jira's create screen for the type: every field sent must be on
      it, every required field sent or defaulted. After: read back, scope search (an
      issue outside the scope is reported), then the rank write below the cursor.
- [x] Journal, dry run, limits; at most 3 at once (the box keeps the text when refused).
- [x] Creates were never on the undo stack; nothing to delete.
- [x] Live read-only preview (`prepare_create`): the fields for the real project as
      expected, with milestone pair and both types.
- [ ] Tested by the user: dry run, then live.

Decided against (user, 2026-12-12): a new-issue form in the detail panel (title,
description and fields such as type, labels, assignee). It has too many side effects
and would lose creating several issues at once (one per line). New issues stay in the
`n` box; fields come from the filters and the config, and are set afterwards with the
usual keys.

### Stage 5: status transitions (`d`, `x`, status panel)

Started with new issues (user, 2026-12-11): Jira creates an issue in the workflow's
first status, often in a backlog column, so it left the section it was created in.

- [x] Allowlist field `status`. `write_transition(key, section)`: allowlist, not the
      off-board section, board column known, scope + unchanged check, already there →
      nothing; `GET /issue/{key}/transitions`, the first of the column's statuses (board
      order) with a direct transition (no board: the status of that name); journal, dry
      run, `POST /issue/{key}/transitions` with only the id; read back.
- [x] Create: the app sends the section around the cursor; after create + rank the issue
      is moved there (if `status` is allowed). The issue is then fetched and mapped like
      a load, and replaces the placeholder; the message names the section it landed in.
- [x] Live read-only check: the transitions into the active columns exist (Backlog →
      To Do among them).
- [ ] `d` / `x` and the status panel for existing issues: [#11](https://github.com/pixtur/lazyissue/issues/11). Load transitions
      per issue (`/transitions`); never guess a transition id.
- [ ] Transitions that need a screen or a required field (e.g. resolution): today they
      fail with Jira's message; first refuse with a clear one: [#12](https://github.com/pixtur/lazyissue/issues/12).

### Stage 6: descriptions (markdown → wiki markup)

[#13](https://github.com/pixtur/lazyissue/issues/13).

## Learned from the first target (read-only checks)

- Jira 11 Data Center. A personal access token with Bearer auth works.
- Scope of ~900 issues: 9 search pages of 100, about 0.45 s each, so a full load takes ~4 s.
- All boards of the team rank by the same `Rank` field. The board configuration names it
  (`ranking.rankCustomFieldId`). Use that, not a field found by name.
- Most issues in scope are closed, in statuses that are not on the board.
- Fix Versions follow two parallel naming schemes. Most issues carry one of each.
- People have two accounts (`First Last` and `Last, First (Company)`). Initials can clash.
- Story points and other estimates are unused, while priority is used.

## Open questions

- Will Jira **Cloud** be needed at all? If so: basic auth with email and token, ADF text,
  and `/rest/api/3/search/jql` paging.
- Refresh: reload everything (fine for a few thousand issues), or only what changed (`updated >= …`)?
- Undo for Jira: replaying the old value works for fields and Rank. For transitions it
  may not, because the workflow may not allow going back.
