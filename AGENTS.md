# AGENTS.md

This file guides AI coding agents working in this repository.

Before you file your first item, read the agent manual:

```sh
bugs --agents-manual
```

## Authoring items

Set `BUGS_AUTHOR` on every `bugs` command that writes, so that your items and
notes are credited to you and not to the user:

```sh
BUGS_AUTHOR="<Agent name> (agent) <agent@bug-catcher>" bugs new "Null deref in store::save" -k bug
BUGS_AUTHOR="<Agent name> (agent) <agent@bug-catcher>" bugs comment k7q2 "Reproduced with a zero-byte file"
```

Use your own name (`Claude (agent)`, `Codex (agent)`). Set the variable on each
command, never export it for the whole shell, because the user's own commands
must keep resolving to their git identity.

## Build and test

```sh
cargo build --release
cargo test
```
