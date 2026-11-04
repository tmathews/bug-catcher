# bugs — agent manual

You are an AI agent. `bugs` is a tiny file-based bug/task tracker whose state
lives in a `.bugs/` directory committed alongside the project. When a project
asks you to record a bug, task, or note, use this tool instead of ad-hoc TODO
comments or scratch files.

Print this manual any time with `bugs --agents-manual`. Any command accepts
`--help` for its full set of flags.

## 1. Attribute your work: set BUGS_AUTHOR (required on writes)

When **you, an agent,** create or change an item, set the `BUGS_AUTHOR`
environment variable on that command so the item is attributed to you, not to the
human you are working with:

```sh
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>"
```

Use your own agent/model identity for the value. `BUGS_AUTHOR` overrides every
other author source, so `bugs whoami` then reports `(source: BUGS_AUTHOR env)`.
Without it, `bugs` falls back to the repo's git identity and stamps the item as
the human — hiding that an agent did the work.

- **Required** on every *writing* command: `new`, `edit`, `comment`, `close`,
  `reopen`, `delete`, `link`, `unlink`.
- **Not needed** on read-only commands: `list`, `show`, `search`, `docs`,
  `whoami`.
- Set it **per command** (inline, as shown below), not exported for the whole
  shell, so it only applies to the calls you make on the user's behalf.

## 2. Record an item

```sh
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" \
  bugs new "Null deref in store::save" -k bug -s 1 \
  -d "Repro: save an item with an empty title -> panic in save()."
```

`new <TITLE>` flags:

| Flag | Meaning |
| --- | --- |
| `-k, --kind <KIND>` | `bug`, `todo`, or `note` (default `bug`) |
| `-d, --description <TEXT>` | Longer description (inline; prefer this) |
| `-s, --severity <0-5>` | Importance: **0 = most important, 5 = least**; omit if untriaged |
| `-e, --edit` | Opens `$EDITOR` for the description — **do not use as an agent**; it blocks on an interactive editor |

Kinds:

- **bug** — something is broken or incorrect (the default).
- **todo** — actionable work that isn't a defect (feature, refactor, chore).
- **note** — context, an observation, or a decision worth recording; not itself a
  unit of work.

Severity is optional. Set it when you can judge importance; reserve `0` for the
most critical items. Leave it off if you genuinely can't tell.

## 3. Find and read items (no BUGS_AUTHOR needed)

```sh
bugs list                     # open items only (default)
bugs list -a                  # include closed items
bugs list -s closed           # only closed
bugs list -k bug              # only bugs
bugs list --severity 0        # only level-0 (most important) items
bugs list --author claude     # author substring match (case-insensitive)
bugs list --mine              # items authored by the resolved identity
bugs show <ID>                # full item + its comment thread
```

Filters combine. **Search before filing**: run `bugs search <words>` (see
section 6) or scan `bugs list` for an existing item, so you don't create a
duplicate.

`<ID>` is the short id printed by `bugs list` (e.g. `k7q2`; a leading `#` is
fine). Any unique prefix of an item's id works, and so does an old-style number
(`7`) on items migrated from the numeric-id format. Copy ids from `bugs list`
or `bugs show` output, and never guess or invent one. If a command answers that
an id "matches more than one item", re-run it with one of the longer ids it
lists.

## 4. Update, comment, close

```sh
# Edit fields
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" \
  bugs edit <ID> -t "New title" -d "New description" -k todo --severity 2

# Append to the item's thread (omit the body to open $EDITOR — avoid as an agent)
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" \
  bugs comment <ID> "Confirmed repro on Linux; not reproducible on macOS."

# Close (default resolution: fixed) / reopen
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs close <ID> -r fixed
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs reopen <ID>
```

`edit <ID>` flags: `-t/--title`, `-d/--description`, `-k/--kind`, `-s/--state`
(`open`/`closed`), `--severity`, `-r/--resolution`, `-e/--edit` (editor — avoid).
Note that on `edit` the short `-s` is `--state`; severity is long-only
(`--severity`). On `new` there is no state flag, so `-s` there is `--severity`.

Resolutions (`close -r` / `edit -r`): `fixed`, `wont-fix`, `duplicate`,
`invalid`, `done`.

