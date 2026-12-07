# Storage format

This page describes how `bugs` stores a tracker on disk.

## Layout

```
.bugs/
  config.toml     # project settings: doc directories, tracker backends
  version         # on-disk format version
  items/
    k7q2c9fhw4tam1x8v0bd3r6pzm.toml
    m3xa5e0q1v2k8tnd7f4w6yhb9g.toml
```

Commit the whole `.bugs/` directory. It holds no credentials.

## Item file

Each item is one TOML file named after its id:

```toml
id = "k7q2c9fhw4tam1x8v0bd3r6pzm"
kind = "bug"
title = "Crash on empty file open"
description = "Segfaults when opening a zero-byte file."
author = "Ada Lovelace <ada@example.com>"
severity = 0
state = "closed"
resolution = "fixed"
created_at = "2026-07-12T22:59:03Z"
updated_at = "2026-07-29T17:27:37Z"

[[remote]]
backend = "sc"
id = "4821"

[[doc]]
path = "docs/netplay.md"
section = "rollback"

[[notes]]
timestamp = "2026-07-13T09:12:00Z"
author = "Ada Lovelace <ada@example.com>"
body = "Reproduced on Linux with an empty .txt"
```

* id: a random UUID in base32 (26 characters).
* kind: `bug`, `todo` or `note`.
* severity: `0` (most important) to `5` (least). Omitted when untriaged.
* state: `open` or `closed`.
* resolution: `fixed`, `wont-fix`, `duplicate`, `invalid` or `done`. Present only once closed.
* `[[remote]]`: a link to an external tracker issue. An item can have several.
* `[[doc]]`: a link to a project doc, with an optional section anchor.
* `[[notes]]`: the comment thread, oldest first.

Empty optional fields are left out of the file.

## Project config

`config.toml` holds the project's doc directories and tracker backends:

```toml
docs = ["docs", "design/notes"]
default_backend = "sc"

[backends.sc]
kind = "shortcut"
token_env = "SHORTCUT_API_KEY"

[backends.sc.settings]
workspace = "acme"
```

`token_env` names the environment variable that holds the token. The token
itself is never stored. Each backend reads its own `settings` values.
