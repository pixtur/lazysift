# Changelog

All notable changes to lazyissue. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Changed

- **Renamed from lazysift to lazyissue** (binary, config files, folders). Config files under
  the old names (`.lazysift.toml`, `.lazysift.local.toml`) are still read, with a note to
  rename them. The cache, data and config folders (journal, crash log, Jira token) move
  to `lazyissue` on first start (not with `--help`, `--version` or `--show-config`).
- The app icon is a grumpy cat (😾) instead of GitHub's logo, which looked odd in front of a
  Jira project. Without Nerd Font icons (`GP_NO_ICONS=1`) it stays `#`.

### Added

- **Jira: status for existing issues.** With `status` in the write allowlist, `s` moves an
  issue into another board column and `d` into the done column, each with one of Jira's
  own transitions. Transitions that require a field (e.g. a resolution) are refused with
  its name; nothing is sent. `x` explains that not planned needs a resolution.
- The detail panel shows a cat washing itself when the cursor is on a group header.
- Config file: `.lazyissue.toml` (shared) and `.lazyissue.local.toml` (personal), found in the
  current folder or above. Selects the project, so no arguments are needed.
  `--show-config` prints what was found.
- **Jira (read-only):** a `[jira]` config shows a Jira Data Center project: issues of a JQL
  scope in the board's rank order, the board's columns as the status panel (with roles
  for colors and closed), Fix Versions as milestones (optionally filtered by a pattern),
  priority, assignee initials. Wiki markup in descriptions and comments is rendered.
  Every key that would change something is refused.
- Configurable list columns (`[list] columns`), icons per issue type, short names for
  people (`[people]`).
- Search also covers descriptions, highlights matches in the titles and shows the
  number of matches.
- The footer shows `⚠ offline` (with how long) when the tracker can't be reached, and
  `⚠ sync error` when it answers with an error.
- Changes from outside light up briefly in the list (after a refresh, and at startup for
  changes since the last session).
- Jira: incremental refresh every 10 seconds (only issues changed in the last minutes,
  merged in place; a key check every 2 minutes notices issues that came or went). Cards
  others moved go to their new place, by the board's rank value.
- Jira: setting the **milestone** (Fix Version) and **labels** of allowlisted issues
  (`fields = ["milestone", "labels"]`). The milestone replaces only versions matching
  `milestone_pattern`, together with their paired version (`companion`), and adds the new
  one's; other versions stay. Only added and removed values are sent; versions are never
  created. Undo restores the exact list.
- Rename: the box grows with long titles; a rename that only trims spaces sends nothing.
- Jira: after a move, the refresh sorts by fresh rank values of all issues. Jira can
  change a neighbour's rank silently, and an issue sometimes landed one place off (e.g. in
  the group above).
- Popups: the filter cursor sits before the "type to filter" placeholder.
- Label popup: a label only some of the selected issues have is partly checked (`◪`);
  left alone it stays as it is, Space cycles all → none → partly.
- Label popup: with many labels, the 15 most used in the current list (sorted by name)
  and those of the issue, then "show all N…"; typing searches all of them.
- Sidebar markers: `•` = the issue under the cursor (the one in the detail panel),
  selected or not; `◦` = only other selected issues. Its labels stay in the shortened
  label list.
- Fixed: a crash when one label change both removed and added labels.
- Sidebar: panels fold with `-` or a click on their title to one title line that shows the focused issue's values
  (`▸State: Closed`); a folded panel opens while focused and is remembered per project.
  Labels moved to the bottom (now `5`, Type `4`) and gets the remaining height. Panel
  numbers look like keycaps.
