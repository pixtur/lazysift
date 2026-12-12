# lazyissue: notes for Claude

lazyissue is a keyboard-driven terminal UI (Rust, ratatui) for sorting and triaging
issues, in the spirit of lazygit. It started with GitHub Projects (v2) and is being made
backend-agnostic so it can also work with Jira. The README is the user manual. Read it
before changing behavior.

**This repository is public.** Everything committed here is readable by anyone.

## Rules

1. **Never commit, push, tag or create a release** unless the user explicitly asks for it
   in the current conversation. Approval for one commit does not cover the next.
   Pushing a `v*` tag triggers `.github/workflows/release.yml`.
2. **No names from private installations.** Never put a real project key, project name,
   component, host name, JQL query, issue, person or company from a user's own Jira or
   GitHub setup into code, docs, tests, fixtures, commit messages or the CHANGELOG.
   Use placeholders: `PROJ`, `PROJ-123`, `Frontend`, `Backend`, `jira.example.com`,
   `example-org`. Real API responses never go into the repo unless they have been anonymized.
3. **Writes to a remote service are dangerous.** lazyissue edits shared trackers that
   other people work in. See [Remote writes](#remote-writes).
4. **Tests never touch the network.** They use fake data built in the test.
5. User-visible changes get an entry under `## [Unreleased]` in `CHANGELOG.md` and,
   where relevant, an update to `README.md`. The version number lives only in `Cargo.toml`.
6. **General code, specific config.** If code would compare against the name of a status,
   board column, version, label, priority, issue type or person, that name belongs in the
   config file. Code compares only against config values and the tracker's general
   metadata (status categories, board column order, priority order). Every setting has a
   default derived from that metadata, so a project without config still works.
   - Special cases become general mechanisms (a role per column, a regex filter, a regex
     rewrite, an alias table), or they are left out. No scripting in the config.
   - Tests use at least two made-up projects with different names (columns, versions,
     priorities). Anything hard-coded for one of them fails with the other.
   - Config values that name something missing in the tracker (a column not on the
     board, an unknown status) produce a warning at startup, not a silent default.

## Build and test

```sh
cargo build --release
cargo test --release
```

Before calling a change finished, it must build without warnings and all tests must pass.

## Concepts

- **Manual order is the remote order.** The list shows the tracker's own ranking
  (GitHub project order, Jira Rank). Moving an issue sends "place after issue X".
  Moves inside a filtered list are placed relative to the visible neighbours. Hidden
  issues keep their place.
- **Groups are local.** Named separators live in the cache folder and are never sent
  to the tracker.
- **Optimistic edits.** An action changes the local model at once, is recorded for undo
  and is queued as a remote operation. The UI never waits for the network.
- **Selection first.** Most actions apply to the selected issues, otherwise to the
  focused one.

## Architecture

| File | Role |
|---|---|
| `src/main.rs` | Argument parsing, terminal setup, event loop, sync worker, external editor |
| `src/app.rs` | `App` state, key handling, filters, ordering, groups, undo. `apply_change` applies a `Change` to the local model |
| `src/ui.rs` | Rendering: sidebar, list, detail, popups, editor, animations, markdown |
| `src/backend.rs` | `Backend` trait (`load`, `comments`, `create_issue`, `create_milestone`, `execute`, `name`, `cache_key`, `read_only`), `RemoteOp`, `Created`. The app only knows `Arc<dyn Backend>` |
| `src/github.rs` | GitHub GraphQL/REST `Client` and the `GitHub` backend (owner + project number; users and organizations) |
| `src/setup.rs` | First start without a config: terminal dialog to pick or create a GitHub project and save it in a config file |
| `src/jira.rs` | Jira Data Center backend: `Client` (GETs plus three writes: `put_issue` for one field, `put_rank`, `post_comment`), `build_project` (pure mapping, tested with made-up projects), `versions_after` (milestone + paired version), the guarded writes (`write_title`, `write_rank`, `write_list` for Fix Versions and labels, `write_comment`) and their journal. Every other write returns an error |
| `src/wiki.rs` | Jira wiki markup → markdown for the detail panel (`to_markdown`), markdown → wiki for comments (`to_wiki`) |
| `src/people.rs` | Initials for the assignee column (`Last, First (…)`, clashes, aliases) |
| `src/model.rs` | Data types: `Project`, `Item`, `SelectField`, `Milestone`, separators, UI state |
| `src/cache.rs` | Files in `~/.cache/lazyissue/` (project cache, separators, UI state) |
| `src/config.rs` | `.lazyissue.toml` / `.lazyissue.local.toml`: upward lookup, merge, strict validation, `Target` |
| `src/theme.rs` | Colors (Catppuccin Mocha) and icons |

Data flow for an edit:

1. A key handler in `app.rs` builds `Change`s, applies them locally and pushes an undo entry.
2. Matching `RemoteOp`s go into an unbounded channel.
3. The sync worker in `main.rs` runs them through the backend, **strictly in order**. Placeholder ids of
   issues created in this session are translated once the real ids exist.
4. The result comes back as `Msg::OpDone`. Today a failure shows an error and triggers a
   reload, but the remaining queue keeps running.

## Plans

Larger features have a plan in `agentic/plans/`: decisions with reasons, stages with
checkboxes, open questions. Read the plan before working on its feature. Update it as
stages are finished or decisions change. Small changes need no plan.

Ideas and the backlog live in the GitHub issues of this repository (sorted with lazyissue
itself, project `pixtur/1`). Plans link to them instead of keeping their own lists.

- `agentic/plans/backend-agnostic-jira.md`: config file, `Backend` trait, Jira support.
- `agentic/plans/github-setup.md`: starting without a config, picking or creating a GitHub project.

## Remote writes

A new backend starts **read-only, with no write code at all**. Writes are enabled one
operation type at a time, and only when the user asks. Every write path must have these
guards, and a write that fails any of them is refused:

- writes are switched off unless the config enables them;
- the issue and the field are on config allowlists;
- the issue is still inside the scope query;
- the issue has not changed remotely since it was loaded (compare `updated`);
- a per-session write limit, and a rate limit that pauses the queue and asks;
- a confirmation listing the issues when one action touches more than a few of them;
- the queue **stops at the first error** and waits for the user;
- every change is written to a local journal (old and new value) **before** it is sent;
- only the changed fields are sent, never a whole issue;
- a dry-run mode that shows the requests without sending them.

Never implement delete, bulk-edit endpoints, or moving issues between projects or types.
