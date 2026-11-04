# bug-catcher

A tiny, file-based task/bug tracker you can commit alongside your project.

Items (bugs, todos, notes) are stored as one TOML file per item under a `.bugs/`
directory, so they diff cleanly and merge sanely in git or svn. Every item gets a
collision-free id, so several branches, machines and people can file items at
once; you refer to an item by a short prefix such as `k7q2` (see
[Item ids](#item-ids)).

## Install / build

```sh
cargo build --release
# binary is named `bugs` at target/release/bugs
```

## Usage

```sh
bugs init                                   # create .bugs/ in the current dir
bugs --agents-manual                        # print the agent usage manual, then exit

bugs new "Crash on empty file" -k bug -d "Segfaults on zero-byte files."
bugs new "Add dark mode" -k todo            # kinds: bug | todo | note
bugs new "Data loss on save" -k bug -s 0    # severity 0..5 (0 = most important)

bugs list                                   # open items only
bugs list --all                             # include closed
bugs list --kind todo                       # filter by kind
bugs list --state closed                    # filter by state
bugs list --severity 0                      # filter by importance level
bugs list --mine                            # only items you authored
bugs list --author babbage                  # filter by author (substring)

bugs migrate --dry-run                      # move old numeric ids to new ones
bugs migrate                                # (see "Item ids")

bugs tui                                     # interactive terminal UI

bugs show k7q2                              # full detail + comment thread
bugs comment k7q2 "Reproduced on Linux"     # append to the thread
bugs comment k7q2                           # ...or omit the body to use $EDITOR

bugs new "Big bug" --edit                   # write the description in $EDITOR
bugs edit k7q2 --edit                       # revise the description in $EDITOR
bugs edit m3xa --title "New title" --description "..."
bugs edit m3xa --severity 1                 # set/change importance level
bugs close k7q2 --resolution fixed          # fixed | wont-fix | duplicate | invalid | done
bugs reopen k7q2
bugs delete m3xa

bugs link k7q2 sc#4821                      # point an item at an external tracker issue
bugs new "Port the loader" --link sc#4821   # ...or link at creation time
bugs unlink k7q2 sc#4821                    # drop one reference (--all drops every one)

bugs search rollback                        # search items and project docs together
bugs docs                                   # list the project's docs (see "Project docs")
bugs link k7q2 docs/netplay.md#rollback     # point an item at a doc section
```

## Storage layout

```
.bugs/
  config.toml     # project settings: tracker backends, doc dirs (committed)
  version         # on-disk format version
  items/
    k7q2c9fhw4tam1x8v0bd3r6pzm.toml
    m3xa5e0q1v2k8tnd7f4w6yhb9g.toml
```

Each item file:

```toml
id = "k7q2c9fhw4tam1x8v0bd3r6pzm"
legacy_id = 1           # only on items migrated from a numeric id
kind = "bug"
title = "Crash on empty file open"
description = "Segfaults when opening a zero-byte file."
severity = 0            # 0 (most important) .. 5 (least); omitted if untriaged
state = "open"          # open | closed
resolution = "fixed"    # only present once closed
created_at = "..."
updated_at = "..."

[[remote]]              # optional; see "External trackers"
backend = "sc"
id = "4821"

[[doc]]                 # optional; see "Project docs"
path = "docs/netplay.md"
section = "rollback"

[[notes]]
timestamp = "..."
body = "Reproduced on Linux with an empty .txt"
```

Commands walk up from the current directory to find the nearest `.bugs/`, so
they work from any subdirectory of your project.

## Item ids

An item's id is a random UUID (v4), written as 26 base32 characters instead
of the usual 36-character hex. Ids are drawn at random rather than counted, so
two branches, two machines or two contributors filing items at the same time
never get the same id. With the old "highest number + 1" scheme they did, and
the result was add/add merge conflicts or items silently overwriting each
other.

You never type the whole thing. Like a git hash, **any unique prefix** names an
item, and `bugs list` prints the shortest prefix that is unique in the
tracker, at least four characters:

```sh
bugs show k7q2        # or k7q, if that's still unique; #k7q2 and K7Q2 work too
bugs show 9c4ff21b-bd9c-5fa5-b477-6ce711b358bb   # the standard UUID form also works
```

If a prefix matches more than one item, the command lists the candidates and
does nothing.

### Migrating a tracker from numeric ids

Trackers created before this change name items `1.toml`, `2.toml`, ... with
`id = 1`. A current `bugs` reads those files as they are, and prints a note
until you migrate:

```sh
bugs migrate --dry-run     # show #1 → #k7q2 ... without touching anything
bugs migrate               # rename the files and record each old number
git add -A .bugs && git commit -m "Migrate bugs ids"
```

Each migrated item keeps its old number as `legacy_id`, so **old references
keep working**: `bugs show 7` and `bugs show '#7'` still find the item that was #7.

Migration is safe to repeat, and safe on several branches:

* An old item's new id is **derived** from its number and creation time, not
  drawn at random, so every branch and machine migrates it to the same id.
* If a branch from before the migration is merged in later and brings back
  `3.toml`, perhaps with new notes, `bugs` treats both files as one item.
  `bugs migrate` (or any edit to that item) then combines them: the comment
  threads and remote references are merged, and the other fields come from
  whichever copy was edited last.
* Two *different* items that both got `#7` on different branches were created
  at different moments, so they get different ids. `bugs show 7` then asks
  you which one you mean.

**Rolling it out across several projects:**

1. Install the new `bugs` everywhere first. It reads both formats, but an
   older `bugs` cannot read the new ids.
2. In each project, migrate on your main branch and commit. To do several at
   once:
   `for d in ~/dev/*/; do (cd "$d" && [ -d .bugs ] && bugs migrate); done`
3. On other branches and machines, run `bugs migrate` again whenever the note
   appears after a merge or rebase.

## Project docs

Many projects keep design notes, file-format specs and runbooks as markdown in
a `docs/` directory, next to `.bugs/`. `bugs` doesn't store or own those docs:
they stay plain files in the repository, readable anywhere a forge renders
markdown. `bugs` reads them, so items and docs can point at each other in ways
a tool can follow and check.

```sh
bugs docs                                   # each doc: title, last change, items tied to it
bugs docs --stale                           # docs that may be out of date, and why
bugs docs --markdown                        # a link list to paste into a README
bugs docs show netplay                      # outline with anchors, items per section
bugs docs show netplay#rollback             # one section's text, and its items
bugs docs check                             # broken references (exits 1 on errors)
bugs docs check --fix                       # rewrite old item numbers to ids

bugs search addcomponent serializable       # items and doc sections together
bugs search rollback --docs                 # docs only (--items for items only)
bugs search NRE --items --open -k bug       # filters apply to items
bugs search overlays --json                 # for scripts and agents

bugs link k7q2 docs/netplay.md#rollback     # point an item at a doc section
bugs new "Send missing stages" -k todo --link docs/netplay.md
bugs unlink k7q2 docs/netplay.md            # drop the links to that doc

bugs config docs docs design/notes          # read docs from other directories
bugs config docs --reset                    # back to docs/
```

### How docs and items connect

There are three kinds of connection. `bugs show`, `bugs docs show` and
`bugs close` report all of them.

| Connection | Written where | Example |
|---|---|---|
| **cites** | the doc writes an item id | `fixed in #k7q2` |
| **links** | `bugs link`, stored on the item as `[[doc]]` | `bugs link k7q2 docs/netplay.md#rollback` |
| **mentions** | an item's text writes a doc path | `see docs/netplay.md#rollback` |

A citation is `#` and an id prefix, the same form `bugs list` prints. It counts
only when it stands on its own: `SDL#16314`, `C#`, `file.md#anchor` and text in
code are ignored. Old numbers (`#52`) still resolve to the item that had them;
`bugs docs check --fix` rewrites them to ids, so the
[migration](#migrating-a-tracker-from-numeric-ids) doesn't leave docs pointing
at numbers. `bugs migrate` says when a doc needs it.

A section is addressed by the anchor a forge gives its heading
(`## Rollback and resync` is `#rollback-and-resync`), so a link means the same
thing here as in a browser. When linking, a unique prefix or the heading text
is enough; the full anchor is what gets stored.

A doc link is written as a path (it has a `/` or a `.`), which a backend alias
never has, so `bugs link` can tell `docs/a.md#x` from `sc#4821`.

### Checking

`bugs docs check` reports, as `path:line: level: message`:

* **errors:** old item numbers in docs, ids that match more than one item,
  links (`bugs link`) to files or sections that are gone, and relative markdown
  links to files that don't exist;
* **warnings:** `#ids` that name no item, a closed item cited under a heading
  like *Open questions*, *Future work* or *TODO*, item text that mentions a
  missing doc or section, and markdown links to anchors a page doesn't have.

It exits non-zero only on errors, so it can run in a pre-commit hook or CI.

### Staleness

`bugs docs --stale` lists docs that may be out of date: an item the doc is tied
to was closed after the doc's last committed change (uncommitted edits count as
today), or the doc says so in front matter. Front matter is optional, and
`bugs docs` shows it:

```markdown
---
status: obsolete          # or current, draft... (only "obsolete" is acted on)
verified: 2026-09-21      # when the steps were last run for real
---
```

`bugs close` lists the docs that reference the item it just closed.

### Which directories

Docs are the `.md`, `.markdown` and `.txt` files under `docs/` (recursively),
or under the directories set with `bugs config docs`, stored as
`docs = [...]` in `.bugs/config.toml`. A doc link may point at any file in the
project, a top-level `README.md` included.

## External trackers

An item can point at an issue in a tracker your team uses elsewhere — Shortcut,
Redmine, whatever. The reference is written `backend#id`:

```sh
bugs link k7q2 sc#4821                         # attach a reference
bugs link k7q2 sc#4821 --url https://app.shortcut.com/acme/story/4821
bugs link k7q2 redmine#99                      # an item may reference more than one
bugs unlink k7q2 sc#4821                       # drop one
bugs unlink k7q2 --all                         # drop every reference on the item
bugs new "Port the loader" --link sc#4821   # link while creating
```

References show up in `bugs list` as a `→sc#4821` marker, on their own line in
`bugs show`, and in the TUI's detail pane — where `/` also searches them, so
`/sc#4821` finds whichever item points at that story.

A reference is **only a pointer**. No title, state, or comment thread from the
remote issue is ever copied into the item file. That's deliberate:

* nothing stored locally can drift out of date with the tracker,
* there is no merge policy to get wrong, because nothing is duplicated,
* and a `.bugs/` tree stays fully readable with no network and no credentials.

The `#` in `backend#id` is required. Remote ids are often small integers, which
is also what a local item's old [legacy number](#item-ids) looks like, so a
reference that could be mistaken for a local id would eventually be acted on as
one.

Ids are stored as strings, so trackers that don't number their issues (Jira's
`PROJ-123`) work without a format change. Backend names are lowercased; ids are
preserved exactly as the tracker spells them.

### Configuring a backend

A reference works on its own — `bugs link` accepts any well-formed alias, so a
teammate without a tracker configured can still read the file. Configuration is
what lets `bugs` eventually *talk* to that tracker:

```sh
bugs config backend add sc --kind shortcut --set workspace=acme
bugs config backend add rm --kind redmine --token-env REDMINE_TOKEN \
  --set host=https://redmine.acme.com --set project_id=42

bugs config backend list            # aliases, kinds, and whether each token is present
bugs config backend set sc --set default_group_id=500000 --unset workspace
bugs config backend set rm --default
bugs config backend remove rm       # references on items are left alone
```

The alias is what you write in references — `sc` above makes `sc#4821` valid.
It's held to the same spelling rules a reference is, so a configured backend is
always a linkable one.

This lands in `.bugs/config.toml`:

```toml
default_backend = "sc"

[backends.sc]
kind = "shortcut"
token_env = "SHORTCUT_API_KEY"

[backends.sc.settings]
workspace = "acme"
default_group_id = 500000
```

Two things worth knowing about that file:

**It is committed, and holds no credentials.** A backend records the *name* of
an environment variable to read its token from, never a token. `--token-env`
defaults to `<KIND>_API_KEY`, so `--kind shortcut` picks up `SHORTCUT_API_KEY`
on its own. Settings whose names look like credentials (`token`, `secret`,
`password`, `api_key`, ...) are refused outright, because a secret committed
once stays in the history.

**`[settings]` is uninterpreted.** The values that vary per organization —
Shortcut's group and workflow ids, Redmine's host, project and tracker ids —
are exactly the ones no cross-tracker abstraction can model honestly, so they're
absorbed here as opaque configuration and validated by the backend that
understands them.

Note that `bugs config backend ...` writes the **project's** committed config,
while a bare `bugs config --name/--email` writes your **personal** identity
fallback in your OS config directory. Different owners, so different files —
each command prints which one it touched.

### Reading the tracker

Once a backend is configured, `bugs backend` reads from it:

```sh
bugs backend list                          # what's in progress
bugs backend list --state backlog --kind bug --limit 20
bugs backend list --label rendering
bugs backend show sc#4821                  # one issue, with its comment thread
bugs backend show 4821 --backend sc        # same, bare id
```

The usual workflow is browse, then link:

```sh
bugs backend list --kind bug               # find the issue
bugs new "Sky pops on camera pan" -k bug --link sc#2951
bugs show 1 --remote                       # local item, then the issue it points at
```

**`bugs backend` is the only part of the tool that uses the network**, together
with `bugs show --remote`. Everything else — `list`, `show`, `link`, the TUI —
reads local files, works offline, and needs no credentials. That line is worth
remembering: it's why the TUI never blocks on a tracker being reachable.

`bugs show --remote` resolves each reference independently, so one unreachable
tracker reports in place and the rest still display.

#### What a listing filters on

`--state` (`unstarted`, `started`, `backlog`, `done`), `--kind` in the
tracker's own vocabulary, and `--label`. With no `--state`, listings default to
`started`, since an unfiltered listing of a real workspace is thousands of rows;
the filter actually applied is always printed above the results, so a short
listing never reads as an empty tracker.

There's deliberately no command that fetches every locally-linked issue at once.
Shortcut's query endpoint filters on attributes and has no "these ids" filter,
so that would be one request per item — and it buys little, since
`bugs show --remote` already covers the case you actually hit.

#### Status is readable, not writable

A listing shows `unstarted` / `started` / `done`. That's derived from the
tracker's own workflow state, which is why it needs no configuration.

Setting state is a different matter and isn't supported: both Shortcut and
Redmine key "closed" on workspace-configured ids that mean nothing across
installations, so there's no honest portable mapping. `bugs close` closes the
local item and leaves the tracker alone.

### Build without backends

The Shortcut backend is on by default. For the original dependency-light build:

```sh
cargo build --release --no-default-features
```

That binary keeps `link`, `unlink`, and the `[[remote]]` format — references are
just text — and reports that no backend support is compiled in if you ask it to
reach a tracker.

## Severity

Items carry an optional **severity** (importance) on a `0..=5` scale, where **0 is
the most important** and **5 the least**. It's optional: an item with no severity
set is *untriaged*, shown as `S-` in `bugs list` and simply omitted from the item
file.

```sh
bugs new "Data loss on save" -k bug -s 0     # -s / --severity, 0 = most important
bugs edit 7 --severity 2                      # set or change it later
bugs list --severity 0                        # show only level-0 items
```

`bugs list` shows the level in an `S0`..`S5` column; `bugs show` spells it out.
Levels outside `0..=5` (or non-integers) are rejected at the command line.

## Interactive TUI

`bugs tui` opens a two-pane terminal UI: an item list on the left, full detail
(description + comment thread) on the right.

```
┌ items (open) ─────────────────────────────┐┌ detail ─────────────────────────────┐
│▶ [ ] #k7q2 bug  Engine loops   Ada Lovelace││#k7q2 Engine loops forever  [open]   │
│  [ ] #m3xa todo Bernoulli demo Ada Lovelace││kind:   bug                          │
│  [ ] #p9rd note Funding      Charles Babba…││author: Ada Lovelace <ada@x.io>      │
└────────────────────────────────────────────┘└─────────────────────────────────────┘
j/k move · n new · c close · r reopen · d delete · a all/open · q quit
```

| Key | Action |
|-----|--------|
| `j` / `k` or ↓ / ↑ | move the selection |
| `f` / `b` or `PageDown` / `PageUp` | move the selection a screenful |
| `g` / `G` or `Home` / `End` | jump to the first / last item |
| `Tab` / `Enter` or `→` / `l` | open the selected item (focus the detail pane) |
| `Tab` / `Esc` / `Backspace` or `←` / `h` | leave the detail pane, back to the list |
| `Space` | switch between split view and single view |
| `v` | switch the split between side-by-side and stacked |
| `/` | filter/search: type to narrow the list live (matches id or old #number, kind, title, author, description, remote refs); Enter applies, Esc cancels |
| `n` | new item (type a title, Enter to save, Esc to cancel) |
| `e` | edit the selected item's title inline |
| `E` | edit the description in `$EDITOR` |
| `m` | add a note to the thread in `$EDITOR` |
| `t` | cycle the kind (bug → todo → note) |
| `c` | close the selected item (fixed) |
| `r` | reopen the selected item |
| `d` | delete (asks `y/n` to confirm) |
| `a` | toggle open-only vs. all items |
| `q` | quit (Esc also quits, but first clears an active filter) |

Vim-style: `/` starts an incremental filter, and while a filter is active `Esc`
clears it before `Esc`/`q` will quit.

While the detail pane has focus, `j`/`k`, `f`/`b` and `g`/`G` scroll it instead of
moving the selection.

### Layouts

`Space` and `v` shape the screen, and both choices stick for the rest of the
session:

- **Split** (the default) — both panes at once. `v` flips between **side by side**
  (list left, detail right, as above) and **stacked** (list on top, detail below):

  ```
  ┌ items (open) ───────────────────────────────────────────────────┐
  │▶ [ ] #k7q2 bug  Engine loops forever              Ada Lovelace  │
  │  [ ] #m3xa todo Bernoulli number demo             Ada Lovelace  │
  └─────────────────────────────────────────────────────────────────┘
  ┌ detail ─────────────────────────────────────────────────────────┐
  │#k7q2 Engine loops forever  [open]                               │
  │kind:   bug                                                      │
  └─────────────────────────────────────────────────────────────────┘
  ```

  Stacked gives every row the full width, so long titles and authors stop being
  truncated — handy on a wide terminal.

- **Single** — one pane at a time, full width. The list gets the whole screen while
  you're browsing; open an item with `Tab`/`Enter` and the detail takes the screen
  over; `Tab`/`Esc`/`Backspace` drops you back to the full-width list. Good for
  narrow terminals, or for reading a long comment thread. Single view remembers
  which split you came from, and `v` brings that split straight back.

### Editing keys in the text prompts

The title (`n`, `e`) and filter (`/`) prompts are full line editors, so text can
be revised anywhere — not just at the end:

| Key | Action |
|-----|--------|
| ← / → | move the cursor a character |
| `Ctrl`+← / → | move the cursor a word |
| `Home` / `End` or `Ctrl+A` / `Ctrl+E` | jump to the start / end of the line |
| `Backspace` / `Delete` | delete before / under the cursor |
| `Ctrl+W` | delete the word before the cursor |
| `Ctrl+U` / `Ctrl+K` | delete to the start / end of the line |

### Mouse

| Action | Effect |
|--------|--------|
| click a row | select that item and focus the list |
| click the detail pane | focus it, so `j`/`k`/`f`/`b` scroll the text |
| wheel over the list | move the selection an item at a time |
| wheel over the detail pane | scroll the text |

The mouse is ignored while a title or filter prompt is open, so a stray click
can't move the selection out from under what you're typing.

Because the TUI captures the mouse, your terminal's own click-drag text
selection needs `Shift` held down while `bugs` is running (`Shift`+drag in most
terminals). Everything else — scrollback, copy, paste — is unaffected.

## Authorship

Items and notes record who created them. The author is resolved on write, in
priority order:

1. `BUGS_AUTHOR` environment variable (e.g. `"CI Bot <ci@example.com>"`) — handy for scripts
2. **git config** — `user.name` / `user.email` of the surrounding repo
3. **bug-catcher config** — a fallback identity you set yourself (see below)
4. the system username (`$USER`)

```sh
bugs whoami                                          # show identity + its source
bugs config --name "Ada Lovelace" --email "ada@x.io" # set the fallback identity
```

The fallback identity is stored in your OS config directory
(`~/.config/bug-catcher/config.toml` on Linux) — **not** in `.bugs/`, so it never
gets committed and stays per-machine.

### AI agents

Because `BUGS_AUTHOR` sits at the top of the priority order, an AI agent working
in a session can stamp its own identity on anything it files, so you can always
tell agent-authored items and notes from your own. The convention is: **the agent
sets `BUGS_AUTHOR` on every `bugs` invocation it makes**, while your own commands
leave it unset and resolve to your git identity as usual.

```sh
# what the agent runs:
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs new "Null deref in store::save" -k bug
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs comment 4 "Reproduced with a zero-byte file"

# what you run — resolves to your git identity, no env var:
bugs new "Add dark mode" -k todo
```

The identity is recorded durably in the item's TOML (`author = "..."`), shown in
`bugs show`, and filterable:

```sh
bugs list --author agent    # only what the agent filed
bugs list --mine            # only what you filed
```

Pick any recognizable string for the agent — the parenthetical `(agent)` above is
just a convention that reads well in the truncated author column of `bugs list`.

For agents, the full usage guide is embedded in the binary:

```sh
bugs --agents-manual
```

Point a project's `CLAUDE.md` or `AGENTS.md` at that command so an agent reads how
to record items — kinds, severity, the mandatory `BUGS_AUTHOR`, and the
interactive-editor commands to avoid — before it files anything.

## Editor integration

`--edit` (on `new`/`edit`) and a bodyless `comment` open your editor, resolved
from `$VISUAL`, then `$EDITOR`, falling back to `vi`. Editors configured with
flags work too, e.g. `export EDITOR="code --wait"`. Lines beginning with `#` in
the buffer are treated as instructions and stripped from the saved text.

## Status

Prototype. The CLI (create / list / show / edit / comment / close / delete) is
working. A TUI is the planned next step.
