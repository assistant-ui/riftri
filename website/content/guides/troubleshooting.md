# Troubleshooting

Start in the repository with your destination:

```sh
riftri doctor --destination ../app-auth
riftri status
```

Read the reported blocker before retrying; Riftri stops rather than silently
making a full copy.

## Command not found

Follow the installer's printed PATH instructions, then run `riftri --version`.
On Linux, a runtime error can mean the wrong glibc/musl binary; rerun the
[installer](installation.md).

## Unsupported storage or checkout

Even if doctor reports ready, a managed worktree on another volume needs an explicit
add such as `riftri worktree add /Volumes/Work/app-auth --detach --state-dir /Volumes/Work/riftri-state`
with both paths on that volume.

Check [filesystem compatibility](filesystem-compatibility.md). Custom
filters and submodules also block creation. Missing LFS objects:
[Git LFS](git-lfs.md). Partial checkout: [sparse directories](sparse-checkout.md).

## A checkout hook

Riftri runs your `post-checkout` hook after creating a worktree, honoring
`core.hooksPath` (husky included). If the hook fails, the worktree is kept
and the command exits with the hook's code, as with `git worktree add`.

Only a `core.hooksPath` Riftri cannot read as a path, or a `hook.<name>.event`
registration for `post-checkout`, `post-index-change`, or
`reference-transaction`, blocks creation. Do not disable the hook; run
`RIFTRI_BYPASS=1 git worktree add` instead.

## Git is not using Riftri

```sh
riftri shell status
```

You need both repository enablement and an [activated shell or
process](activation.md) in the same terminal or tool. Embedded Git libraries
and absolute Git paths bypass the hook.

## An operation was interrupted

Follow the diagnostic's recovery command. With the default state location:

```sh
riftri repair
```

Keep any custom repository or state-directory arguments. Repair preserves
changed or ambiguous paths. Never delete internal state directories to clear
an error.

## Removal or cleanup is blocked

Commit or back up local changes first; `--force` discards them. If `gc`
reports a base claimed by an interrupted operation, repair that operation
first.

Still stuck? [Open an issue](https://github.com/assistant-ui/riftri/issues)
with your OS, `riftri --version`, and the diagnostic output (review it for
private paths first).