Prefer `close` over `delete` so history is preserved. `bugs delete <ID>` removes
an item **permanently** — only for items created in error.

## 5. Link an item to an external tracker

If the work is also tracked in a tracker the team uses elsewhere (Shortcut,
Redmine, ...), record a reference to it. References are written `backend#id`:

```sh
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs link <ID> sc#4821
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" \
  bugs new "Port the loader" -k todo --link sc#4821

bugs unlink <ID> sc#4821          # drop one reference
bugs unlink <ID> --all            # drop every reference on the item
```

A reference is a pointer and nothing more — no title, state, or thread from the
remote issue is copied locally. **Do not** paste remote issue contents into an
item's description or thread to compensate; the reference is the record, and
duplicated remote data goes stale silently.

Only link to an id the user gave you or that you read from the repository. Never
guess an issue number: a plausible-looking wrong id is worse than no link,
because it reads as verified.

Valid aliases come from the project's configuration:

```sh
bugs config backend list          # read-only; shows the aliases you may use
```

Setting backends up is the human's job — do **not** run `bugs config backend
add/set/remove` unless asked to. It writes `.bugs/config.toml`, which is
committed and shared with everyone on the project.

To read a linked issue — its description, status, and comment thread:

```sh
bugs backend show sc#4821         # one external issue
bugs show <ID> --remote           # a local item, then the issues it references
bugs backend list --kind bug      # browse the tracker to find an id
```

These are the **only** commands that use the network; they need the backend's
token present in the environment and will fail cleanly if it isn't. Everything
else works offline.

Read remote issues for context, but do not copy what you find into the local
item's description or thread — the reference is the record. And `bugs close`
only closes the local item; it does not touch the tracker.

## 6. Project docs

Many projects keep design notes, specs and runbooks as markdown in `docs/`.
`bugs` reads them (it never stores or moves them), so you can find what a
project already knows before you change it. When run inside a project,
`bugs --agents-manual` ends with a list of that project's docs.

```sh
bugs search rollback state           # items AND doc sections; every term must match
bugs search NRE --items --open       # only open items (--docs: only docs)
bugs search overlays --json          # structured results

bugs docs                            # every doc: title, last change, items tied to it
bugs docs show netplay               # outline with #anchors, items per section
bugs docs show netplay#rollback      # just that section's text
```

**Search before you file and before you design.** `bugs search` covers items
(closed ones too: a fixed bug often explains the code you're reading) and doc
sections. It doesn't search source code; use ripgrep or your own search tools
for that. Read a section with `bugs docs show <doc>#<anchor>` rather than the
whole file.

Connect docs and items so the next reader can follow them:

- In a doc, **cite an item by its id**: `#k7q2`, copied from `bugs list`. Never
  write an old number (`#52`) or a guessed id.
- On an item, **link the doc section it concerns**:
  ```sh
  BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs link <ID> docs/netplay.md#rollback
  ```
  A unique prefix of the anchor, or the heading text, is enough; `bugs docs
  show` lists the anchors.

**Keep docs true.** When your change alters what a doc describes, update the
doc in the same change. `bugs close` lists the docs that reference the item;
read each one and fix what's now wrong (an *Open questions* entry that's
answered, a step that changed). After editing docs, run:

```sh
bugs docs check                      # exits 1 on errors: dangling links, old numbers
```

Fix what it reports. `bugs docs check --fix` only rewrites old item numbers to
ids; it changes files, so mention it to the user rather than running it on a
tree with unrelated edits.

## 7. Guardrails for agents

- **Always** set `BUGS_AUTHOR` on writing commands. Never hand-edit the
  `.bugs/*.toml` files directly.
- **Never** use `-e/--edit`, or a bodyless `bugs comment <ID>` — they open an
  interactive `$EDITOR` and will hang a non-interactive agent. Always pass the
  text inline with `-d` / a comment body.
- `bugs tui` is an interactive terminal UI for humans; do not launch it.
- If commands print `run \`bugs migrate\``, tell the user rather than migrating
  on your own: migrating renames every item file and is theirs to commit.
- Commands find the nearest `.bugs/` by walking up from the current directory, so
  they work from any subdirectory. If none exists, `bugs init` creates one.
