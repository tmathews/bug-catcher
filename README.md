# bug-catcher

`bugs` is a small bug and todo tracker that stores items as files you commit
with your project.

Each item is one TOML file under `.bugs/`, so items diff and merge cleanly in
git or svn.

## Build

```sh
cargo build --release
```

The binary is `target/release/bugs`. To build without tracker backends (no
network code), add `--no-default-features`.

## Usage

Create a tracker in the current directory:

```sh
bugs init
```

Commands find the nearest `.bugs/` above the current directory, so you can run
them from any subdirectory.

```sh
bugs new "Crash on empty file" -k bug -s 0 -d "Segfaults on zero-byte files."
bugs new "Add dark mode" -k todo --edit     # write the description in $EDITOR
bugs list                                   # open items
bugs list --all --kind bug --severity 0     # filters combine
bugs list --mine                            # items you created
bugs show k7q2                              # details and comment thread
bugs comment k7q2 "Reproduced on Linux"     # omit the text to use $EDITOR
bugs edit k7q2 --title "New title" --severity 1
bugs close k7q2 --resolution fixed
bugs reopen k7q2
bugs delete k7q2
bugs tui                                    # interactive UI
```

Run `bugs <command> --help` for every option.

* kind: `bug`, `todo` or `note`.
* severity: `0` (most important) to `5` (least). Items without one show as `S-`.
* resolution: `fixed`, `wont-fix`, `duplicate`, `invalid` or `done`.

## Item ids

Each item has a random UUID, written as 26 base32 characters. Random ids let
several branches, machines and people file items at once without collisions.

You name an item by any unique prefix, like a git hash. `bugs list` prints the
shortest one (at least four characters):

```sh
bugs show k7q2
```

When a prefix matches more than one item, `bugs` lists the matches and does
nothing.

The file format is described in [docs/storage.md](docs/storage.md).

## Project docs

`bugs` reads the markdown docs in your project's `docs/` directory, so that
items and docs can point at each other. The docs stay plain files that `bugs`
never moves or changes.

```sh
bugs search rollback                        # items and doc sections together
bugs docs                                   # each doc, its last change and items
bugs docs show netplay#rollback             # one section and its items
bugs link k7q2 docs/netplay.md#rollback     # link an item to a doc section
bugs docs check                             # report broken references
bugs docs --stale                           # docs that may be out of date
```

A doc cites an item by writing its id (`fixed in #k7q2`). `bugs docs check`
exits non-zero on errors, so you can run it in CI or a pre-commit hook.

To read docs from other directories, run `bugs config docs <dir>...`.

## External trackers

An item can link to an issue in another tracker (Shortcut, Redmine). A link is
written `backend#id`:

```sh
bugs link k7q2 sc#4821
bugs new "Port the loader" --link sc#4821
bugs unlink k7q2 sc#4821                    # --all removes every link
```

A link is only a pointer. `bugs` never copies the remote title, state or
comments into the item, so nothing goes stale and `.bugs/` works offline.

### Configuring a backend

Add a backend to the project's committed `.bugs/config.toml`:

```sh
bugs config backend add sc --kind shortcut --set workspace=acme
bugs config backend list
bugs config backend remove sc
```

The alias (`sc`) is the name you use in links.

The file never holds a token. `bugs` reads the token from an environment
variable, `<KIND>_API_KEY` by default (`SHORTCUT_API_KEY`), or the one you pass
with `--token-env`. Settings with credential-like names (`token`, `password`)
are refused.

### Reading the tracker

With a backend configured, you can browse its issues:

```sh
bugs backend list --state started --kind bug
bugs backend show sc#4821
bugs show k7q2 --remote                     # local item plus its linked issues
```

`bugs backend` and `bugs show --remote` are the only commands that use the
network. Everything else, including the TUI, reads local files.

Changing an issue's state on the remote tracker isn't supported. `bugs close`
only closes the local item.

## TUI

`bugs tui` opens a list of items next to the selected item's details.

| Key | Action |
|-----|--------|
| `j` / `k`, `↓` / `↑` | move the selection |
| `f` / `b`, `PageDown` / `PageUp` | move a screen at a time |
| `g` / `G`, `Home` / `End` | jump to the first or last item |
| `Enter`, `Tab`, `l` | focus the detail pane |
| `Esc`, `Tab`, `h` | back to the list |
| `/` | filter the list as you type |
| `n` | new item |
| `e` | edit the title |
| `E` | edit the description in `$EDITOR` |
| `m` | add a note in `$EDITOR` |
| `t` | cycle the kind |
| `c` / `r` | close or reopen |
| `d` | delete (asks first) |
| `a` | toggle open or all items |
| `Space` | toggle split or single-pane view |
| `v` | toggle side-by-side or stacked split |
| `q` | quit |

When the detail pane has focus, the movement keys scroll it. The title and
filter prompts support the usual line-editing keys (`Ctrl+W`, `Ctrl+U`,
`Ctrl+A`, `Ctrl+E`).

You can click and scroll with the mouse. To select text with your terminal,
hold `Shift` while you drag.

## Authors

Each item and note records who wrote it. `bugs` picks the first of:

1. the `BUGS_AUTHOR` environment variable
2. `user.name` and `user.email` from git
3. your fallback identity, set with `bugs config --name ... --email ...`
4. `$USER`

Check which one applies with:

```sh
bugs whoami
```

The fallback identity lives in your OS config directory
(`~/.config/bug-catcher/config.toml` on Linux), not in `.bugs/`.

### AI agents

An agent should set `BUGS_AUTHOR` on each command it runs, so that you can tell
its items from yours:

```sh
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs new "Null deref in store::save" -k bug
bugs list --author agent
```

Print the full agent guide with `bugs --agents-manual`. Point your project's
`CLAUDE.md` or `AGENTS.md` at that command.

## Editor

`--edit` and `bugs comment` without text open `$VISUAL`, then `$EDITOR`, then
`vi`. Lines that start with `#` are removed from what you save.
