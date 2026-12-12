# Plan: starting without a config (GitHub setup)

Goal: run `lazyissue` in a GitHub repository without a config file and end up in a
project: pick one of the repository's or the owner's projects, or create one. Asked for
by the user (2026-12-12) so lazyissue can organize its own ideas.

## Decisions

| Topic | Decision | Why |
|---|---|---|
| Form | A plain question-and-answer dialog in the terminal, before the UI starts | Simple, testable, works when the UI can't start |
| When | No config file and no arguments; `lazyissue OWNER` (no number); `lazyissue --init` always | The hard-coded default project goes away |
| Owner | From `git remote get-url origin` (GitHub only); asked for otherwise | |
| Users and organizations | Queries go through `repositoryOwner(login)` / `ProjectV2Owner`, so user-owned projects work too. The config key stays `org` (it may name a user) | The first target (`lazyissue` itself) belongs to a user |
| Token | Same sources as now. Classic and OAuth tokens: `X-OAuth-Scopes` must contain `project` or `read:project`, otherwise a clear message (`gh auth refresh -s project`) | A missing scope otherwise shows up later as a confusing error |
| List | Projects linked to the repository first, then the owner's other open projects | |
| Creating | Title (default: repository name), visibility (asked, default private), then a confirmation. `createProjectV2` with `repositoryId` links it; `updateProjectV2(public)` only when asked | A write to GitHub: never without a yes |
| Config file | Asked: `.lazyissue.toml` (shared) or `.lazyissue.local.toml` (this machine), in the repository root. An existing file is never overwritten: the lines are printed to add by hand | |

## Stages

- [x] User-owned projects (`repositoryOwner`); read-only live check: a user and an
      organization both answer.
- [x] Remote URL parsing (ssh, https, `ssh://`), scope check, project list order: pure
      functions with tests.
- [x] The dialog over a reader/writer, tested with scripted answers (no network).
- [x] GitHub calls: list (read-only live check OK), create + link, visibility. Creating
      not yet tried live.
- [x] `main.rs`: when to run it; the hard-coded default is gone.
- [x] README, CHANGELOG.
- [x] Tried by the user on this repository (2026-12-12): project created and linked;
      new issues in the empty project needed the linked repositories (fixed).

Later: a config wizard that suggests defaults from the tracker's metadata and writes them
out explicitly: [#10](https://github.com/pixtur/lazyissue/issues/10).

## Open questions

- Fine-grained tokens report no scopes: the check is skipped, errors come from GitHub:
  [#22](https://github.com/pixtur/lazyissue/issues/22).
