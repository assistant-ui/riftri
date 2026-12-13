# CLI reference

Run these from your repository. New to Riftri? Start with `riftri setup`.

## Create a worktree

```sh
riftri doctor --destination ../app-auth
riftri worktree add ../app-auth -b feature/auth main
```

Replace `main` with any starting branch or commit. The result is a normal
Git worktree; uncommitted changes in the original are not copied.

| Option | Use it to |
| --- | --- |
| `-b <branch>` | Create a new branch |
| `--detach` | Work without creating a branch |
| `--sparse-dir <dir>` | Include selected directories; see [sparse checkout](sparse-checkout.md) |

## Inspect

```sh
riftri worktree list
riftri status
```

`status` adds shared bases, storage use, and anything needing attention.

## Move or remove

```sh
riftri worktree move ../app-auth ../app-login
riftri worktree remove ../app-login
```

- Moves must stay on the same volume; mounted OverlayFS worktrees cannot be moved.
- Removal refuses local changes; `--force` discards them.

## Recover and reclaim space

| Command | Does |
| --- | --- |
| `riftri repair` | Resume or roll back an interrupted operation; `riftri status` shows recovery guidance |
| `riftri gc` | Preview unused-base cleanup; apply with `riftri gc --apply` only after reviewing the plan |
| `riftri worktree compact <path>` | Reclaim private storage in a pristine native-clone worktree, full or at its original cone selection; refuses untracked and ignored files |

## Machine-readable output

Every command that reports or changes state accepts `--json` and prints one
versioned report on stdout — `doctor`, `backends`, `status`, `history`, `repair`,
`gc`, and every `worktree` subcommand. Any command accepts `--json-errors`, which
emits one failure receipt on stderr instead of human text.

Report fields use `snake_case` (`schema_version`). Failure receipt fields
use `camelCase` (`schemaVersion`). When using both flags, check the exit code
to select the stream and schema.

```sh
riftri worktree add ../app-auth -b feature/auth --json --json-errors
```

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | Operational failure — Git, storage, journal, or I/O |
| `2` | Usage error — bad flag or argument |
| `3` | Policy refusal — Riftri declined; nothing changed |

A policy receipt (under `--json-errors`) means nothing changed, but a failed
`post-checkout` hook can exit with any of these codes after creating the
worktree, so check for the receipt rather than relying on the status alone. See
the [custom harness guide](custom-harness.md) for driving these from a runner.

## More options

`--help` works with every command, and `riftri man <dir>` writes a man page
per command. Complete flag, JSON, and recovery contracts: **View .md**.
