# Git LFS

Riftri uses Git LFS files whose objects are already present locally; it does
**not** download them during worktree creation.

## Fetch before creating

```sh
git lfs fetch
riftri doctor --destination ../app-auth
```

If the checks pass:

```sh
riftri worktree add ../app-auth -b feature/auth main
```

## What can block it

- Missing or invalid local LFS objects.
- Custom LFS storage, filter commands, or pointer extensions.
- Sparse worktrees with LFS paths are not supported yet.

Git LFS's own `post-checkout` hook does not block creation: Riftri runs it
after creating the worktree, honoring `core.hooksPath`, exactly as
`git worktree add` would. Full eligibility and object-verification rules:
**View .md**.
