# Node API

The `riftri` npm package ships a programmatic API alongside the CLI. Install
it once and you get both the `riftri` command and a typed client.

```sh
npm install riftri
```

```js
import { Riftri } from "riftri";

const riftri = new Riftri({ repository: "/path/to/repo" });

if (await riftri.isOptimizable("../task-1")) {
  const created = await riftri.worktree.add("../task-1", { branch: "agent/task-1" });
  console.log(created.backend, created.reused_base);
}
```

The client runs the CLI's native binary, so there is nothing else to download
or configure. TypeScript types ship with it.

## Methods

| Method | Returns |
| --- | --- |
| `doctor({ destination })` | Backend, readiness, blockers. Creates nothing |
| `backends(path?)` | Storage backend capabilities for the target volume |
| `isOptimizable(destination)` | `boolean` — the common `doctor` question |
| `enable()` / `disable()` | Per-repository opt-in |
| `worktree.add(path, opts)` | Backend, base, `reused_base`, journal path, `metadata` |
| `worktree.list()` | Schema 1 inventory of one state directory (configured or default), with `allocated_bytes` and `metadata` |
| `worktree.list({ allStates: true })` | Schema 2 inventory of every registered state directory, with `state_directory` on each worktree |
| `worktree.owner(path)` | Managing `state_directory`, or `null` if unmanaged |
| `worktree.inspect(paths)` | Batch ownership, backend, and mount readiness |
| `worktree.remove(path, { force })` | Refuses a dirty worktree unless forced |
| `worktree.move` / `compact` / `prune` | Lifecycle operations |
| `status()` | Bases, totals, pending operations, diagnostics |
| `history()` | Every recorded worktree, including removed ones |
| `repair()` | Resume or roll back after an interrupted run |
| `gc({ apply })` | Plan, or reclaim unreferenced bases |

`run(args)` runs anything not wrapped.

The all-states list, `owner`, and `inspect` ignore the client's `stateDir`.
See the [`riftri worktree list` CLI reference](https://github.com/assistant-ui/riftri/blob/main/docs/cli.md#riftri-worktree-list).

`worktree.add(path, { meta: { agent: "codex" } })` records a label, returned in
each worktree's `metadata`.

## Errors

Failures throw a `RiftriError` carrying the parsed receipt and exit code:

```js
try {
  await riftri.worktree.add("../task-1", { branch: "agent/task-1" });
} catch (error) {
  if (error.isPolicyRefusal) {
    // Exit 3. Riftri declined and changed nothing — fall back to plain Git.
  } else if (error.isBusy) {
    // A live process holds the lock; waiting and retrying is correct.
  } else if (error.isStorageFull) {
    // Free space. Run error.receipt.nextCommand if present.
  } else if (error.needsRepair) {
    await riftri.repair();
  }
}
```

`isPolicyRefusal`, `isUsageError`, `isBusy`, `isStorageFull`, and `needsRepair`
cover the branches that matter; `error.receipt` has `code`, `category`, `phase`,
`cleanup`, `recovery`, and `nextCommand`.

## Availability

`npm install riftri` works on macOS, Linux, and Windows (x64 and ARM64), and
installs the CLI with the client.

See the [custom harness guide](custom-harness.md) for the lifecycle a runner
should drive, and [`examples/`](https://github.com/assistant-ui/riftri/tree/main/examples)
for runnable versions.
