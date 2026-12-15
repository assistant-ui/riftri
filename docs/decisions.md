# Project decisions

This file records foundational choices so future work does not repeatedly reopen
the product boundary. Change a settled decision only with a documented reason,
compatibility impact, and migration plan.

## Settled decisions

### D001: Riftri accelerates real Git worktrees

Riftri does not create a competing workspace model. A Riftri-backed directory is
a real linked worktree recognized by ordinary Git.

### D002: Git remains the source of truth

Cloning, fetching, branching, checkout, committing, merging, rebasing, and
pushing remain Git operations. Riftri may invoke Git plumbing during worktree
setup but does not reproduce Git semantics.

### D003: activation is opt-in

The explicit `riftri worktree` interface is the baseline. Transparent command
handling is scoped to a process launched through Riftri or to a repository the
user explicitly enables. System-wide interception is not the default.

### D004: no prompt dependency

Correctness cannot rely on Claude, Codex, or another agent remembering a skill or
instruction. Process environment or harness integration provides transparent
activation when desired.

### D005: native filesystems own the hot path

Riftri coordinates creation and cleanup. Normal reads and writes go directly to
APFS, a reflink-capable filesystem, OverlayFS, ReFS, or an explicitly chosen
fallback. FUSE and NFS are not primary backends.

### D006: shared bases are immutable

A live working directory cannot serve as a mutable lower layer. Each shared base
represents an exact Git tree and checkout profile and remains unchanged while a
view references it.

### D007: backend capability is destination-specific

Backend selection is based on the actual target volume and its capabilities,
not merely the operating-system name. Clone and reflink bases may need to exist
on the same volume as the requested worktree.

### D008: implementation language is Rust

The core, Git shim, storage engine, and any mount coordinator are native Rust.
JavaScript may be used for distribution or optional integrations, not for the
filesystem data path.

### D009: full-copy fallback is explicit

If COW cannot be provided, Riftri explains why and follows the configured
policy. It does not silently consume the space of an ordinary checkout.

### D010: filesystem isolation is not sandboxing

Riftri isolates worktree changes. It does not by itself protect the host from
untrusted code. Managed untrusted execution requires a separate VM, microVM,
container, or operating-system sandbox boundary.

### D011: capability results are destination-specific and conservative

Riftri reports `supported`, `unsupported`, or `unavailable` for each backend on
the proposed destination volume. A missing destination is mapped through its
nearest existing ancestor. A result is `unavailable`, rather than optimistic,
when read-only inspection cannot prove a required feature. Full-copy fallback
always requires explicit policy even when it is technically supported.

### D012: repository identity is Git's common directory

Repository identity is the platform-native absolute path returned for Git's
common directory. This is shared by the main and linked worktrees and does not
require interpreting a worktree path as UTF-8. Git object IDs are accepted only
after validating the real Git executable's SHA-1 or SHA-256 output.

### D013: checkout profiles use versioned canonical inputs

The base key contains the repository identity, exact Git tree, destination
volume, and a versioned checkout profile. The profile is a sorted set of raw
byte key/value inputs so discovery order and text encoding cannot change the
identity. If an external checkout influence cannot be represented, the backend
must refuse optimized creation rather than guess that two profiles match.

### D014: add and removal use separate operation journals

An add journal records intent before mutation, advances atomically after each
recoverable step, and has an explicit rollback path from every incomplete
state. Active adds and completed rollbacks are terminal. Removal has its own
forward state machine under `removals/` so cleanup cannot be confused with
reversal of an incomplete add. Journal path encoding preserves platform-native
paths.

Every durable write costs a file flush and a directory flush, so a state that
no reader tells apart from its predecessor, with no work between them, is taken
in memory and not written on its own: `clean-verified` on add and
`base-released` on removal. Both stay in the format, and a journal an earlier
version left in either state recovers exactly as before.

### D015: npm is a distribution layer for native Rust binaries

The public `riftri` npm package contains a small Node.js launcher and exact
optional dependencies on platform-native packages. The launcher selects by OS,
CPU, and Linux libc, then executes the Rust CLI while preserving standard I/O
and exit behavior. It never reimplements Riftri behavior in JavaScript and never
downloads an executable during an install script. Unsupported targets fail with
an explicit explanation.

### D016: the first APFS base is materialized only from Git objects

The explicit APFS prototype uses a temporary isolated Git index to materialize
the exact requested tree. It never seeds a base from a mutable working directory.
Base construction is serialized by a file lock and exposed through atomic rename
plus a durable completion marker. The initial checkout profile is intentionally
narrow: attributes, filters/Git LFS, sparse checkout, submodules, and ambiguous
checkout-changing configuration are rejected rather than approximated.

### D017: repository activation is local Git configuration plus explicit scope

`riftri enable` writes `riftri.enabled=true` to the repository's local Git
configuration, which is shared by its linked worktrees. It does not edit shell
startup files or replace Git globally. It also pins
`gc.worktreePruneExpire=never` in the same local configuration, because `git gc`
prunes worktrees itself and `gc.auto` fires it from ordinary commands such as
`git commit`. Those inner calls resolve `git` from Git's own exec-path, so they
never re-enter the shim and would drop a managed worktree's admin files outside
the journal, stranding its add journal and pinning its retained base. Pruning
stays available through the journaled `riftri worktree prune`. An expiry the
user already set is left untouched, and `riftri disable` removes the value only
when it is still the one Riftri wrote. `riftri exec` prepends a temporary Git
shim only to the selected child process tree and records the exact real Git
executable before changing `PATH`. Its optional `--worktree` binding accepts an
exact live root from Git's worktree inventory, changes only the child working
directory, and remains independent of any agent brand. As an explicit alternative,
`riftri shell hook <sh|bash|zsh|powershell>` prepares a versioned shim in the
user's cache and prints environment changes for the user to evaluate. Windows
atomically installs a real `git.exe` shim so agents that launch Git directly
receive the same behavior as interactive PowerShell commands. Riftri never
evaluates the hook or edits a shell profile itself. In either scope, the shim delegates
commands outside enabled repositories and non-worktree Git commands unchanged.
Worktree subcommands other than `add`, `remove`, `move`, and `prune` are
delegated the same way, before the repository is inspected: Git takes the
subcommand only from the next argument and matches it exactly, so nothing else
there can reach a lifecycle operation.
Unsupported optimized add forms fail visibly; `RIFTRI_BYPASS=1` is the explicit
ordinary-Git escape hatch. Interception never hides Git from the caller:
`git worktree add -h` and `--help` print Git's own usage, and an add carrying
only global options that cannot change a checkout — `--no-optional-locks`,
`--no-advice`, `--literal-pathspecs` — runs as ordinary Git instead of failing,
because editors pass those on every invocation. An add whose start point is a
`HEAD` with no commit — a freshly initialized repository, or an orphan branch —
also runs as ordinary Git: there is no tree to clone, and Git may create an
orphan worktree there. Riftri refuses it before recording or creating anything,
then hands the unchanged command to Git. Without `-b` or `--detach`, a
second positional is optimized only when it names an existing local branch;
a tag, a raw commit, a remote-tracking ref, or `HEAD` would make ordinary Git
detach or create a tracking branch, so Riftri refuses before any Git process
runs and names `--detach`, `-b <new-branch>`, and the bypass.

