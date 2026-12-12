# lazyissue

A fast, keyboard-driven terminal UI for **GitHub Projects (v2)**, in the spirit of
lazygit. Built for triaging and ordering the [TiXL road map](https://github.com/orgs/tixl3d/projects/3),
but it works with any organization project.

*An independent project, inspired by [lazygit](https://github.com/jesseduffield/lazygit) (not affiliated). Formerly called lazysift, before that git-projector.*

![lazyissue: milestone, status, state and label filters on the left, the ordered issue list with named groups in the middle, issue details on the right](docs/screenshot-main.png)

Every edit appears instantly and is synced to GitHub in the background. Undo is
always one key away.

---

## Contents

- [Install & run](#install--run)
- [Authentication](#authentication)
- [Jira (read-only)](#jira-read-only)
- [Layout](#layout)
- [Concepts](#concepts)
  - [Filters](#filters)
  - [Manual order](#manual-order)
  - [Groups (local separators)](#groups-local-separators)
  - [Selection](#selection)
  - [Done, not planned, mismatch](#done-not-planned-mismatch)
  - [Syncing, undo and refresh](#syncing-undo-and-refresh)
- [Keyboard shortcuts](#keyboard-shortcuts)
- [Mouse](#mouse)
- [Editing text](#editing-text)
- [Files & configuration](#files--configuration)
- [Terminal setup](#terminal-setup)
- [Troubleshooting](#troubleshooting)
- [Development](#development)

---

## Install & run

### Download

Ready-made binaries for **Windows**, **Linux** and **macOS** are on the
[Releases page](https://github.com/pixtur/lazyissue/releases). Each is a single file
with no installation and no dependencies. Run it in a terminal (on Windows: *Windows Terminal*).

- **Windows:** `lazyissue-windows-x86_64.exe`. SmartScreen may warn about an unknown
  publisher (the file isn't code-signed): *More info → Run anyway*.
- **macOS:** `chmod +x lazyissue-macos-*`, then on first start allow it in
  *System Settings → Privacy & Security* (it isn't notarized).
- **Linux:** `chmod +x lazyissue-linux-x86_64`.

You also need a GitHub token (see [Authentication](#authentication)). The easiest way is the
[GitHub CLI](https://cli.github.com/) with `gh auth login`.

### Build from source

Requires a Rust toolchain (edition 2024).

```sh
cargo build --release
./target/release/lazyissue                # config file, or pick / create a project
./target/release/lazyissue OWNER NUMBER   # a user's or organization's project
```

`OWNER` and `NUMBER` come from the project URL: `https://github.com/orgs/OWNER/projects/NUMBER`
or `https://github.com/users/OWNER/projects/NUMBER`.

### First start

Without a [config file](#config-file) and without arguments, lazyissue asks before it
starts, in plain terminal questions:

1. It reads the repository's `origin` remote (GitHub only); without one it asks for the
   owner (a user or an organization).
2. It checks the token: without the `project` scope it says how to add it.
3. It lists the projects linked to the repository first, then the owner's other open
   projects. Pick one by number, or `n` to **create a new project**: title (default: the
   repository name), private or public (default private), and a final yes. A new project
   is linked to the repository.
4. It asks where to save the choice: `.lazyissue.toml` (shared, commit it) or
   `.lazyissue.local.toml` (only this machine), in the repository root. An existing file is
   never overwritten; lazyissue prints the lines to add instead.

`lazyissue --init` runs these questions again; `lazyissue OWNER` asks only for one of that
owner's projects.

To have it on your `PATH`: `cargo install --path .`

## Authentication

The token is taken from, in this order:

1. `$GITHUB_TOKEN`
2. `$GH_TOKEN`
3. `gh auth token` (the GitHub CLI login)

It needs the **`project`** scope (and `read:project`). With the GitHub CLI:

```sh
gh auth refresh -h github.com -s read:project,project
```

Editing issues, comments, labels and milestones also needs write access to the
repositories involved.

## Jira (read-only)

lazyissue can show a Jira **Data Center / Server** project. For now it is **read-only**:
it sends only read requests, and every key that would change something says so instead.
The exceptions are listed in [Writing to Jira](#writing-to-jira); you switch them on per issue and field.
You can browse, filter, search, select, copy, open issues in the browser and use local
[groups](#groups-local-separators).

**Token.** In Jira, open your profile → *Personal Access Tokens* → *Create token*. Store it
in `~/.config/lazyissue/jira-token` (readable only by you), or set `$JIRA_TOKEN`:

```sh
read -rs T && printf %s "$T" > ~/.config/lazyissue/jira-token && chmod 600 ~/.config/lazyissue/jira-token
```

**Config.** A `.lazyissue.toml` in your project folder selects what to load. The `scope` is a
JQL query, and lazyissue never touches anything outside it:

```toml
[jira]
url   = "https://jira.example.com"
scope = 'project = PROJ AND type in (Task, Bug) AND component = "Frontend"'

[jira.board]               # optional: status panel = this board's columns, list order = its rank
id = 100
off_board = "closed"       # issues in statuses the board doesn't show

[jira.board.columns]       # optional: role per column (muted, active, done, closed)
"On hold" = "muted"
"Testing" = "done"
"Shipped" = "closed"

[jira.fields]
milestone_pattern = '^\d{4}\.REL\d{2}\.\d+$'   # optional: Fix Versions shown as milestones
# optional: a second version that belongs to each milestone (2026.REL07.1 → R26.07)
companion = { match = '^\d{2}(\d{2})\.REL(\d{2})\.\d+$', set = 'R$1.$2' }

[list]
columns = ["type", "priority", "key", "title", "assignee", "labels"]

[list.type_icons]
Bug = "󰃤"
```

- **Status panel:** the board's columns plus *Off board*, ordered by role (active, done,
  muted, closed) and, within a role, closest to done first, so the work that matters now is
  on top. A column's role sets its color, and `closed` columns count as closed (hidden by
  the *Open* filter). `section_order = [...]` under `[jira.board]` sets your own order.
  Without a board, the panel lists the statuses, and Jira's *Done* category counts as closed.
- **Status sections:** with Status *All*, the list is split into one section per column, in
  the same order, each in rank order. `Space` / `Enter` or a click on a header folds and
  unfolds it (muted and closed sections start folded; lazyissue remembers your choice). While
  searching, every section is open. Separators show inside the section of their issue.
- **Milestones** are Fix Versions (released ones are dimmed). With `milestone_pattern`, only
  matching versions appear in the panel; the detail panel lists all of them. With
  `companion`, setting a milestone also sets its paired version (see below).
- **Priority:** the most common priority shows no symbol, higher ones `↑` / `‼`, lower ones `↓`.
- **Assignee:** initials, colored per person, like authors in lazygit. Names like
  `Doe, Jane (ACME)` work, and two people with the same initials get `MaZ` / `MiZ`. Override
  them in `.lazyissue.local.toml`:

  ```toml
  [people]
  "Doe, Jane (ACME)" = "JD"
  ```

- `lazyissue --show-config` prints what the config selects, without connecting.

List columns: `state`, `type`, `priority`, `key`, `title`, `assignee`, `labels`,
`statusname`, `size`, `milestone`. `[list]` and `[people]` work for GitHub, too.

### Writing to Jira

Opt-in. lazyissue can change the **title**, the **rank** (the order), the **milestone**
(Fix Version), the **labels** and the **assignee** of issues you list by key, add
**comments** to them, and **create** issues, and nothing else. It is off by default and can only be switched on in
your personal `.lazyissue.local.toml` (in `.lazyissue.toml` it is an error, so a committed
file never turns it on for the team):

```toml
[jira.writes]
enabled = true
issues  = ["PROJ-123"]   # allowlist: only these issues ("*": every issue in the scope)
fields  = ["title", "rank", "milestone", "labels", "comments", "assignee", "create", "status"]   # allowlist: what may change
dry_run = true           # default: check and log, but don't send
# session_limit = 5      # at most this many writes per session
# per_minute = 3         # more than this per minute: lazyissue asks (y/n)
```

Then `r` renames an allowlisted issue, and the move keys (`J`/`K`, `Ctrl+J`/`K`, group
moves, dragging) rank it: each moved issue is placed directly after (or before) its new
neighbour in the list. In the status sections, an issue can only move inside its own
section; moving it into another one would change its status, which is refused. `u` undoes
a move or rename (that is a write, too). Every other edit stays refused. An action on more
than three issues asks first and names them.

`m` / `M` / `<` / `>` set the milestone. Only Fix Versions that match `milestone_pattern`
are replaced, together with their paired versions (`companion`); other versions stay. The
new milestone's paired version is added, too: `2026.REL07.1` + `R26.07` becomes
`2026.REL08.1` + `R26.08`. lazyissue never creates versions: if one of the two doesn't exist
in Jira, nothing changes. `t` adds and removes labels (existing ones). Both send only the
values to add and remove, so values someone else set meanwhile stay.

`c` adds a comment to the issue under the cursor. You type markdown; lazyissue sends it
as Jira wiki markup (bold, italic, code, lists, links, tables, `@name` mentions) and reads
it back to verify. A comment can't be undone in lazyissue (it is never deleted).

`a` assigns the selected issues (popup: nobody, you, then everyone assigned in the
project); `A` assigns them to you, or unassigns them if they are yours already. lazyissue
knows people from the scope (assignees, reporters); a name two people share is refused.

`n` creates an issue below the cursor (with `create` on the field list; the issue list
doesn't apply, a new issue has no key yet). It gets:

- the type of the type filter, else `[jira.create] type`, else the type most issues in
  the scope have;
- `[jira.create] component`, else, if every issue in the scope has a component, the
  most used one;
- the milestone (with its paired version) and the label of the active filters, you as
  reporter, the description as wiki markup.

lazyissue asks Jira's create screen first and refuses (nothing sent) when a required
field would be missing. Afterwards it checks that the issue is inside the scope and ranks
it below the cursor (if `rank` is allowed). Jira gives a new issue its workflow's
starting status, which may sit in another section (e.g. a backlog column). With
`status` allowed, lazyissue then moves it into the section it was created in, with one of
Jira's own transitions (the first status of that board column it can reach directly);
otherwise it tells you where the issue landed. At most 3 issues at once. lazyissue never
deletes issues: one created by mistake has to be closed or deleted in Jira.

With `status` allowed, existing issues move between columns, too: `s` lists the board's
columns, `d` moves into the first *done* column (board order; else the first *closed* one).
Each move is one of Jira's own transitions, checked like any write. A transition whose
screen requires a field (e.g. a resolution) is refused with its name, nothing sent; so is
`x` (not planned needs a resolution). `u` moves the issue back.

Before sending, lazyissue checks again that the issue is still inside the `scope` and that
nobody changed it in Jira since it was loaded. It writes the old and new value to a journal
(`~/.local/share/lazyissue/jira-journal.jsonl`), sends only that change, and reads it back
to verify it. With `dry_run = true` it stops after the journal and shows what it would
send. The footer shows the mode, e.g. `title, rank · dry run`, or `… · LIVE` in red.

After a failed change, lazyissue sends nothing more until it has reloaded (this applies to
GitHub, too): later changes build on the one that failed.

## Layout

| Area | Number | What it shows |
|---|---|---|
| **Milestones** | `1` | All / No milestone / each milestone, latest first (four, then "show N more…"). Closed milestones are dimmed. (Jira: *Versions*, *No version*.) |
| **Status** | `2` | The project's *Status* field (Todo, In progress, Done, …) |
| **State** | `3` | Open / Closed / All / **Mismatch** |
| **Type** | `4` | All / each organization issue type (Bug, Feature, …) / No type |
| **Labels** | `5` | All / No labels / labels, most frequent in the current list first: the top eight, plus those of the focused or selected issues, then "show N more…" (labels no issue uses are counted apart: "show 3 more, 10 unused…"; it opens all, alphabetically, and gives the panel the room of the others). Last, it takes the room the others leave |
| **Issue list** | `0` | The filtered issues in the project's manual order, plus your groups. A colored `●` shows the issue type. A title prefix that names the issue's labels (`Summary: …`, `Admintool/Codes: …`) is drawn in an accent color, like those labels |
| **Detail** | `6` | Focused issue: fields, description (rendered markdown), comments. Unfocused it keeps the last three comments in view and shortens a long description; `6` shows everything |

**Folding panels.** `-` in a sidebar panel, or a click on its title line, folds it to
that line (with a double rule), which then shows the values of the focused (or selected)
issues, e.g. `▸State: Closed ══ 3`. A folded panel opens while it has focus (`▾`), so you
can still filter; `-` or a click on the title unfolds it for good.
A folded panel whose filter isn't its default (the first entry) shows its name in yellow. lazyissue remembers folded
panels per project.

- The list is focused at start. Pressing a panel's number again jumps back to the list.
- The numbers next to sidebar entries count matching issues under the other active filters.
- The list frame changes color in special modes: peach while typing a search, yellow while
  issues are selected.
- A peach **`•`** next to sidebar entries marks the values of the issue under the cursor
  (its milestone, status, state, labels and type), selected or not. A **`◦`** marks values
  only other selected issues have. On a group line: `•` all of its issues, `◦` some.
- Your own initials are bold in the assignee column.
- The detail panel hides on narrow terminals (< 110 columns).
- The footer shows the keys relevant to the current context, plus sync status
  (`⟳ loading…`, `⟳ 2 syncing`, `✓ synced 3m ago`, or an error).

## Concepts

### Filters

The five sidebar panels combine with AND. Move the cursor in a panel to filter
immediately. `/` adds a text search over title, number, description, labels and people. Matches are
highlighted in the titles, and the search bar shows how many issues match.
Matches that the filters hide (done, another milestone, …) are listed below a dashed
line, dimmed. You can open and edit them there (`d`, `m`, `t`, …), but not reorder them.

The active filters are shown as a breadcrumb above the list (e.g. `v4.5 › Open`) and are
**restored on the next start**, together with the focused issue.

### Manual order

The list is in the project's own order, the same order as dragging cards in GitHub's
board/table view. Reordering here (`J`/`K`, `Ctrl+J/K`, groups, mouse drag) updates
that order on GitHub. Moves inside a filtered list are placed correctly relative to
the issues you *can* see, and the hidden ones stay where they are.

Moves of more than one row are **animated**. The issue glides, highlighted, to its new
place and fades out there over ~1.5 s. If the target is off-screen, it slides to the
edge of the list in that direction.

### Groups (local separators)

Separators are named divider lines you put into the list to build your own sections,
like *quick fixes*, *UI*, *maybe*. They are numbered `1`, `2`, `3`… from the top. Issues
above the first separator are group `0` ("no group").

- **Local only.** Separators are never sent to GitHub. They are stored in
  `~/.cache/lazyissue/` and kept across restarts. Several open instances share them.
- A separator is attached to the issue **below** it. If that issue disappears from the
  list (filtered out, moved elsewhere), the separator moves to the next issue and stays
  in place.
- **Moving into a group** (`Shift+digit`, `,`+digit or the group picker):
  - if the group is **above**, the issue goes to its **end** (just above the next separator);
  - if the group is **below**, it goes to its **top** (just below its separator).

  The issue travels the shortest way and lands next to the line it crossed.
- After `,` the detail panel turns into a **group picker** listing every group with its
  number and issue count. Press the digit, or pick with `j`/`k` and Enter.
- **Into another milestone's group:** in the `m` popup, press `→` on a milestone to see
  its groups, then pick one. The issue gets the milestone and lands at the top of that group.
- `Ctrl+J`/`Ctrl+K` move the issue to the bottom/top of **its own** group. The cursor
  stays on the moved issue, and the list scrolls to keep it in view.
- With the cursor **on a separator**, `Ctrl+J`/`Ctrl+K` move the whole group (separator plus
  its issues) past the neighbouring group.

### Selection

`space` selects issues (marked `●`). Nearly every action applies to the **selection** if
there is one, otherwise to the **focused** issue: moves, done, milestone, labels, status,
size, copy. `Esc` clears the selection.

### Done, not planned, mismatch

- **`d` – Mark as done:** closes the issue as *completed* **and** sets Status to *Done*.
  Pressing it on a done issue reopens it (Status → *Todo*).
- **`D` – Done in milestone:** first pick a milestone (all milestones are offered, including
  closed ones), then mark as done. Useful for work that actually landed in an earlier
  release. Both happen as one undo step, and `D` never reopens.
- **`x` – Not planned:** closes as *not planned* and sets Status to *Closed*. Again: reopen.
- **Mismatch** (State panel) lists issues whose GitHub state disagrees with the project
  Status, for example closed on GitHub but still *Todo*, or open but *Done*. That's
  a good list to clean up with `d`/`x`.

When an edit moves an issue into a sidebar entry (a milestone, status, label, state),
that entry **flashes** briefly so you see where it went.

### Creating issues

`n` opens a box with a **title** and, below a line, an optional **description**
(markdown). `Enter` in the title creates the issue; `Tab` (or `↓`) goes to the
description, where `Enter` is a new line and `Ctrl+Enter` (or `Alt+Enter`, `Ctrl+S`)
creates. `Shift+Tab` (or `↑`) goes back. A pasted text of several lines is split: the first
line becomes the title, the rest the description.

lazyissue inserts the new issue **below the cursor**. On a separator, it goes
to the **top of that group**. It takes what you are looking at from the filters:

- the **milestone** filter (e.g. *v4.5*);
- the **status** filter, otherwise *Todo*;
- the **type** filter (e.g. *Bug*);
- a **label** filter, as its label;
- the **repository** of the issue next to it.

**Several at once:** start the title with `- ` (or paste a list). The description area
disappears, `Enter` starts the next `- ` line, and `Ctrl+Enter` (or `Alt+Enter`, `Ctrl+S`)
creates **one issue per item**, in that order. Indented lines under an item are its
**description** (markdown, dimmed in the box):

```
- My issue title
  This starts the description.
  - a sub-item stays in the description
- Another issue title, without description
```

Typing: `Tab` turns a new `- ` line into a description line of the item above, `Enter`
continues the description, `Enter` on an empty description line goes back to a `- ` item,
`Shift+Tab` turns a description line into an item. The hint says e.g. *create 3 issues,
1 with description*.

The issue appears at once (`#…`) and gets its number when GitHub has created it. You
can edit it right away. Add a description with `e`.

### Syncing, undo and refresh

- Edits are applied locally **at once** and queued. The queue runs strictly in order
  against the GitHub API. The footer shows how many are still syncing.
- **`u` undoes** the last action (a whole action, e.g. a group move of ten issues, or
  milestone + done from `D`). The undo is synced too.
- If a sync fails, the error is shown and the project is reloaded from GitHub so you
  never look at a state that doesn't exist.
- The project is cached locally for **instant startup**. A background refresh runs right
  after start, every **5 minutes**, and on **`R`**. A refresh never overwrites edits that
  are still syncing; it waits for them.
- **Changes from outside** (other people, the web UI) light up briefly in the list when
  they arrive. Jira also gets an incremental refresh every **10 seconds**: one small
  query for issues changed in the last minutes (~2 KB when nothing changed), merged in
  place, so your cursor stays. Cards someone else moved go to their new place (Jira
  counts a move as a change). Every 2 minutes it also checks which issues
  are in the scope; new or vanished issues trigger a full reload.
- Without a connection the footer shows **`⚠ offline · 2m`** (red) until a refresh works
  again; an error answer from the tracker (e.g. an expired token) shows **`⚠ sync error`**.

## Keyboard shortcuts

Press **`?`** in the app for the same list.

![The in-app key overview, opened with ?](docs/screenshot-help.png)

### Navigation

| Key | Action |
|---|---|
| `1` `2` `3` `4` `5` | Focus Milestones / Status / State / Type / Labels (press again: back to the list) |
| `-` *in a sidebar panel* | Fold / unfold the panel |
| `0` / `6` | Focus issue list / detail panel |
| `Tab`, `h` `l` | Cycle / move between panels |
| `j` `k`, `↓` `↑` | Move down / up |
| `g` `G` | Top / bottom |
| `Ctrl+D` `Ctrl+U` | Half page down / up |
| `/` | Search (title, `#number`, labels, people). `Enter` keeps it, `Esc` clears |
| `Esc` | Clear selection, then search |
| `q` | Quit |

### Selection

| Key | Action |
|---|---|
| `space` | Toggle selection of the focused issue and move down. On a separator: select / unselect all issues of its group |
| `V` | Select / unselect all visible issues |

### Ordering & groups

| Key | Action |
|---|---|
| `J` `K`, `Shift+↓` `Shift+↑` | Move issue (or separator) one row down / up. With a selection: the first press gathers the selected issues into one block at the cursor, then each press moves the block |
| `Ctrl+J` `Ctrl+K`, `Ctrl+↓` `Ctrl+↑` | Move issue/selection to the bottom / top of its group |
| `Ctrl+J` `Ctrl+K` *on a separator* | Move the whole group down / up |
| `-` | Insert a separator above the focused issue (asks for a name; empty = plain line) |
| `-` / `x` *on a separator* | Remove the separator (issues stay) |
| `r` *on a separator* | Rename the separator |
| `!` `@` `#` `$` … (`Shift+1…9`) | Move issue/selection into group 1…9 (US layout) |
| `,` then `0`–`9` | Same on any keyboard layout. Shows the **group picker** (`j`/`k` + `Enter` also work) |

### Issue actions

| Key | Action |
|---|---|
| `d` | Mark as done (close as completed + Status *Done*); again: reopen |
| `D` | Pick a milestone, then mark as done |
| `x` | Close as not planned (+ Status *Closed*); again: reopen |
| `m` | Set milestone (popup). `→`/`Tab` opens a second column with that milestone's groups: pick one (`j`/`k` or its digit) to land at the top of that group; `←` goes back. The default *keep position* only changes the milestone |
| `M` / `>` | Move to the next open milestone |
| `<` | Move to the previous open milestone |
| `t` | Labels (popup, multi-select; `◪` = only some of the selected issues have it, left as it is unless you toggle it) |
| `a` | Assign (popup; Jira) |
| `A` | Assign to me; again: unassign (Jira) |
| `T` | Issue type: Bug, Feature, … (popup; issues only, PRs have no type) |
| `s` | Status (popup) |
| `z` | Size (popup) |
| `n` | New issue below the cursor (on a separator: at the top of its group). Milestone, status and label come from the active filters |
| `r` | Rename (edit the title inline) |
| `e` | Edit the description inline (see [Editing text](#editing-text)) |
| `E` | Edit title + description in `$VISUAL` / `$EDITOR` |
| `c` | Write a comment |
| `C` | Copy as markdown (title, link, fields, description, loaded comments), handy for pasting into a chat with an AI |
| `y` | Copy the issue URL |
| `o` | Open in the browser |
| `u` | Undo the last action |
| `R` | Refresh from GitHub |

### Milestones panel (`1`)

| Key | Action |
|---|---|
| `d` | Mark the focused milestone as done (close it), or reopen it. If it still has open issues, you are asked what to do with them |
| `n` | Create a new milestone (name, then optional due date `YYYY-MM-DD`) |

### Detail panel (`6`)

| Key | Action |
|---|---|
| `j` `k` | Scroll |
| `Ctrl+D` `Ctrl+U` | Half page |
| `g` | Back to the top |
| `h`, `←`, `Esc` | Back to the list |

### Popups (milestone, labels, status, size)

| Key | Action |
|---|---|
| *typing* | Filter the options (substring matches first, then fuzzy) |
| `↓` `↑`, `Ctrl+J` `Ctrl+K`, `Ctrl+N` `Ctrl+P` | Move |
| `space` / `Tab` | Toggle (labels popup) |
| `Enter` | Apply |
| `Esc` | Cancel |

## Mouse

| Action | Effect |
|---|---|
| Click | Pick a filter, focus an issue, choose a popup entry |
| `Ctrl`+click, or click the `●` column | Toggle selection |
| Drag an issue | Reorder (drop position shown while dragging) |
| Click a link in the detail panel | Open it in the browser; a link to an issue of the project (`#123: title`) selects that issue in the list and opens its folded section |
| Click the copy icon after a link | Copy the full URL |
| Wheel | Scroll the issue list (the focused issue stays), sidebar panels (the filter stays) and the detail panel; move in popups |

## Editing text

### Description editor (`e`)

A large editor over the list with light markdown highlighting: headings bright,
code blocks peach, quotes dimmed, `<!-- comments -->` grey.

| Key | Action |
|---|---|
| `Enter` | New line |
| `Ctrl+Enter`, `Alt+Enter`, `Ctrl+S` | Save |
| `Esc` | Cancel. If you changed something, the first `Esc` warns and the second discards |
| `↑` `↓` | Move by **displayed** line (long lines wrap) |
| `Home` / `End`, `Ctrl+A` | Start / end of line |
| `PgUp` `PgDn` | Page up / down |
| `Ctrl+U` | Delete to the start of the line |
| `Tab` | Insert two spaces |
| `Ctrl+E` | Continue in `$VISUAL` / `$EDITOR`; the text comes back into the editor |

### Comments (`c`)

Same keys as the description editor: `Enter` = new line, **`Ctrl+Enter`** (or `Alt+Enter`,
`Ctrl+S`) = send, `Esc` = cancel, `Ctrl+E` = continue in your editor. ↑/↓ follow wrapped lines.

### Single-line inputs

Rename (`r`), separator names and milestone names: `Enter` saves, `Esc` cancels.

## Files & configuration

### Config file

Instead of typing `OWNER NUMBER` each time, put a `.lazyissue.toml` into the folder you work
in, for example the repository the project belongs to (the [first start](#first-start)
writes it for you):

```toml
[github]
org = "example-org"   # user or organization
project = 3
```

lazyissue looks for it in the current folder and its parent folders, like git does with
`.git`. Next to it, an optional `.lazyissue.local.toml` holds personal settings. It overrides
the shared file and belongs in `.gitignore`. Tokens never go into either file.

- Arguments on the command line take priority over the config file.
- A misspelled setting is reported as an error, not ignored.
- `lazyissue --show-config` prints which files were found and what they select, without
  connecting to anything.

For Jira, see [Jira (read-only)](#jira-read-only).

### Cache

Everything else lives in `~/.cache/lazyissue/` (or `$XDG_CACHE_HOME/lazyissue/`):

| File | Content |
|---|---|
| `ORG-NUMBER.json` | Cached project (for instant startup). Safe to delete. |
| `ORG-NUMBER-separators.json` | Your groups. Delete it to remove all separators. |
| `ORG-NUMBER-state.json` | Last filters and focused issue |

Files from the former names' folders (`lazysift`, `git-projector`) are moved here on first
start, and so are the data (`~/.local/share/`) and config (`~/.config/`) folders, Jira token
included. Config files under the former names (`.lazysift.toml`, `.lazysift.local.toml`)
are still read; lazyissue suggests renaming them.

Environment variables:

| Variable | Effect |
|---|---|
| `GITHUB_TOKEN`, `GH_TOKEN` | API token (otherwise `gh auth token`) |
| `VISUAL`, `EDITOR` | External editor for `E` and `Ctrl+E` (default `vi`, on Windows `notepad`) |
| `GP_NO_ICONS=1` | Plain ASCII instead of Nerd Font icons |

## Terminal setup

- **Font:** icons need a [Nerd Font](https://www.nerdfonts.com/). Without one, use
  `GP_NO_ICONS=1`.
- **Ctrl+Enter:** most terminals send the same code for Enter and Ctrl+Enter. The app
  enables the *Kitty keyboard protocol* when the terminal supports it, which makes
  Ctrl+Enter work. In **Konsole**, turn on *Settings → Edit Current Profile → Keyboard →
  “Allow terminal programs to use the Kitty keyboard protocol”*. Without it, use
  `Ctrl+S` or `Alt+Enter`. The footer hints adapt.
- **Shift/Ctrl+arrows:** some terminals use these for scrolling or tabs. Unbind them there,
  or use `J`/`K` and `Ctrl+J`/`Ctrl+K`.
- **`Shift+digit` groups** assume a US layout (`!` `@` `#` …). On other layouts use `,`
  followed by the digit.
- **Clipboard:** uses the system clipboard (Wayland/X11), falling back to OSC 52, which
  also works over SSH in most terminals.

## Troubleshooting

| Problem | Fix |
|---|---|
| `INSUFFICIENT_SCOPES` / cannot load project | `gh auth refresh -h github.com -s read:project,project` |
| An edit failed (red message in the footer) | The project reloads automatically. Check repo write access |
| List looks outdated | `R` refreshes. The footer shows when the last sync was |
| Separators look wrong after big changes on GitHub | They re-attach to the nearest issue. Move them with `J`/`K` or remove with `x` |
| Stray characters next to emoji | Some emoji have ambiguous widths in terminals. Titles are cleaned for display, but the raw title on GitHub is untouched |

## Releases

The version lives in `Cargo.toml` (shown in the app and by `lazyissue --version`); changes
are collected in [CHANGELOG.md](CHANGELOG.md) under *Unreleased*. To release:

1. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [0.2.0] - YYYY-MM-DD` and add a
   new empty `## [Unreleased]` above it.
2. Set `version = "0.2.0"` in `Cargo.toml` and run `cargo build` (updates `Cargo.lock`).
3. Commit, then tag and push:

```sh
git tag v0.2.0 && git push && git push origin v0.2.0
```

`.github/workflows/release.yml` then builds Windows, Linux and macOS binaries and publishes a
GitHub Release with the CHANGELOG section as its text. It refuses to publish if the tag
doesn't match `Cargo.toml` or the CHANGELOG has no section for that version.

*Actions → Release → Run workflow* does a test build without publishing a release; the
binaries are kept as workflow artifacts.

## Development

```sh
cargo build --release
cargo test --release
```

Source layout:

| File | Role |
|---|---|
| `src/main.rs` | Terminal setup, event loop, external editor |
| `src/app.rs` | State, key handling, filtering, ordering, groups, undo |
| `src/ui.rs` | Rendering (ratatui): panels, list, detail, popups, editor, animations |
| `src/backend.rs` | `Backend` trait (the interface to a tracker) and the remote operations |
| `src/github.rs` | GitHub GraphQL/REST client, loading, mutations; the `GitHub` backend |
| `src/jira.rs` | Jira Data Center client (read-only) and the mapping to the model |
| `src/wiki.rs` | Jira wiki markup → markdown |
| `src/people.rs` | Short names (initials) for people |
| `src/model.rs` | Data types |
| `src/cache.rs` | Local files |
| `src/config.rs` | Config file: lookup, merge, validation |
| `src/theme.rs` | Colors (Catppuccin Mocha) and icons |

Tests run without network access, using fake data. They cover the ordering and group
logic, the animations (rendered into a virtual terminal) and the text cursor movement.

## License

[MIT](LICENSE)
