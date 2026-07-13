# bug-catcher

A tiny, file-based task/bug tracker you can commit alongside your project.

Items (bugs, todos, notes) are stored as one TOML file per item under a `.bugs/`
directory, so they diff cleanly and merge sanely in git or svn. IDs are simple
incrementing integers.

## Install / build

```sh
cargo build --release
# binary is named `bugs` at target/release/bugs
```

## Usage

```sh
bugs init                                   # create .bugs/ in the current dir

bugs new "Crash on empty file" -k bug -d "Segfaults on zero-byte files."
bugs new "Add dark mode" -k todo            # kinds: bug | todo | note

bugs list                                   # open items only
bugs list --all                             # include closed
bugs list --kind todo                       # filter by kind
bugs list --state closed                    # filter by state
bugs list --mine                            # only items you authored
bugs list --author babbage                  # filter by author (substring)

bugs tui                                     # interactive terminal UI

bugs show 1                                 # full detail + comment thread
bugs comment 1 "Reproduced on Linux"        # append to the thread
bugs comment 1                              # ...or omit the body to use $EDITOR

bugs new "Big bug" --edit                   # write the description in $EDITOR
bugs edit 1 --edit                          # revise the description in $EDITOR
bugs edit 2 --title "New title" --description "..."
bugs close 1 --resolution fixed             # fixed | wont-fix | duplicate | invalid | done
bugs reopen 1
bugs delete 3
```

## Storage layout

```
.bugs/
  items/
    1.toml
    2.toml
```

Each item file:

```toml
id = 1
kind = "bug"
title = "Crash on empty file open"
description = "Segfaults when opening a zero-byte file."
state = "open"          # open | closed
resolution = "fixed"    # only present once closed
created_at = "..."
updated_at = "..."

[[notes]]
timestamp = "..."
body = "Reproduced on Linux with an empty .txt"
```

Commands walk up from the current directory to find the nearest `.bugs/`, so
they work from any subdirectory of your project.

## Interactive TUI

`bugs tui` opens a two-pane terminal UI: an item list on the left, full detail
(description + comment thread) on the right.

```
┌ items (open) ─────────────────────────────┐┌ detail ─────────────────────────────┐
│▶ [ ] #1  bug  Engine loops     Ada Lovelace││#1 Engine loops forever  [open]      │
│  [ ] #2  todo Bernoulli demo   Ada Lovelace││kind:   bug                          │
│  [ ] #3  note Funding        Charles Babba…││author: Ada Lovelace <ada@x.io>      │
└────────────────────────────────────────────┘└─────────────────────────────────────┘
j/k move · n new · c close · r reopen · d delete · a all/open · q quit
```

| Key | Action |
|-----|--------|
| `j` / `k` or ↓ / ↑ | move the selection |
| `/` | filter/search: type to narrow the list live (matches id, kind, title, author, description); Enter applies, Esc cancels |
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

## Editor integration

`--edit` (on `new`/`edit`) and a bodyless `comment` open your editor, resolved
from `$VISUAL`, then `$EDITOR`, falling back to `vi`. Editors configured with
flags work too, e.g. `export EDITOR="code --wait"`. Lines beginning with `#` in
the buffer are treated as instructions and stripped from the saved text.

## Status

Prototype. The CLI (create / list / show / edit / comment / close / delete) is
working. A TUI is the planned next step.