Shell activation and repository consent remain deliberately independent.
Status reports both. Deactivation is emitted as shell code because a child
process cannot modify its parent environment; Riftri never claims that running
the command without `eval` changes the current shell. If a user added the hook
to a profile for global per-user activation, only that user removes the profile
line. Deactivation removes every recognizable shim scope — the durable cached
shim and process-scoped `riftri exec` entries alike — because removing only one
would leave a `git`-named shim on `PATH` without its delegation environment.
Independently, every shim directory records the captured real Git path at
creation, and a shim whose environment is missing or inconsistent delegates to
that real Git unchanged: a degraded scope must fall back to ordinary Git
behavior, never shadow it.

### D018: removal moves forward and accounting is journal-derived

Clean Riftri removal records intent only after an initial clean check, invokes
Git without `--force`, and moves forward to completion rather than trying to
reconstruct a deleted writable view. Recovery rechecks a still-present view and
preserves it if it changed. A native view is never deleted in place. One atomic
rename moves it to a journal-derived quarantine, Git unregisters the missing
path, and only then is the quarantine deleted. An interrupted delete therefore
cannot leave a half-deleted view that is still registered, a state recovery
could not tell apart from user changes (#447). Active reference counts are derived from terminal
add and removal journals instead of maintained as a second mutable counter.
That derivation reads the journals alone: an add journal that is neither rolled
back nor removal-complete still counts its base even when Git no longer
registers its destination, so the read-only status report cannot describe a base
as unreferenced while the collector protects it (#600).
Each state diagnostic carries a typed `BaseCountImpact` saying whether it can
conceal a reference, and only a diagnostic that can makes the counts
unconfirmed. New diagnostics default to the conservative value, so an
unclassified one keeps the cautious answer rather than silently asserting
completeness (#603).
Zero-reference bases remain cached until the explicit garbage collector is
applied; collection is journaled and independently validates that no active or
incomplete operation references the base.
Filesystem-allocated byte totals are diagnostic and may count shared blocks;
volume-delta tests remain the proof of physical sharing.

### D019: garbage collection is explicit, locked, and recoverable

`riftri gc` is a read-only plan unless the user supplies `--apply`. Applied
collection records intent before mutation, takes the same per-base lock as base
construction, and reloads durable add/removal journals before removing a base.
Every non-rolled-back add without a completed removal protects its base,
including interrupted adds and removals. The collector removes the completion
marker before making the base directory writable and atomically quarantining it;
recovery then removes only the exact journaled quarantine path. A reference that
appears before mutation cancels collection rather than risking a live base.

### D020: unexplained state is diagnosed but not inferred safe

`riftri status` compares on-disk state with versioned layout roots, decoded
journals, immutable-base completion markers, and object-ID coordination locks.
It reports unmatched paths and missing active-journal targets with an actionable
reason. Diagnostics do not turn an unjournaled artifact into a cleanup target;
automatic repair and garbage collection remain limited to paths authorized by a
validated durable journal.

### D021: managed move and prune use forward-only journals

A managed `worktree move` records its source, destination, repository, and
source add operation before asking Git to move the linked worktree. Recovery
reconciles the two safe observable states, then atomically updates the active add
journal and completes the move journal. Cross-volume moves are rejected because
their storage semantics are not an atomic same-volume rename. Before `worktree prune`, Riftri
requires every active managed view to exist and remain in Git's structured
inventory and refuses to proceed while another lifecycle journal is pending.
Prune can then be repeated safely during recovery. Unsupported configured or
forced forms fail closed for managed state, quoting the arguments actually
passed. A prune that only reports — `-n`/`--dry-run`, `-v`/`--verbose`,
`-h`/`--help` — removes nothing and is delegated to real Git unchanged, and a
plain prune still takes the journaled path under global options that cannot
change what a prune would remove.

### D022: deterministic in-tree attributes and canonical local Git LFS are resolved safely

Riftri asks the installed Git executable to resolve attributes from the exact
requested tree through an isolated temporary index; it does not parse attribute
patterns itself. Native backends accept the built-in `text`, `eol`, and `binary`
checkout semantics, the checkout-neutral `diff` and `merge` records (unset by
`binary` or naming a diff or merge driver), plus GitHub's linguist metadata attributes
(`linguist-generated`, `linguist-vendored`, `linguist-documentation`,
`linguist-detectable`, `linguist-language`) and Git's `whitespace` attribute,
which never participate in checkout and therefore cannot change materialized
bytes. The tree ID already
makes these rules part of the immutable-base identity.

Git LFS is accepted only for paths whose resolved in-tree attributes are
exactly `filter=lfs diff=lfs merge=lfs -text`. Riftri requires the standard Git
LFS clean/smudge configuration, permits only the standard optional process
command, rejects custom `lfs.storage`, and requires a working `git lfs` command.
The committed blob must be a strict, extension-free, three-line v1 pointer. Its
object must already exist under the common Git directory's default LFS object
store as a real file with the declared size. Materialization streams that object
through SHA-256 verification into the isolated staging tree before the base is
renamed or marked complete; it never performs an implicit fetch. Git LFS
version/configuration plus each native path, object ID, and size are included in
the versioned checkout profile. This gives common local Git LFS repositories a
deterministic path without authorizing arbitrary filter execution while shared
bases are built.

APFS cold expansion may prepare a descriptor-bound native clone for local
objects of at least 8 MiB, but only for same-volume, caller-owned, single-link
files with matching ownership and no private metadata. The private clone is
fully SHA-256 verified before replacing its unchanged staging pointer. Other
cases keep verified streaming. Clone failures do not silently copy, no
verification cache is introduced, and no live worktree file is replaced by
this optimization. Staging remains owned by the existing add journal.

Custom filters, pointer extensions, custom LFS storage, working-tree encodings,
ident substitution, legacy or unknown attributes, a nonempty repository-local
`info/attributes` file, and global or system differences outside the
checkout-neutral allowlist remain fail-closed. The
new checkout-profile namespace prevents reuse of bases built under the earlier
policy.

### D023: Linux reflinks use an active unnamed-file probe

Linux worktree creation supports Btrfs and reflink-enabled XFS through the
kernel `FICLONE` ioctl. Before Git metadata or Riftri state is mutated, Riftri
actively clones between unnamed files on the destination volume and verifies
that a private write does not change the source. Unnamed files make probe
cleanup automatic after normal exit or interruption. The state directory is
then required to resolve to the same volume, and every view file must reflink;
an ioctl failure rolls the journaled operation back and never triggers a byte
copy. Read-only diagnostics remain conservative for XFS because its per-volume
reflink feature cannot be proven from the filesystem name alone.

### D024: Windows ReFS uses an active destination probe and aligned block clones

Windows worktree creation supports ReFS through
`FSCTL_DUPLICATE_EXTENTS_TO_FILE`. Before Git metadata or Riftri state is
mutated, Riftri block-clones between delete-on-close files on the destination
volume and verifies that a private write does not change the source. View files
are temporarily made sparse before they are pre-sized, avoiding allocation of
zero-backed clusters that would immediately be replaced by cloned extents. They
then inherit the source's sparse and integrity-stream settings. Aligned data is
cloned in requests below 4 GiB; only the final unaligned tail, which is smaller
than one filesystem cluster, is copied to satisfy the Windows API contract. A
failed aligned clone aborts and rolls the journaled operation back instead of
silently creating a full copy. ReFS is the only supported Windows mutation
filesystem in this slice; alternatives for ordinary NTFS remain an explicit
design question.

### D025: Git worktree metadata mutation is repository-serialized

Git's shared `worktrees/` administration is not safe to mutate through multiple
simultaneous `git worktree add` processes on every supported Git/platform pair.
Riftri therefore holds a repository-local lock around each Git worktree
metadata mutation and the corresponding journal transition. Immutable-base
preparation and native COW view creation remain independently concurrent. The
lock lives in the common Git directory so separate Riftri state directories
cannot race the same repository.

### D026: custom state directories have repository-local discovery locators

An explicit add that uses a non-default state directory records its canonical
absolute path as a multi-valued `riftri.stateDirectory` entry in the
repository's local Git configuration before operation intent is written. This
locator lets the process-scoped and shell Git shims find lifecycle journals
that must remain on another COW-capable volume. Remove and move route through
the state directory that owns the matched add journal. Prune revalidates every
registered state directory before Git changes shared worktree metadata.
Missing, relative, or unsafe registered paths fail closed; a locator never
authorizes deletion and does not replace the operation journals as recovery
authority.

### D027: OverlayFS support starts with an isolated active probe

Linux OverlayFS cannot be accepted from `/proc/filesystems` alone because
mount permission, upper/work filesystem compatibility, and copy-up behavior are
destination- and execution-context-specific. Riftri therefore creates temporary
lower, upper, work, and merged directories on the destination volume and tests
an actual mount in a forked private mount namespace. The probe verifies a lower
read, a private write, the unchanged lower file, and the copied-up upper file,
then unmounts and removes its paths. The child resolves the probe root after
entering its new mount namespace, then fixed relative names identify the layers.
This prevents stale references to the caller's namespace and avoids OverlayFS
option-delimiter ambiguity. The initial options were explicit (`userxattr`,
`index=off`, `metacopy=off`, and `redirect_dir=nofollow`). D034 replaces that
initial metadata policy so a real ordinary-user checkout can retain a
permission-protected lower layer. A permission failure is `unavailable`, not
evidence that the kernel or volume is unsupported. This decision authorizes
capability detection only; persistent views require journaled mount paths,
unmount/removal semantics, and restart recovery first.

### D028: persistent OverlayFS mounts require exact kernel identity

One prepared OverlayFS view owns `upper` and `work` directories under a single
`overlays/v1/<operation-id>` state root; the exact immutable base remains the
lower and the requested Git worktree path is the merged mountpoint. Riftri
opens all three layers before mounting and passes fixed `/proc/self/fd` paths to
the kernel, keeping native user paths out of OverlayFS's delimiter-sensitive
option string. A successful mount is identified by the Linux boot ID, mount
namespace device and inode, kernel mount ID, and OverlayFS filesystem type.
Unmount and private-layer deletion fail closed if the caller is in another
namespace or a different mount occupies the destination. A prior-boot mount is
considered absent only when no current mount occupies that exact path. This
storage primitive does not choose the privilege boundary: persistent CLI
activation still requires journal wiring and a narrow way to create the mount
in the namespace where ordinary Git and agent processes can see it.

### D029: OverlayFS mount intent extends the version 1 add journal

An add journal whose backend is OverlayFS must contain an OverlayFS-specific
record; other backends must not contain one. The record preserves the native
path to the exact `overlays/v1/<operation-id>` private-layer root, a 256-bit
hexadecimal recovery token written with the original operation intent, and an
optional kernel mount identity populated only after mounting. This optional
field is backward-compatible with existing version 1 journals, which never
selected OverlayFS and therefore omit it. Recovery path validation rejects a
root outside the operation's exact state location. State diagnostics recognize
live journal-owned roots, report unowned roots, and never infer that an unknown
private layer is safe to delete. This schema closes the durable-intent
prerequisite only; selecting and mutating the OverlayFS backend remains gated
on transaction and mount-activation work.

### D030: OverlayFS closes the mount-ID crash gap with namespace intent and a private marker

The kernel assigns a mount ID only after `mount(2)` succeeds, so a process can
exit while the mount exists but the journal still has no ID. Before mounting,
Riftri persists the Linux boot ID and mount-namespace device and inode, then
creates a token-bound regular file in the journal-owned upper layer. Recovery
adopts the live mount only in that same boot and namespace, at the exact merged
path, with filesystem type `overlay`, and when the marker has identical bytes
through both the private upper and merged views. The marker is removed only
after the exact mount identity is durable. Missing, changed, foreign-namespace,
or foreign-filesystem state fails closed. A caller-namespace active probe is a
separate selection gate because the isolated capability probe does not prove
that a persistent mount will be visible to ordinary Git processes.

### D031: Linux prefers reflinks and selects OverlayFS only in a proven caller namespace

Linux probes reflinks first because they require no long-lived mount. When that
probe is not supported, Riftri may select OverlayFS only after an active mount,
copy-up, lower-isolation, unmount, and cleanup cycle succeeds in the caller's
current mount namespace. Add intent and namespace context are durable before
mounting; exact mount identity is durable before the private recovery marker is
removed. Clean removal unmounts only that identity, restores Git's pointer from
the upper layer, removes only the journal-owned private layers, and invokes the
installed Git executable for metadata removal. Recovery adopts only a
token-proven mount in the original namespace. Mounted moves fail before
mutation until relocation has a dedicated mount transaction. This enables
containers and already-capable namespaces, while ordinary unprivileged shells
use the explicit least-privilege helper defined in D033.

### D032: explicit repair remounts active OverlayFS views after reboot

An OverlayFS mount cannot survive a Linux reboot, but its immutable lower and
private upper/work state can. When an active journal's boot identity is stale
and no current mount occupies the exact destination, `riftri repair` atomically
replaces the old context and mount ID with new remount intent. The existing
token-bound marker then protects the crash window around remount and identity
persistence. Recovery recreates the disposable kernel work directory but reuses
the private upper, so dirty and untracked work is preserved and repeated repair
is idempotent. A mount in the current boot, a
same-boot namespace mismatch, or a foreign destination mount remains a hard
stop. This is explicit recovery rather than an always-on daemon; making the
mount available to ordinary unprivileged shells requires the separate
least-privilege activation boundary settled in D033.

### D033: ordinary Linux shells use a narrow installed mount helper

A rootless private user/mount namespace cannot make a persistent mount visible
back in the shell or editor that launched it, so wrapping only the agent process
would produce a misleading, session-scoped worktree. Riftri instead offers an
explicit installer for a root-owned set-user-ID copy of the same release. Any
elevated invocation is forced into a fixed helper protocol before normal CLI or
Git-shim dispatch. The protocol clears its environment and permits only a
mount, an exact journal-identity-checked unmount, or resetting the exact
journal-owned disposable work directory after unmount. Probe files and copy-up
verification remain in the unprivileged parent. All participating paths must be
canonical real directories owned by the requesting UID, and the mount retains
`nodev,nosuid`.

Direct reflinks and already-capable mount namespaces remain preferred. The
helper is trusted only when its absolute executable path and every ancestor are
root-owned and non-writable by group or others, and the executable is
set-user-ID. Installation is an explicit system-wide capability action, not
global Git interception: each repository still requires its own `riftri enable`
consent. If the helper is missing or fails validation, OverlayFS remains
unavailable and the worktree add stops before mutation without a full-copy
fallback.

### D034: OverlayFS restores checkout modes with profile-bound metadata copy-up

Permission-protected immutable bases expose regular files without owner-write
bits. A process mapped to root in a private user namespace can bypass those
modes, which allowed the original test suite to miss that an ordinary host user
could not edit a helper-mounted view. Riftri now makes the active probes begin
with a read-only lower file and restores ordinary checkout modes through the
merged mount before activation.

On installed-helper mounts, OverlayFS `metacopy=on` makes this permission
restoration copy only inode metadata into the private upper; unchanged file
contents remain in the lower until their first data write. Because the kernel
warns against accepting forged metacopy and redirect attributes from untrusted
layers, the root helper does not use `userxattr`. Its root-created mount uses
the protected `trusted.overlay.*` namespace, which the requesting user cannot
populate. Rootless mounts retain the previously proven `userxattr`,
`metacopy=off`, and `redirect_dir=nofollow` combination; their mapped-root
caller needs no permission-copy-up pass. The chosen rootless or privileged
profile is persisted in both the pre-mount context and mount identity and must
be reused during repair. Riftri never remounts an upper under the other
attribute interpretation.

### D035: potential ASCII case aliases are preflighted on the destination

Git trees can contain path sets that the destination filesystem cannot
represent independently, including names that differ only by ASCII case.
Riftri must not discover those aliases after it has created a journal, branch,
or linked-worktree metadata. An in-memory scan compares every complete path and
directory prefix without decoding Unix path bytes. When it finds a potential
alias, an add creates the exact directory and leaf-name structure without file
contents inside a unique temporary directory next to the requested destination.
The destination filesystem itself determines whether those names coexist.
Riftri removes the probe before continuing. Any collision or cleanup failure
stops the add before durable mutation; case-sensitive destinations continue to
accept distinct case variants. ASCII-only trees with no potential case alias
avoid the per-file probe I/O.

Non-ASCII path sets also undergo this probe, even when the in-memory ASCII scan
finds no pair. The destination is the authority for Unicode normalization and
non-ASCII case equivalence. This intentionally pays name-only probe I/O for
international path sets rather than risk a false negative from an approximate
Unicode folding table. Native Unix bytes remain intact; ASCII-only trees with
no case alias retain their existing fast path.

Unix probes may omit ordinary ASCII-only, case-distinct sibling groups. Every
name in a potentially ambiguous group is still replayed, including ASCII
siblings of non-ASCII names; representative descendant paths recreate directory
names and their parents. Unusual ASCII spellings, long paths/components, invalid
tree shapes, and Windows retain full-tree replay. No Unicode folding table or
persistent probe cache decides whether two names coexist.

### D036: forced removal binds consent to an exact content snapshot

`riftri worktree remove --force` and an enabled ordinary
`git worktree remove --force` may discard changes in exactly one active managed
view. Force is never inferred and does not broaden move or prune behavior.
Before recording intent, native views are hashed across names, kinds, bytes,
permissions, and symlink targets; OverlayFS records the equivalent complete
private-layer snapshot. The removal journal persists the explicit force choice
and lowercase SHA-256 snapshot without changing the version 1 phase machine.

The snapshot is recomputed at the final deletion boundary and whenever repair
resumes an incomplete force operation. A mismatch preserves the view and its
base reference. A still-present native view reaches Git's force removal only
after this comparison. If a view disappears after the durable checkpoint,
metadata cleanup uses ordinary Git removal so a recreated destination does not
inherit the old destructive consent. Snapshotting intentionally adds a full
sequential read to forced native removal; clean removal keeps its existing fast
Git status path. This revalidation boundary does not lock out a process already
holding a writable file descriptor, so Riftri does not claim force removal is a
filesystem sandbox against a cooperating user's concurrent writer.

### D037: pristine native views compact through a recoverable directory swap

Compaction is an explicit lifecycle operation, not an automatic background
policy. It requires the managed worktree to have no tracked, untracked, or
ignored status entries, records a whole-view content and platform-metadata
snapshot, and revalidates
the Git registration, HEAD, cleanliness, and snapshot before replacing the
path. The fresh view comes only from the exact current-tree immutable base and
the same native backend; no byte-copy fallback is allowed. Unix extended
attributes participate in the snapshot, Windows file attributes are hashed,
and Windows alternate data streams are refused rather than discarded.

The original view is atomically renamed to a journal-derived quarantine before
the replacement is activated at the same path. The active add journal is then
updated idempotently to the current commit and base. Only after the quarantined
view still matches the preflight snapshot may Riftri delete it. Repair restores
the original before activation or completes the transaction after activation,
and garbage collection treats both journaled bases as protected while the
operation is pending. OverlayFS is excluded until private-upper reset can use
the same mount-identity and recovery guarantees.

### D038: suggested commands are quoted, contextual, or absent

Every command Riftri suggests — in a `--json-errors` receipt's `nextCommand`,
in the human-readable message beside it, in `doctor`, and in `setup` — is a
shell string produced by one shared helper. Paths are quoted for the platform
shell, and a path that cannot be written as a shell argument, because it is
not valid Unicode or contains control characters, produces no command at all.
There is no lossy rendering that stays correct: an unquoted or
`U+FFFD`-substituted path names a *different* directory, and Riftri would then
answer questions about state it never inspected. Receipts keep the exact
native path in `*NativeHex` fields so automation never has to parse the shell
string.

Suggested recovery and inspection commands also carry context. `repair` and
`status` resolve their state directory from the current directory unless told
otherwise, so a receipt repeats the `--state-dir` the failing invocation
selected, or the `--repository` that resolves the same default; a pending
journal's own directory outranks both. For the same reason, an explicitly
named `--state-dir` that does not exist is refused rather than scanned as
empty. A missing default state directory still means "this repository has no
Riftri state yet" and reports an all-clear; a missing directory the caller
named means "Riftri did not find what you pointed at" and must not.

### D039: machine codes come from typed causes

Machine-readable failure codes come from typed causes, never localized display
strings. A combined operation-and-rollback failure therefore retains both
typed errors even though its human rendering includes both messages. This lets
`storage-full` survive rollback wrapping on macOS, Linux, and Windows while the
receipt keeps the underlying lifecycle's cleanup and recovery disposition.

### D040: new worktrees get Git's leading-directory behaviour

`worktree add` creates missing leading directories of its destination, as
`git worktree add` does, so enabling Riftri never turns an ordinary
`git worktree add` into a failure (#423). The directories come into being
through the add's own internal `git worktree add --no-checkout`, after every
validation has passed: a refused request creates nothing. When a later step
fails, the worktree is rolled back and the created directories are left in
place — Git leaves them too, and removing directories Riftri did not record
would be a destructive cleanup outside the journal.

An existing **empty** directory is accepted as the destination, as Git
accepts it. If the add fails before Git has registered anything, rollback
leaves that directory in place — it is the caller's — and completes; once Git
has populated it, rollback removes it, which Git does too (#437).

`worktree move` keeps requiring an existing parent, because
`git worktree move` does. A path Git could not create either — an existing
ancestor that is a regular file, a dangling symbolic link, or `..` climbing out
of a directory that does not exist yet — is refused as an invalid request.

### D041: new branches get Git's upstream, at the resolved commit

A new branch is created by the add's internal `git worktree add -b` from the
start point **as the caller named it**, so Git alone decides upstream
tracking — `branch.autoSetupMerge`, `branch.autoSetupRebase`, and any other
configuration Git applies. Passing the resolved commit instead meant
`-b task <path> origin/main` succeeded with no upstream, silently unlike Git.

An intercepted `git -c branch.autoSetupMerge=<value> worktree add` hands that one
setting to the internal `git worktree add`, so it stays optimized. It cannot
change what is checked out. Every other `-c` setting is still refused.

The add still uses the revision resolved before mutation. If the start point
moves in between, Git creates the branch at the moved commit; the operation
owns that branch, so it is pinned back to the resolved commit with a
compare-and-swap `update-ref`. The upstream refers to the start point's name,
not its commit, and nothing is checked out yet, so the reference is the only
thing to correct. An existing branch that moves is still refused, because the
caller owns it.

### Cleanup checks survive pointer removal and OverlayFS unmount

Pointer-only worktree cleanup stages the real `.git` pointer at a journal-derived
path and uses a nonrecursive empty-directory removal. Real Git then removes the
registration without force. A concurrent directory recreation goes through
Git's normal dirty-state checks, and failed cleanup restores the pointer without
replacing new files. Repair recognizes interrupted pointer staging.

OverlayFS removal journals also retain a private-layer snapshot captured before
the clean check. After exact unmount, Riftri verifies the snapshot before deleting
the private layers. A change or an unprovable legacy checkpoint preserves the
layers and reports an error. Rollback uses the same before/after snapshot gate.
The snapshot includes inode change times and content so metadata-only copy-up
cannot hide changes. This preserves writes that finish between the original
cleanliness check and unmount; it does not lock out direct tampering with Riftri's
private state by another same-user process.

### Add-operation ownership during creation and repair

Each add holds a stable per-operation file lock before intent persistence and
until activation or rollback finishes. Repair skips busy locks and reloads the
journal under acquired ownership. Journal snapshots detect changed records but
do not prove that their creator exited. Lock files are retained, never unlinked
during recovery; process exit releases the lock. All concurrently running
coordinators must implement this protocol.

### Immutable-base integrity markers

New base buckets use a versioned SHA-256 completion marker covering every entry's
native name, kind, file bytes, permissions, and symlink target. Reuse recomputes
the digest under the base lock and refuses a mismatch without deleting evidence
or disturbing existing views. This adds a sequential read on cache hits without
allocating another checkout. The refusal names the worktrees still using
the base and says to remove them and run `riftri gc --apply`, which deletes
it; the add also leaves an empty `<tree>.damaged` file beside the base so
`status` can mark it damaged without re-reading every base. That file is only
a report: reuse always recomputes the digest, a later successful check or
rebuild removes it, and collection deletes it with the base. An empty marker cannot establish integrity: new
adds use a new cache namespace, while older bases remain available to their
existing views and explicit garbage collection. This detects accidental cache
corruption; it does not make same-user mutable state a security sandbox.

Marker v2 extends coverage to metadata the native cloners propagate but Git
cannot reproduce: the full native Unix mode (setuid, setgid, and sticky bits),
every extended attribute name and value (symlink entries included), and macOS
ACL presence. On Windows only the read-only attribute is covered, matching
what the ReFS cloner propagates from a base into a view; other attributes and
alternate data streams remain out of scope. New bases record v2 markers, and
the metadata is hashed during the same traversal that reads file contents, so
a cache hit still performs one walk with one or two extra metadata calls per
entry. A stored v1 marker is still verified against the frozen v1 content
digest: a mismatch refuses reuse exactly as before, while a match is treated
as one deliberate cache miss — the base is rebuilt under the exclusive lock
and records a v2 marker, because a v1 marker attests nothing about the
metadata above. Untouched caches therefore migrate with one rebuild per base
bucket instead of silent mass invalidation or manual cleanup. Cache keys and
journal formats do not change, and the v1 digest layout stays frozen because
the persisted compaction and forced-removal snapshot formats compose it. An
older binary that encounters a v2 marker fails closed: it refuses reuse
rather than trusting a digest it cannot recompute.

### Existing-base readers share coordination ownership

Cache-hit integrity verification takes a shared lock on the existing stable
per-base lock file. Every add still recomputes the full integrity marker; no
digest cache or weaker validation is introduced. Independent readers can run
together, while base construction, incomplete-base cleanup, and garbage
collection retain exclusive ownership of the same file.

A cache miss releases shared ownership before requesting exclusive ownership;
in-place lock upgrades are not used. The creator repeats all base and marker
checks under the exclusive lock because a builder or collector may have run in
that gap. If a completed base appeared while it waited, the caller releases
exclusive ownership before hashing it, reacquires shared ownership, and repeats
the full integrity check so other post-build waiters can verify concurrently.
A shared miss then reacquires exclusivity and revalidates again before any
rebuild. The read guard explicitly unlocks on drop so a concurrent Unix fork's
inherited descriptor cannot retain ownership while the parent waits to build.
Durable add references continue to protect the base after preparation,
including during view cloning. Git-metadata and operation locks remain
unchanged.

This is compatible with older coordinators that take the same base lock
exclusively: they still exclude new readers. It changes neither cache keys nor
journal formats and requires no migration. Advisory locks do not protect against
uncooperative same-user modification, and no cross-platform lock fairness or
universal latency improvement is promised.

### Captured checkout inputs during materialization

Compatibility analysis captures the exact configuration bytes used in its cache
profile. Base materialization uses those captured values in a private temporary
Git administrative directory, reads the source object store without copying it,
and takes attributes only from the requested tree. Inherited Git overrides,
repository `info/attributes`, global/system attributes, and later configuration
changes cannot change the cached bytes. The checkout-profile namespace changes
so bases built with the older mutable-input path are not reused by new adds.

### Existing branches remain caller-owned

An optimized add may attach a real linked worktree to an exact existing local
branch. Riftri resolves that branch before mutation, holds the Git worktree
metadata lock while creating the no-checkout registration, and verifies that
the attached branch still names the resolved commit before materializing a
view. Tags, remote-tracking names, arbitrary commits, and implicit Git revision
selection do not enter this mode.

The add journal records both the attached branch and whether Riftri created it.
Rollback deletes only a branch created by the same operation. For an existing
branch, recovery may remove a pointer-only registration when a branch movement
is detected in the narrow metadata-creation crash window, but it never deletes
or rewinds that branch. Once materialization advances, branch or HEAD changes
preserve the view for explicit user resolution. Version 1 journals that lack
the ownership field retain the legacy created-branch interpretation.

### Terminal presentation is not lifecycle state

Ratatui lives only in `riftri-cli`. Guided questions call the existing
doctor/add/enable/exec path; their choices neither bypass safety checks nor add
a new workspace abstraction. Arrow-key confirmations default to No. Raw mode
and the alternate screen exist only during a question, and must be restored
before transactions or child processes run.

Human reports stay in scrollback. Animated progress is indeterminate and driven
by actual core progress events, never artificial percentages or delays. The
plain interface, JSON receipts, generated shell code, Git shim, and child
process output retain their existing contracts. `--plain`, `--no-animation`,
and `NO_COLOR` provide explicit accessibility and presentation controls. There
is no state migration and no new activation or shell-profile behavior.

### D042: bare repositories are managed like any other

`git clone --bare` followed by `git worktree add` from the bare directory is a
common layout, and nothing in a worktree lifecycle needs a main working tree:
Git's worktree, ref, and config commands all run from the bare directory.
Riftri already managed such a repository from its linked worktrees, so the
refusal only depended on where a command was run. Lifecycle commands, `status`,
`gc`, `repair`, and `doctor` therefore run Git from the working-tree root or,
for a bare repository, from its Git directory, and journals record that
directory, the first entry of `git worktree list`, as the repository.
Repository-local Git interception (`riftri enable`) still requires a working
tree and keeps the `bare-repository` policy receipt.
Once a linked worktree has enabled the repository, the Git shim plans
`git worktree` commands run from the bare directory as it does from any
worktree: adds are optimized, and removals, moves, and prunes of managed views
are journaled or refused.

### D043: gc retires finished journal history

Durable journals are recovery authority while an operation can still need
recovery, not a permanent log. Keeping every completed journal made every
lifecycle command read the whole history: after 1,000 add and remove cycles
the state directory held 24 MB of journals, and `status`, `add`, and `remove`
ran several times slower than on a fresh repository.

`riftri gc --apply` therefore retires a lineage once its worktree is gone for
good — the add rolled back, or a removal of it completed — deleting its add
journal together with its finished move, compaction, and removal journals.
Completed prune and finished collection journals are deleted too. A plan
(`riftri gc` without `--apply`) only counts them. Nothing belonging to a live
worktree or to an unfinished operation is touched, each add operation is
retired under its own lock, and nothing is retired while any journal cannot
be read, since an unreadable journal may still hold a claim.
Lineages are retired in batches of up to 64: a batch takes each add lock
without waiting, then reads the removal, move, and compaction journals once,
so every lineage is still decided from journals read under its own lock.

The deletion order keeps every interrupted state explained. Finished moves
and compactions go first, leaving a valid add-and-removal history; the add
journal is then renamed to `<id>.retired` in one atomic step; completed
removals that name it are deleted next, then the marker and lock. A completed
removal whose add journal exists only as that marker is a retirement leftover,
not a claim, and the next `gc --apply` finishes the retirement. A completed
removal whose add journal is simply missing is still reported, so manual
damage stays visible. A run retires only history that was finished before it
started, so the journals it resumes or writes stay visible until the next run.
Counts of completed operations in `status` therefore describe the history
since the last collection. `riftri history` keeps the full list (D050).

### D044: release tags are SSH-signed and the workflow enforces it

Distribution artifacts are the one place where a forged tag would be
consequential: the tag drives which commit becomes eight native archives and
nine npm packages. `RELEASING.md` therefore asked for `git tag -s` from the
start, but nothing checked, and v0.4.1, v0.5.0 and v0.5.1 all shipped from
unsigned annotated tags.

Signing uses SSH keys rather than GPG. Git still spells the setting
`gpg.format`, but SSH signing needs no GPG installation, agent, or keyring on
a release machine, and GitHub verifies an SSH signing key registered on the
tagger's account the same way it verifies a GPG one. A dedicated signing key,
separate from the authentication key, keeps rotating one from invalidating the
other.

Enforcement reads GitHub's own `verification.verified` for the tag object
rather than checking a signature locally: the runner then needs no public key
material, and the verdict is the same one a reader sees on the release page. A
lightweight tag is refused before that, since it carries no signature to
verify. The check is the workflow's first job and everything else depends on
it, so an unsigned tag costs seconds rather than eight platform builds, and
nothing is published before it passes. The job itself stays unconditional
while its only step is push-only, because a skipped job skips its dependents.

### D045: Git 2.36 is the minimum, checked where a shim scope starts

Riftri requires Git 2.36 or newer. Lifecycle operations read
`git worktree list --porcelain -z` (Git 2.36), repository inspection uses
`git rev-parse --path-format=absolute` (Git 2.31), and sparse views use
`git sparse-checkout set --cone` (Git 2.35). The Git shim depends on the same
floor: it skips the alias lookup for a fixed list of common commands, because
Git never lets an alias replace a builtin that is not deprecated, and every
name on that list is a builtin from Git 2.36 on. On an older Git some are not
(`switch` and `restore` became builtins in Git 2.23), so an alias with that
name could run a worktree lifecycle command the shim never planned.

The version is checked where Riftri records the real Git a scope delegates to,
`riftri exec` and `riftri shell hook`, and by `riftri enable`; each refuses an
older Git with the `unsupported-git-version` policy code before changing
anything, and `riftri doctor` reports it. `riftri disable` does not check, so
consent can always be withdrawn. The shim itself never checks: a delegated
command must not pay for a `git --version` process. What remains is a Git
replaced in place by an older release after its scope started. Every Riftri
lifecycle command already fails on such a Git, and the alias route also needs
an alias named after one of those builtins, so the gap is documented rather
than paid for on every command; the next hook or `riftri exec` checks again.
A name joins the list only when it is a builtin in Git 2.36 and is not
deprecated in current Git, and a test checks both. Raising the minimum is a new
decision.

### D046: on macOS, a barrier orders journal content before its rename

Every journal write is the same sequence: write a temporary file, flush it,
rename it over the journal, and flush the directory. The directory flush is the
durability point; the file flush only has to keep a device from persisting the
rename without the content it names. On macOS, `File::sync_all` is
`fcntl(F_FULLFSYNC)`, which empties the drive's write cache, so each journal
write cost two cache drains (about 4 to 6 ms each on an Apple SSD).

The file flush is now `fcntl(F_BARRIERFSYNC)` (about 0.5 ms), and the directory
flush stays `F_FULLFSYNC`. `fcntl(2)` documents `F_BARRIERFSYNC` as an
`fsync(2)` followed by a barrier: the flushed I/O is persisted before any I/O
that follows it, so no file can be persisted with the effect of a later phase
without the earlier one. The rename is issued after the barrier returns, so at
every power-loss point the journal path holds either the previous complete
record or the new one. `fcntl(2)` also documents that `F_FULLFSYNC` drains the
entire device queue, so data fsync'd on the same device before it is persisted
when it returns. The temporary file lives in the journal directory, so when a
write returns, its content and its rename are both on stable storage, exactly
as before. Nothing that depends on the new state starts earlier.

The difference is where the guarantee comes from inside that window. Before,
the content was on stable storage before the rename was issued, which relied
on the device honoring a cache flush. Now the order relies on the device
honoring the barrier, which `fcntl(2)` says requires hardware support that
Apple SSDs are guaranteed to provide. Whether APFS reports an error or issues a
plain `fsync` on a device without that support is not documented (HFS, whose
source is public, takes a full flush). A device that ignores barriers is in
the same class as one that ignores the cache flush `F_FULLFSYNC` already
depends on, and every reader refuses a torn journal that does not decode
rather than act on it. A barrier the filesystem does not implement
(`ENOTSUP`, `EOPNOTSUPP`, `EINVAL`, `ENOTTY`, or `ENOSYS`) falls back to
`F_FULLFSYNC`, so durability never drops silently; an interrupted barrier is
retried, and any other failure is reported as a failed flush, not retried
as a full flush that could report success for writes the failed attempt
dropped.

All six journal kinds share one write path, so the pairing of barrier and
directory flush cannot be separated. Other flushes stay full: the base
completion marker, and every directory flush that no journal write follows
(D052 makes the state, journal, base bucket, and destination parent directory
flushes on the journal's device barriers). A parent-directory flush is not
skipped when the directory already
existed. Another process may have created it and crashed before its own flush,
and an observer cannot tell that directory from a durable one; a durable "layout
flushed" marker would close that gap, but it is a new state file that every
released Riftri reports as unexplained. Linux and Windows keep `fsync` and
`FlushFileBuffers`, which offer no comparable split.

### D047: Riftri's own read-only Git queries skip Apple's xcrun trampoline

On macOS, `/usr/bin/git` is not Git. It is one of Apple's `xcrun` stubs on the
sealed system volume: every start finds the active developer directory
(`DEVELOPER_DIR`, then the `xcode-select` choice), finds `git` there, adds
`SDKROOT`, `CPATH`, `LIBRARY_PATH`, and `MANPATH` to the environment, and
executes the real binary. That costs about 8 ms per Git process, and a
lifecycle command starts a dozen or more of them (`riftri worktree prune`
started 31 in a small test repository).

When the Git a Riftri command would start is that stub, Riftri asks
`/usr/bin/xcrun --find git` which binary the stub would run and starts that
binary directly for its own read-only queries. This still invokes the installed
Git: `xcrun` answers with the stub's own lookup, honouring `DEVELOPER_DIR`,
`xcode-select`, and `TOOLCHAINS`, and the stub starts that binary by the same
full path, so even paths Git derives from its own location agree. The answer
is asked for once per process, on the first query, and never cached across
processes, because the selection can change between two commands. Anything
unexpected (no `xcrun`, a failure, output that is not exactly one absolute
path to an executable named `git`, or the stub itself) keeps every query on
the stub, and a query that cannot start from the resolved binary is retried
through the stub.

The stub is recognised by resolving the Git command the way `execvp` would
and canonicalising it to `/usr/bin/git`; a `PATH` lookup that depends on the
working directory gives up. Linux, Windows, and any other macOS Git (Homebrew,
Nix, a direct developer-directory path) are unchanged.

The lookup costs about 10 ms, so only commands that start several queries may
use it: the CLI's repository commands (`setup`, `enable`, `disable`, `doctor`,
`status`, `repair`, `gc`, `state`, `shell status`, and every `worktree`
command), and the Git shim once it is planning a worktree lifecycle
subcommand. `riftri exec`, `riftri shell hook`, and every command the shim
passes straight to Git start at most a version check and keep the stub.

Only commands that start no other program may skip the stub, because the
variables it adds reach every hook, filter, and helper Git starts. Git itself
does not read them. The direct set is `git --version`; `rev-parse` for
repository layout, refs, and `^{commit}` peels; `show --no-patch
--no-show-signature` of commits; `worktree list`; `show-ref`;
`symbolic-ref`; `for-each-ref`; and configuration reads. Everything else keeps
the stub:

- Anything that reads the index (`status`, `ls-files`, `diff`, `reset`,
  `update-index`, and `check-attr`, even with `--source`): reading the index
  runs a configured `core.fsmonitor` hook.
- Anything that reads trees or blobs (`ls-tree`, `cat-file`, `check-attr`,
  `^{tree}` and `:`-path revisions): in a partial clone, a missing object is
  fetched by `git fetch` with its transport and credential helpers. Partial
  clones made with blob, tree, or sparse filters always hold every commit, so
  the commit lookups in the direct set never fetch.
- Every write (`worktree add`, `remove`, `move`, and `prune`, `branch`,
  `update-ref`, configuration writes, and base materialization), since those
  run hooks.
- `git lfs`, which is another program.
- The shim's passthrough, which hands the caller's own command to the
  recorded Git exactly as before.

`git --version` comes from the same binary either way and is byte-identical,
so the Git version in every checkout profile, and so every existing base, is
unchanged, and reports still name the recorded Git command. A test checks the
split end to end: Trace2 records which processes saw `SDKROOT`, and every hook
must have seen it.

Rejected alternatives: putting the developer directory first on `PATH`
changes what the user's hooks and every passed-through command see; resolving
the developer directory in Riftri would re-implement `xcrun`'s lookup and its
toolchain rules; and replicating the stub's environment for every command
would need a second `xcrun` call and depend on which variables Apple adds,
where any difference would reach the user's hooks.

### D048: network-only injected configuration doesn't block lifecycle commands

Lifecycle commands refuse environment-based configuration injection because
it reaches every internal Git command like `-c` options would (see
`validate_lifecycle_git_environment`). Hosted agent sandboxes set
`GIT_CONFIG_COUNT` in every process so Git can reach a remote. A typical set
is `credential.interactive` plus `url.<base>.insteadOf` rewrites. With the
blanket refusal, Riftri could not create or remove a single view there, and
doctor reported the repository as incompatible.

`GIT_CONFIG_COUNT` is now accepted when every `GIT_CONFIG_KEY_n` below the
count names a key in one of three families:

- `credential.*`: how Git asks for and stores credentials.
- `http.*`: transport settings such as proxies, headers, and TLS.
- `url.<base>.insteadOf` and `url.<base>.pushInsteadOf`: remote URL rewriting.

Section and variable names compare case-insensitively, as Git's do. None of
these families can change what an internal command reads from the object
store, the index, attributes, filters, hooks, or the checkout. They matter
only when Git contacts a remote, for example a lazy fetch in a partial clone,
whose objects are still verified by ID.

Everything else stays refused before mutation, and the refusal names the
first offending key: any other key, a count that isn't plain decimal digits
(including an empty one), a count naming a key that isn't set, a key that
isn't valid Unicode, and `GIT_CONFIG_PARAMETERS`, whose quoting is Git's
private format. Values are not inspected, because none of the allowed
variables can redirect local Git state whatever their value.

Rejected alternatives: unsetting the variables for internal commands would
silently drop the caller's credential configuration from any fetch Riftri
causes; a general allowlist would need its own review for every key Git
adds; and asking callers to unset the variables pushes the same judgement
onto every harness.

### D049: caller labels are reporting only

`riftri worktree add --meta KEY=VALUE` and `riftri exec --meta` let a caller
record which agent, task, or tool asked for a worktree without making Riftri
agent-specific: keys and values are the caller's own. Labels live in the add
journal as an optional `metadata` object, so a journal without labels keeps
exactly the shape earlier releases wrote, and they are reported by
`worktree add`, `worktree list`, and `status`.

Labels never select a base, change the checkout profile, or feed recovery,
garbage collection, or any lifecycle decision. They are validated on write
(bounded ASCII keys, bounded text values without control characters, at most
32 per worktree) and escaped again when printed, because a journal is a file.
`riftri exec` passes them to its command through `RIFTRI_WORKTREE_METADATA`
so worktrees made through the Git shim carry them too.

Rejected alternatives: a fixed `--agent` flag would name one kind of caller
in Riftri's interface; a side file next to the journals would be a second
record to keep consistent through move, compaction, and retirement.

### D050: gc keeps a record of every worktree it retires

Retiring journals (D043) also deleted the only record that a worktree had
existed, so a removed or rolled-back worktree disappeared from every report
the first time anyone collected. An app that showed how many worktrees an
agent had made could only count journals, and its own collection reset the
count.

Before `gc --apply` deletes a finished lineage, it appends one line to
`<state>/history/v1.jsonl`: the add's operation ID, repository, current path,
branch, backend, labels (D049), outcome, and the completed removal's
operation ID. The batch's lines are flushed to disk before any journal of the
batch is deleted. `riftri history` lists those lines and every lineage the
journals still describe, live journals winning over a line for the same
operation, so an interrupted retirement is never listed twice.

The file is reporting only: no lifecycle step reads it, and an unreadable line
is reported and skipped rather than failing the command. Lifecycle commands
write nothing new, so add and removal keep their flush budget (D046). Times
are not stored: operation IDs already begin with the time each operation
started, so live and retired worktrees get creation times, and existing
journals do too.

Rejected alternatives: appending an event from every add and removal would
add a durable write to each and need its own recovery; keeping completed
journals forever brings back the slowdown D043 removed; a counter in a file
would lose the paths, branches, and labels an app shows.

### D051: private bytes are measured per file, not estimated

`allocated_bytes` sums each file's allocation, which counts a block shared by
a base and its clones in full for every one of them, so it cannot say what a
worktree costs. Integrations that wanted a "saved" number asked the
filesystem themselves. Riftri now reports `private_bytes` per worktree: on
APFS, `getattrlist` with `ATTR_CMNEXT_PRIVATESIZE`; on Linux reflink volumes,
`FIEMAP` extents without `FIEMAP_EXTENT_SHARED` (data not yet allocated is
counted, since only a write made it); on OverlayFS, the private upper layer,
which a first write fills with a whole-file copy. ReFS has no per-file answer
and reports `null`. The queries live in `riftri-storage`, behind the storage
boundary.

`saved_bytes` compares the active worktrees with one plain checkout each:
their logical bytes, less their private bytes, less one copy of each base they
use. It is reported only when every worktree was measured, and it may be
negative. Both are reporting only: no lifecycle step reads them, a file that
cannot be measured makes its worktree's answer unknown rather than failing
`status`, and volume-delta benchmarks remain the proof of physical sharing
(D018).

Rejected alternatives: estimating from `allocated_bytes` minus the base's
allocation (the CoW-aware total `status` already prints) cannot see which
blocks a view rewrote; a volume-delta measurement is exact but needs a quiet
volume and cannot attribute bytes to one worktree.

### D052: on macOS, a directory flush a journal write follows is a barrier

A warm add made four directory flushes that a journal write's full flush on the
same device always follows before anything depends on them: the parent of the
state directory in `create_state_layout`, the state directory when a journal
store is created, the base bucket's parent after the bucket is created, and the
destination's parent after the view is renamed into place. Each was its own
`F_FULLFSYNC`. They are now `F_BARRIERFSYNC`, the same split D046 makes for
journal content: the directory is still fsync'd, so an entry another process
created and never flushed is still pushed to the device and ordered before the
journal write, and the journal directory's `F_FULLFSYNC` then persists it,
because `fcntl(2)` says that flush drains everything fsync'd on the same device
before it. Only the redundant cache drain goes away. A warm add now makes 11
barriers and 7 full flushes instead of 7 and 11, and a removal 5 and 6 instead
of 4 and 7. Move, compaction, prune, and collection journal stores get the same
barrier when they are created.

The barrier is taken only when the flushed directory and the journal directory
report the same `st_dev`; a directory on another device, such as the parent of
a `--state-dir` mount point, or one whose device cannot be read, keeps a full
flush. A command that fails between the barrier and the next journal write
leaves nothing that depends on the directory entry: the store and layout
directories are recreated on the next command, the base bucket is created after
the add's intent is durable and rolled back from it, and a destination rename
that is lost leaves the `view-created` journal that recovery already handles.
Unsupported barriers fall back to a full flush exactly as in D046. Linux and
Windows are unchanged.

Rejected alternative: skipping a parent-directory flush when the directory
already exists, for the reason D046 gives.

## Open design questions

- Which checkout-profile inputs need first-class names beyond the canonical raw
  input representation?
- Can a future optimization safely seed a base from a separately verified clean
  worktree without weakening D016's correctness guarantee?
- Which additional Git LFS pointer extensions or filter configurations can be
  proven deterministic without executing arbitrary filters during base builds?
- If scale requires an indexed registry, how can it remain a rebuildable cache of
  journal and completion-marker state rather than a second recovery authority?
- Which Windows fallback provides acceptable performance on ordinary NTFS?
- What integration is possible for harnesses that use libgit2 or another
  embedded Git implementation instead of spawning `git`?