- New issue box: a `- ` list may grow to the screen's height; its wrapped rows hang under
  the text (a description's 2 columns deeper), so they don't look like line breaks.
- New issue box: in a `- ` list, indented lines under an item are its description, so a
  pasted list creates several issues with descriptions at once. Typing: `Tab` turns a new
  item into a description line, `Enter` on an empty description line goes back to an item,
  `Shift+Tab` turns a description line into an item.
- Sidebar: labels no issue uses (e.g. a new repository's defaults) are named apart in the
  "show …" line ("show 10 unused…") instead of being counted as more.
- First start: without a config file and without arguments, lazyissue asks in the terminal:
  it reads the repository's GitHub remote, checks the token's `project` scope, lists the
  repository's and the owner's projects, offers to create one (title, private or public,
  confirmed; linked to the repository), and saves the choice in `.lazyissue.toml` or
  `.lazyissue.local.toml` (never overwriting a file). `lazyissue --init` asks again,
  `lazyissue OWNER` lists that owner's projects. The built-in default project is gone.
  On a terminal, keys are bold and questions colored (`NO_COLOR` turns it off).
- GitHub: projects owned by a user work, not only organization projects.
- GitHub: the repositories linked to a project count as known repositories, so `n` works
  in a new, empty project (it crashed there before).
- New issue box: the title and the description are separate areas with a line between
  them and placeholder texts. `Tab`/`Shift+Tab` (or `↑`/`↓`) move between them; in the
  description `Enter` is a new line and `Ctrl+Enter` (`Alt+Enter`, `Ctrl+S`) creates.
  A title starting with `- ` is a list, one issue per line (the description disappears).
  `Tab` no longer switches between "one per line" and "one issue".
- Text boxes: `↑`/`↓` keep the screen column, also across shorter lines, and move by
  wrapped line in the title box too.
- Detail panel: links show as their domain (`figma.com/…`, no `https://`), underlined,
  with a copy icon after them. A click opens the link in the browser, a click on the icon
  copies it. Links to issues of the project read `#123: title`; a click selects that
  issue in the list and opens its folded section.
- Detail panel: 10 columns wider; wrapped list items (bullets, checkboxes, numbered)
  continue under their text, wrapped quotes keep their bar.
- Search: the words are marked in the detail panel too (title, fields, description,
  comments), and no longer vanish on the list's cursor row.
- Sidebar: the full label list ("show N more…") is alphabetical (numbers by value), and
  opening it keeps the current label filter.
- Detail panel: field names are right-aligned against their values; long label (and
  version) lists wrap in the value column, whole labels only, instead of running back
  under the field names.
- List: a title prefix that names the issue's labels (`Summary: …`, `Admintool/Codes: …`,
  case, spaces and dashes ignored) is drawn in an accent color, and so are those labels,
  which move to the front of the labels column.
- Footer: the key hints no longer run under the write status, which now only says
  `writes LIVE` or `writes · dry run` (the hints show which writes are on).
- Jira: new issues land in the section they were created in: with `status` on the write
  allowlist, lazyissue moves them there with one workflow transition (Jira starts them in
  the workflow's first status); otherwise the message says where they landed. The
  placeholder is replaced by the issue as Jira has it.
- Jira: **creating issues** (`n`, `fields = ["create"]`). Type, component, milestone and
  label come from the filters, the config or the scope's most common values; Jira's
  create screen is checked first; the new issue is read back, checked against the scope
  and ranked below the cursor. At most 3 at once; never deleted.
- Jira: **assigning** allowlisted issues (`fields = ["assignee"]`): `a` picks a person
  (you first, then everyone assigned in the project; with their colored initials, the
  current assignee marked ●), `A` assigns to you or unassigns.
- `Ctrl+J`/`Ctrl+K` keep the cursor on the moved issue (and scroll to it) instead of
  moving on to the next one: a second press no longer moves another issue by accident.
- Text boxes (comments, rename, new issue) wrap at word boundaries instead of splitting
  words.
- Detail panel: the latest comments stay visible. Of more than three only the last three
  show ("↑ N earlier comments"); a long description is shortened to the room they leave
  ("… N more lines"). `6` or scrolling shows everything.
- Keys: `a` no longer creates an issue (only `n` does); it assigns now.
  Undo works; the login name comes from the people seen in the scope.
- Jira: **comments** on allowlisted issues (`c`, `fields = ["comments"]`). Typed as
  markdown, sent as Jira wiki markup, read back to verify; same guards as other writes
  (scope, journal, dry run, limits).
- Jira, fixed: a second write to the same issue (e.g. adding, then removing labels) was
  refused as "changed in Jira since it was loaded": Jira's search gives `updated` to the
  second, reading the issue gives milliseconds. The check compares to the second now
  and reads the issue itself (the search stays for the scope check).
- Jira: writes that were refused or failed are in the journal, with the reason.
- A selected row under the cursor is brighter than other selected rows (it used to lose
  its tint).
- A crash restores the terminal, prints the message and logs it with a backtrace to
  `~/.local/share/lazyissue/crash.log`.
- Jira footer: a small spinner while the live refresh runs, instead of "loaded 4m ago"
  (the list is current anyway).
- Jira: `issues = ["*"]` in `[jira.writes]` allows every issue inside the scope (each
  write still checks the scope before sending).
- Jira: **ranking** allowlisted issues with the move keys (`[jira.writes] fields = ["rank"]`),
  with the same guards as titles; an action on more than three issues asks first; undo
  works for moves and renames. In status sections, issues move only inside their section.
- Jira: changing the **title** of allowlisted issues (`r`), off by default and only
  possible from `.lazyissue.local.toml` (`[jira.writes]`). Dry run by default; checks scope
  and remote changes before sending, keeps a journal, sends only the title and verifies it;
  session limit and a per-minute limit that asks. Every other edit stays refused.
- Jira: with Status *All*, the list is split into foldable sections, one per board column
  (`Space` / `Enter` / click on a header). The status panel and the sections are ordered by
  role, closest to done first; `section_order` overrides it.

### Changed

- Special modes stand out: the list frame and search bar turn peach while typing a
  search, yellow while a search filter is active or issues are selected.
- The milestone panel shows one count (matching issues), like the other panels, instead
  of closed/total.
- "Inbox" is now called "No milestone" (Jira: "No version").
- Milestones (Jira: versions) are listed latest first, in the panel and in the `m` popup.
- The milestone panel shows the latest four; "show N more…" opens the rest, and leaving the
  panel closes it again (unless a hidden milestone is selected).
- Labels are sorted by how often they occur in the current list. The panel shows the top
  eight plus the labels of the focused or selected issues; "show N more…" opens all of
  them, and the other panels shrink to make room.
- Your own initials are bold in the assignee column.
- After a failed change, nothing more is sent until the next reload (later changes build
  on the failed one). Before, the rest of the queue kept running.
- The mouse wheel scrolls the issue list and the sidebar panels instead of moving the
  focused issue or changing the filter.
- The focused issue stands out more: a bar at the left edge, a bold title and a brighter
  number.

- Search (`/`) also lists matches that the sidebar filters hide (e.g. done or in another
  milestone), below a dashed line. They can be viewed and edited, but not reordered.

## [0.1.0] - 2026-12-09

First public release.

### Added

- Keyboard-driven terminal UI for GitHub Projects (v2): filter panels (milestones,
  status, state, labels, issue type), the issue list in the project's manual order,
  and a detail panel with rendered markdown and comments.
- **Ordering:** `J`/`K` and `Shift+↑/↓` move issues. With a selection, the first press
  gathers the selected issues at the cursor, and later presses move them as a block.
  `Ctrl+J/K` moves to the bottom or top of the group. Drag and drop with the mouse.
  Moves are animated.
- **Groups:** local named separators (`-`) with numbers. Move issues into a group with
  `Shift+digit` or `,` + digit (with a group picker), or pick a milestone's group from
  the `m` popup. `space` on a separator selects the whole group.
- **Editing:** done (`d`), done in milestone (`D`), not planned (`x`), milestone
  (`m`/`M`), labels (`t`), issue type (`T`), status (`s`), size (`z`), rename (`r`),
  inline description editor (`e`), comments (`c`), undo (`u`).
- **Creating issues** (`n`): fields are taken from the active filters. Paste a `- ` list
  to create several issues at once.
- **Milestones:** done/total progress, mark as done, create new ones.
- Sidebar markers show the focused issue's values, or the selection's / group's.
  Entries flash when an edit moves issues into them.
- Optimistic edits with a sequential sync queue, request timeouts, background refresh
  and a local cache for instant startup.
- Windows, Linux and macOS binaries built by GitHub Actions.
