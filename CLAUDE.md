# CLAUDE.md

Guidance for AI agents (Claude Code and others) working in this repository.

## Authoring items as an agent

This project's own `bugs` tool records who created each item and note. When **you,
an agent, file or comment on an item during a session, always set the
`BUGS_AUTHOR` environment variable** on that invocation so the work is attributed
to you and not to the human you're working with:

```sh
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs new "Null deref in store::save" -k bug
BUGS_AUTHOR="Claude (agent) <agent@bug-catcher>" bugs comment k7q2 "Reproduced with a zero-byte file"
```

`BUGS_AUTHOR` sits at the top of the author-resolution order (see
`src/author.rs`), so it overrides the surrounding git identity for that one
command only. Human-run commands leave it unset and resolve to their git identity
as usual, which keeps agent-authored and human-authored items cleanly
distinguishable (`bugs list --author agent` vs `bugs list --mine`).

Do **not** set `BUGS_AUTHOR` globally or export it for the whole shell — set it
per-command, so it only applies to the calls you make on the user's behalf.

For the full agent-facing usage guide — recording items, kinds, severity,
listing, commenting, closing, and the guardrails to follow — run:

```sh
bugs --agents-manual
```

Any project that uses `bugs` can point its own `CLAUDE.md`/`AGENTS.md` at that
command so agents read the manual before filing their first item.

## Build & test

```sh
cargo build --release    # binary: target/release/bugs
cargo test
```
