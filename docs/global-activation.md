# Global shell activation

Riftri can be present in every new sh, bash, zsh, or PowerShell session without
enabling every repository. These are separate controls:

```text
shell profile evaluates hook     repository has riftri.enabled=true
             |                                  |
             +---------------+------------------+
                             |
                 supported worktree commands
                    use Riftri transactions
```

Adding this line to a user-owned shell profile globally enables the lightweight
Git interception layer for that user:

```sh
eval "$(riftri shell hook zsh)"
```

Windows PowerShell uses explicit evaluation as well:

```powershell
Invoke-Expression ((riftri shell hook powershell) -join [Environment]::NewLine)
```

Riftri never adds or removes that line. In repositories without `riftri enable`,
and outside Git repositories, the shim immediately starts the captured real Git
executable. Non-worktree Git commands are delegated in enabled repositories too,
as are worktree subcommands other than `add`, `remove`, `move`, and `prune`,
without inspecting the repository first.

## Which `git worktree add` forms are optimized

In an enabled repository the shim optimizes a small set of `git worktree add`
forms, runs a few others as plain Git, and refuses everything else. Riftri never
quietly turns an optimized add into a full checkout.
An optimized add always uses `<common-git-dir>/riftri` for state, so a
destination on another volume needs an [explicit add with `--state-dir`](troubleshooting.md#worktree-creation).

Optimized:

- `git worktree add -b <new-branch> <path> [<commit-ish>]`
- `git worktree add --detach <path> [<commit-ish>]`, or `-d`
- `git worktree add <path> <existing-local-branch>`
- any of these with `-q`/`--quiet`, `--no-quiet`, `--checkout`, or the explicit
  defaults `--no-lock`, `--no-force`, `--no-orphan` and `--no-guess-remote`,
  and short options bundled from `q`, `d` and `b`, such as `-qb task`
- any of these after `git -c branch.autoSetupMerge=<value>`, which only decides
  the new branch's upstream and applies as it does with plain Git

Run by plain Git, unchanged:

- `git worktree add -h` and `--help`.
- An add that carries only global options that can't change a checkout:
  `--no-optional-locks`, `--no-advice` and `--literal-pathspecs`.
- An otherwise-optimized form whose start point is a `HEAD` with no commit, as
  in a freshly initialized repository or on an orphan branch. A refused form,
  such as a bare path, is still refused there.

Refused before anything is created. The command exits with status 1 and prints
`Error: unsupported enabled Git worktree command: …`, which names the fix. This
is not the CLI's policy exit code 3.

| Refused form | Example | Use instead |
| --- | --- | --- |
| A bare path, where Git would name a new branch after it | `git worktree add view` | `-b <new-branch>` or `--detach` |
| A second argument that is a tag | `git worktree add view v1` | `--detach` or `-b <new-branch>` |
| A second argument that is a raw commit | `git worktree add view HEAD~1` | `--detach` or `-b <new-branch>` |
| A second argument that is a remote-tracking ref | `git worktree add view origin/feature` | `-b <new-branch>` or `--detach` |
| A second argument of `HEAD` | `git worktree add view HEAD` | `--detach` or `-b <new-branch>` |
| `-B` | `git worktree add -B task view` | `-b`, or `RIFTRI_BYPASS=1` |
| `-f` or `--force` | `git worktree add -f -b task view` | `RIFTRI_BYPASS=1` |
| `--lock` | `git worktree add --lock -b task view` | `git worktree lock` afterwards, or `RIFTRI_BYPASS=1` |
| `--reason` | `git worktree add --reason wip -b task view` | `RIFTRI_BYPASS=1` |
| `--orphan` | `git worktree add --orphan -b task view` | `RIFTRI_BYPASS=1` |
| `--track` | `git worktree add --track -b task view origin/feature` | `RIFTRI_BYPASS=1` |
| `--no-track` | `git worktree add --no-track -b task view origin/feature` | `RIFTRI_BYPASS=1` |
| `--guess-remote` | `git worktree add --guess-remote view` | `-b <new-branch>`, or `RIFTRI_BYPASS=1` |
| `--no-checkout` | `git worktree add --no-checkout -b task view` | `RIFTRI_BYPASS=1` |
| `--sparse` or `--sparse-dir` | `git worktree add --sparse -b task view` | `riftri worktree add --sparse-dir`, or `RIFTRI_BYPASS=1` |
| Any other option | `git worktree add --unknown -b task view` | `RIFTRI_BYPASS=1` |
| A short option outside `q`, `d` and `b` | `git worktree add -qf -b task view` | `RIFTRI_BYPASS=1` |
| A global option that could change the checkout | `git -c core.autocrlf=true worktree add -b task view` | `RIFTRI_BYPASS=1` |

`RIFTRI_BYPASS=1 git worktree add …` runs the command as ordinary Git, which
creates a full checkout that Riftri does not manage.

## Inspect and reverse it

`riftri shell status [repository]` recognizes the temporary shim inherited from
`riftri exec`, including nested process scopes, as well as durable shell hooks.
Repository consent is still reported separately; an active process scope does
not enable a repository. The temporary directory is passed only to the child
environment and does not change the parent shell or its cache settings.

`riftri shell status [repository]` reports whether the current process inherited
a complete hook and whether the selected repository opted in. Effective optimized
interception also requires that `RIFTRI_BYPASS` is not `1`, `true`, or `yes`
(case-insensitive). When bypass is active, status identifies `RIFTRI_BYPASS` as
the reason without reporting that the hook is inactive. A path outside any
repository is reported as `Repository: none`, a bare repository as
`Repository: bare`, and a repository that could not be inspected as
`Repository: unavailable (<reason>)` with its opt-in state unknown.

Remove Riftri from the current shell with:

```sh
eval "$(riftri shell deactivate zsh)"
```

PowerShell:

```powershell
Invoke-Expression ((riftri shell deactivate powershell) -join [Environment]::NewLine)
```

The hook records its absolute shim directory in `RIFTRI_SHELL_SHIM_DIR`, so
status and deactivation keep using that path after the current directory
changes.

This removes every Riftri shim-directory entry from `PATH` — the durable
shell-hook shim and any process-scoped `riftri exec` shim entries, including
nested scopes — and unsets the shim variables (`RIFTRI_REAL_GIT`,
`RIFTRI_SHIM_ACTIVE`, `RIFTRI_SHELL_SHIM_DIR`, and
`RIFTRI_PROCESS_SHIM_DIR`). Evaluated inside a
`riftri exec` session, it therefore ends Git interception for the rest of that
session; the parent `riftri exec` still removes its temporary shim directory
when the command exits. It does not disable a repository. If the hook is in a
profile, remove that profile line yourself before opening another shell.
Remove the line before uninstalling a globally installed `riftri` package so
new shells do not print a command-not-found error while evaluating the stale
profile command.

Independently of deactivation, every Riftri Git shim fails safe: each shim
directory records the captured real Git path at creation, so a shim whose
environment was stripped some other way — a tool that scrubbed the
`RIFTRI_*` variables, for example — delegates `git` invocations to the real
executable unchanged instead of answering as Riftri or intercepting anything.

## Compatibility matrix

The automated suite covers the behaviors that make broad shell activation
non-disruptive:

| Area | Verified behavior |
| --- | --- |
| sh, bash, zsh | Every installed supported shell can evaluate the same hook. CI always requires sh and exercises the other shells when installed. |
| Windows PowerShell | The hook installs a real `git.exe` shim, is tested as current-session-only and reversible, and exercises optimized creation on a disposable ReFS volume. |
| Disabled repository | Normal Git creates an ordinary linked worktree and no Riftri state. |
| Enabled repository on APFS | Supported adds create clean, real Git worktrees through strict native clones. |
| Quiet adds | Intercepted `git worktree add --quiet` commands print no success message. Errors remain visible. |
| Child tools | Plain-shell, `claude`, and `codex`-named child harnesses inherit interception without Riftri-specific prompts. |
| Shared storage | Three child-created views reuse one immutable base while keeping separate writable views. |
| Delegation | Standard input, standard output, standard error, and exit status match direct Git for passthrough commands; a signalled child produces the conventional `128 + signal` shell status. |
| Delegation cost | Common builtins such as `status`, `cat-file`, `rev-list`, and `for-each-ref` start exactly one Git process through the shim. The shim reads an alias only for a command it cannot prove Git runs itself. |
| Repeated activation | The shim is placed first on `PATH` without accumulating leading entries. |
| Deactivation | All shim entries and environment markers are removed from the current shell. |
| Unsupported platforms | The npm launcher works, but mutation remains an explicit unsupported-backend error until a native backend exists. |

Run the matrix with the workspace tests. A non-gating release-mode latency probe
is also available:

```console
$ cargo test --release -p riftri-cli --test global_activation \
    global_shim_passthrough_latency_benchmark -- --ignored --nocapture
```

The latency probe reports direct and intercepted process startup per operation.
It has no fixed timing assertion because host load dominates small process
benchmarks; correctness gates must not become flaky.

One development run on macOS on 2026-09-09, using 50 release-mode invocations
of `git --version`, measured 10.48 ms per direct invocation and 12.93 ms per
intercepted invocation: about 2.45 ms of shim overhead per Git process. This is
an observation, not a performance guarantee. Riftri is absent from ordinary
file reads and writes, so this startup cost does not apply to editor, build, or
test filesystem traffic.

## Boundaries and edge cases

- The hook and `riftri exec` require Git 2.36 or newer and refuse an older Git
  with `unsupported-git-version` before changing `PATH`. The shim relies on
  that release: it never asks Git for an alias named after one of the builtins
  it knows, because Git runs those builtins first, and some of them (such as
  `switch` and `restore`) are not builtins in older Git. The shim does not
  re-check the version on each delegated command, so a Git replaced in place by
  an older release mid-session is noticed only by the next hook or
  `riftri exec`.
- Managed `git worktree remove` and `git worktree move` commands accept a unique
  path suffix, such as a basename. Riftri resolves the selector through Git's
  inventory before it selects the lifecycle journal or rejects unsupported options.
  If a suffix matches multiple worktrees, Git's literal-path rules still apply.
- With an existing directory `parking`, `git worktree move view parking` moves
  the managed worktree to `parking/view`. The child takes the worktree's
  registered name even when the command names the source through a symlink.
  Riftri refuses an existing child, including an empty directory that plain Git
  can replace on POSIX.
- Shell aliases and functions named `git` take precedence over `PATH`; Riftri
  cannot intercept them. Use `command git` or remove the alias/function when
  optimized lifecycle handling is required.
- Tools that use libgit2/JGit, call Git by an absolute path, replace `PATH`, or
  clear the environment bypass the shim. They continue to behave as they did
  before Riftri, but their worktree lifecycle operations are not optimized.
- `sudo`, containers, IDEs, GUI applications, and already-running terminals may
  use a different environment from a newly opened shell. Check the exact
  environment with `riftri shell status`.
- A pre-existing Git wrapper is captured as the real Git command. A wrapper that
  recursively resolves `git` through the modified `PATH` can loop; configure
  that wrapper to call its underlying Git by absolute path or use process-scoped
  `riftri exec` instead.
- Exporting `RIFTRI_BYPASS=1` disables optimization for that environment. This is
  an intentional escape hatch, not a safe way to mutate a managed lifecycle
  behind Riftri's journals.
- Repository consent is local Git configuration shared by that repository's
  linked worktrees. It is not copied to unrelated clones and is removed with
  `riftri disable`.
- Global shell activation adds one Rust shim process before delegated Git
  commands. It does not put Riftri in the filesystem read/write hot path; normal
  file access, builds, tests, and editor operations have no Riftri process or
  daemon overhead.

Keep valuable changes committed or backed up, and use `riftri status` plus
`riftri repair` when a lifecycle operation is interrupted.
