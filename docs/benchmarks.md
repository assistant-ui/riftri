# Native COW benchmark

## Performance regression checks

On macOS, the release-mode CLI checks exercise 1,025-file cold, cached, and
existing-branch adds, verify every file and private-write isolation, and remove
the views through Riftri. They also cover 16 local LFS pointers through creation
and compaction. CI runs these without requiring any new user configuration:

```sh
cargo test --release --locked -p riftri-cli \
  --test git_invocation_budget --test checkout_compatibility
```

The attribute-free many-file fixture enforces cold/cached/existing-branch
Git-process budgets of 18/13/15 on Git versions supporting direct tree
attribute queries, or 19/14/16 with the legacy private-index path. LFS pointer
inspection reuses one Git process across chunks of at most 128 pointers. Each response header is
validated against the requested object ID and the 1,024-byte pointer limit
before its body is allocated or read. Malformed/oversized responses terminate
and reap the child; pointer bodies consume at most 128 KiB per chunk. Status indexes
one inventory snapshot without caching it across commands or skipping checks.

Two optional paired probes isolate size-query overhead and worktree lookup
costs (including index construction):

```sh
cargo test --release -p riftri-git --lib reports_blob_size_batch_latency -- --ignored --nocapture
cargo test --release -p riftri-core --lib reports_inventory_lookup_latency -- --ignored --nocapture
```

These probes alternate old/new operation order and check result parity. Their
timings are not end-to-end add/status speedups; use the full CLI workload below
for those claims. The lookup probe runs on macOS, or with the
`native-cow-integration` feature on supported Linux/Windows test volumes.

To measure process reuse across pointer chunks, run
`cargo test --release -p riftri-git --lib reports_small_blob_session_latency -- --ignored --nocapture`.
It alternates four pairs of 10,000 bounded blob reads, checks every returned
body, and asserts 79 process starts versus one. The real-LFS harness below
also checks one pointer-reader process at 127, 128, and 129 paths; its optional
count argument can exercise larger sets. Neither probe relaxes pointer limits,
local-object validation, SHA-256 verification, or final Git cleanliness.

Local diagnostic on October 1, 2026 (Apple M1, macOS, release profile): the four
paired samples below passed result parity. The host was busy with other builds
and tests; these are component observations, not a quiet-machine baseline or a
whole-command speedup claim. All samples are retained, in microseconds:

```text
64 blob sizes, individual: 2722253, 1591882, 3615255, 3368587
64 blob sizes, batched:      26695,   38438,   41424,   64565
1000 lookups, linear:      223819, 257709, 303160, 243345
1000 lookups, indexed:       1109,    889,    875,    768
```

The deterministic improvement is fewer subprocesses (64 size requests become
one) and indexed rather than repeated linear lookup. Pointer parsing, local
object validation, base integrity, and final Git cleanliness checks remain in
place. No command syntax, opt-in requirement, or checkout default changes.

## Real-project comparisons

For new paired APFS startup experiments, use the supervised runner directly:

```sh
node docs/benchmarks/apfs-startup.mjs BEFORE NEW_OUTPUT 4096 8 AFTER 8192 SOURCE_REPO 4 1800000
```

Use `-` for `SOURCE_REPO` to generate the many-file fixture; use `1` instead of
`4` for serial creation. Output must not already exist. The final argument is
the whole-fixture budget in milliseconds (default: 30 minutes), covering setup,
creation, verification and cleanup. Run one fixture per CI step, with at least
five minutes between this budget and the outer step deadline for cancellation,
evidence upload and non-forced image detach. Do not put this runner under the
old location-control driver: that driver's cancellation behavior is frozen.

Every external command is asynchronous and supervised, including Git setup,
verification, remove and GC. On budget expiry, SIGINT, SIGTERM or SIGHUP, the
runner refuses new commands and sends TERM to its exact owned process groups,
then performs a KILL sweep after one second even if the time wrapper has
already exited. It waits for the command pipes to close and the sweep to finish
before exiting unsuccessfully. It never kills by process name or force-deletes
interrupted worktrees. SIGKILL of the owner, host failure, uninterruptible I/O
and descendants deliberately escaping their process group remain outside this
cooperative guarantee. Confirm workers are gone before image teardown.

Started attempts and their empty log files are recorded before spawning; stdout
and stderr are retained as they arrive. Atomic result replacement keeps partial
receipts readable on cancellation. Incomplete runs cannot be treated as timing
successes. These are process-interruption safeguards, not power-loss durability
guarantees for benchmark output. Interrupted test fixtures are intentionally
retained for inspection, including their real Git registrations and bases.

The runner still checks every file, symlink, executable bit, Git cleanliness,
private-write isolation, base reuse, removal and final empty state. Streaming
logs and asynchronous setup change the measurement harness: collect fresh
same-binary controls, do not mix these timings with archived runner results,
and do not infer a product speedup from supervisor tests. Stack sampling is not
supported in this timing lane. Small real-APFS and cancellation tests run in
the existing macOS benchmark-test CI step.

### Inspecting startup costs without running another benchmark

After a supervised startup run, analyze its existing `results.json` and sibling
`git-ROUND-LABEL-WORKER.jsonl` traces:

```sh
node docs/benchmarks/startup-profile.mjs /path/to/benchmark-output/results.json
```

This read-only command prints JSON. It does not run Git or a recorded executable,
read the recorded worktree paths, write into the fixture, or change the timing
runner. It also works after downloading an artifact onto another operating
system. Results and each trace get SHA-256 identities in the output.

The breakdown reports whole-add milliseconds, Git process starts, and separate
`reset` and `status` command times. Where Git provides them, it also reports
each command's index `refresh`/`preload` elapsed time and `sum_scan`/`sum_lstat`
counters. Command names come from Trace2 `cmd_name`, not substring matches in
arguments (a directory can itself be named `status`). Sessions stay separate,
including interleaved child Git processes. Trace2 semantics are documented in
[Git's Trace2 API](https://git-scm.com/docs/api-trace2).

The report also exposes `resetLfsFilterStarts` / `statusLfsFilterStarts` and
`resetLfsFilterMs` / `statusLfsFilterMs`. These recognize only the canonical
`git-lfs filter-process` child command, paired by child ID within its owning
Git session. The scalar lifetime is present only for one successfully exited
filter; multiple lifetimes remain separate under `commands[].children` and are
never added. A filter lifetime includes startup, processing, and potentially
idle time. It overlaps the owning Git command and does **not** measure bytes
hashed, useful CPU work, or startup alone. Zero starts means no canonical
long-running filter was observed, not that no other LFS command ran.

In particular, `refresh/sum_scan=0` does not prove absence of LFS filter work.
The LFS regression fixture retains the complete top-level reset/status sessions
(their lines unchanged) from `candidate/git-1-before.jsonl` in
[run 38319750916](https://github.com/assistant-ui/riftri/actions/runs/38319750916).
That production-baseline sample launched a filter in both commands despite zero
status refresh scans. The fixture excludes other Git sessions; it is evidence
for parsing, not a speedup claim. Unfinished or failed recognized filters prevent
complete profiles and aggregate distributions.

For individual retained traces, including the cold-LFS runner's files:

```sh
node docs/benchmarks/startup-profile.mjs --trace /path/to/git-1-before.jsonl
```

This mode remains read-only and reports a trace hash, but does not validate a
benchmark receipt, attempt inventory, cleanup, or timing controls. Use the
full-results mode above when evaluating a startup benchmark.

Interpretation rules:

- Regions are **included** in command time, and parent/child commands can
  overlap. Do not add them together. The report does not subtract Git time
  from total time and call the remainder cloning or integrity verification;
  those Riftri costs are not isolated by this trace.
- A missing or repeated metric is `null`, not zero. A scalar reset/status
  metric requires exactly one successful top-level command of that name;
  ambiguous commands and worker-thread counters are not summed. All commands
  remain available for inspection.
- Groups keep labels/binary hashes, fresh versus reused bases, and concurrency
  separate. `p50` and `p95` use nearest-rank percentiles, not the arithmetic
  middle-pair median. Four concurrent workers are not four independent
  repetitions or a batch-latency measurement. Fresh-base creation does not
  mean a cleared filesystem cache.
- Every recorded attempt is retained. Missing attempts/traces, truncated or
  malformed traces, unfinished commands, failed attempts and incomplete cleanup
  prevent aggregate distributions and produce exit code 1. Missing optional
  Git counters leave that metric's distribution `null`, with observation counts
  and per-sample reasons. `complete: true` only means the profile's required
  evidence was present, not that timing controls passed or an optimization won.

The trace's command arguments, exit times and exit codes must also match the
runner's separately recorded command inventory. This detects traces cut exactly
between commands and accidentally swapped files; hashes identify inputs but
are not a substitute for retaining the original run and its provenance.

The checked-in real-trace test fixture is the first cached **production** sample
from [run 38295860743](https://github.com/assistant-ui/riftri/actions/runs/38295860743),
`prefix-startup/candidate-cached/git-1-baseline-0.jsonl`, retained verbatim. It
records 5,864 refresh scans during `reset`, and zero during the final `status`
(which still performs a preload/stat pass). It is a parser regression fixture,
not a performance comparison. The earlier prefix optimization did not qualify
as a whole-creation improvement; this profiling tool does not change that result.

Use this breakdown to locate costs, then require same-binary controls and a
fully verified end-to-end comparison for any runtime proposal. Moving the
initial Git content verification to a later command is not eliminating it.
Neither the initial verification nor the final clean check may be skipped to
make a number smaller. No runtime behavior or startup-speed improvement is
claimed by this profiling follow-up.

```sh
node --test docs/benchmarks/startup-profile.test.mjs
```

The [October 10 location controls](benchmarks/apfs-location-controls-2026-10-10.md)
found unstable unchanged-code timings on both host APFS and nested APFS images.
Fourteen cases completed; one was interrupted and one never started. No runtime
optimization or quiet measurement location was accepted. All available records
and the failed outer timeout/cleanup remain in the replayable evidence archive.

The historical location study used
`node docs/benchmarks/apfs-location-controls.mjs BINARY EMPTY_HOST_DIR EMPTY_IMAGE_DIR SOURCE_REPO ATTACHED_IMAGE NEW_REPORT_DIR`.
The image directory must be inside the exact attached APFS image; its backing
file must be on the host directory's filesystem. Both input directories must
be fresh and empty. The script verifies mount identity and uses the checksummed
existing full-verification harness against pinned assistant-ui commit
`038cd9f82b418afe9e6d0080648738f78586fbca`. It runs the same binary on both
labels, serial and four-way, twice per location, with eight alternating pairs
per case. The second set reverses location order; optional final argument
`reverse` reverses the whole sequence for independent counterbalancing.
It stops after an operational failure, retains failed state, and never retries
or forces cleanup. Raw fixture data stays in the measured directories; the
new report directory contains identities, evaluations and driver logs.

Known historical limitation: an outer cancellation can bypass that archived
harness's per-create process-group timeout. It remains unchanged for replay;
do not use it for new long hosted runs. The CI failure below is not a successful
cleanup test. Use the supervised runner above for future experiments and keep
the original failed evidence intact.

These are unchanged-code controls, not a software speedup comparison. Each
case separately reports correctness/completeness and symmetric timing/CPU
stability. Whole fixtures are sequenced rather than interleaving locations
batch by batch, so load, cache history and available space remain confounders.
Keep all samples and retain the image results before detaching it. A complete
run does not imply stable timings or an accepted optimization.

The initial location study is predeclared for two independent macOS CI runners,
one in each order, using production commit
`a58006d7c7b4989a055a967e65d5654281b77ea4` without any candidate patch. Each
runner builds once before timing and uses that executable for every label and
location. Require at least 8 GiB free on the backing filesystem before starting.
There are 328 planned creations and 128 measured batches per runner. Each case
must be complete and pass the existing full lifecycle verification; timing
stability additionally requires median and paired-median ratios within 5% of
one, all paired ratios in `[0.5, 2]`, and median CPU per view within 5% of one.
Retain unstable cases unchanged. This is an environment diagnostic, not a gate
for adopting any runtime optimization. Local timing was not started because
the development machine had only approximately 1.1 GiB available; no local
measurements are claimed. The temporary research workflow was removed after
its terminal results were retained, including the reverse run's 35-minute
deadline and failed non-forced detach. Its source remains in the archive.

For `worktree list --all-states` identity reuse, run
`node docs/benchmarks/listing-identity.mjs BEFORE AFTER NEW_OUTPUT_DIR`.
The fixture has two repositories sharing a state directory. Six alternating
pairs require identical complete reports and verify that the queried and
foreign repositories are each inspected once. A linked-worktree query must
still inspect its distinct recorded main root. Cleanup is checked through
remove, GC and repair. This does not skip storage accounting or diagnostics.

For many-cone sparse selection, compare matching release binaries with
`node docs/benchmarks/sparse-selection.mjs BEFORE AFTER NEW_OUTPUT_DIR`.
Defaults are 20,000 directories, 1,000 selected cones, and three alternating
pairs. Every view must reuse the same base, match all selected file bytes,
exclude every unselected directory, retain the root file, and be Git-clean.
Private-write isolation, sparse compaction, removal, GC and repair must pass
before results are marked complete. CI runs a smaller 512-directory/32-cone
version; timings are observations, never correctness thresholds.

The ignored `reports_sparse_selection_latency` core test compares the repeated
linear scan with exact native parent-path indexing, including construction.
The one-cone path and cheap early matches remain allocation-free; indexing
starts only after cumulative scans reach one full-tree pass. No sparse selection, error order,
checkout-profile hash, or Git behavior changes.

Windows attribute queries now use one NUL-delimited stdin request for Unicode
paths, as Unix already does for raw native bytes. Non-Unicode Windows input
retains the native-argument fallback. To compare the previous 128-path argument
chunks with stdin against the same index and validate identical records:

```sh
cargo test --release --locked -p riftri-git --lib reports_attribute_stdin_latency \
  -- --ignored --nocapture
```

The probe alternates four pairs over 10,000 paths and asserts 79 versus one Git
start. Windows quality CI records its native timings. A local macOS run of the
two query strategies measured 983–1,264 ms versus 26–56 ms; that is component
evidence, not a Windows or complete-worktree timing claim. Real-filesystem tests
also create two clean, isolated 300-Unicode-file views and refuse external
attribute filters before creating state.

For base-diagnostic scaling, compare matching release builds on a native COW
volume using real, distinct-tree lifecycle history:

```sh
node docs/benchmarks/base-diagnostics.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 100 100
```

The fixture creates 100 completed collections, then 100 retained bases through
ordinary Riftri adds/removals. Six alternating full `status --json` pairs must
produce identical reports. It checks clean worktrees and bytes during setup,
then verifies retirement counts, GC, repair, and empty state before marking
results complete. Inputs are limited to 1,000 collections and 1,000 bases.

The ignored core test `reports_marker_removed_lookup_latency` separately
compares 4,000 decoded collection records against 8,000 paths, including index
construction and result equality. Its synthetic phase mix includes interrupted
collections. A local release run measured 214–226 ms for repeated scans versus
0.88–1.09 ms for indexing. This is a component result, not a complete-command
speedup; real history and command timings must be evaluated separately.

To compare accounting worker scheduling on Unix/native COW volumes:

```sh
node docs/benchmarks/accounting-workers.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 20000
```

This creates eight real views, puts 20,000 untracked files in each of the first
two views in journal order, and alternates six complete `status --json` pairs.
It requires identical reports, then removes only its generated untracked trees,
checks tracked bytes and Git cleanliness, removes the views, and verifies empty
state after GC and repair. No timing threshold is a correctness gate. This
deliberately skewed fixture tests queue balancing; it is not representative of
every repository. Keep the worker cap, traversal checks, and first-error order
unchanged when comparing scheduling strategies.

To compare base and view walks in one `status` on Unix/native COW volumes:

```sh
node docs/benchmarks/accounting-bases.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 20000 1 8
```

This commits 20,000 tracked files, so the immutable base is as large as each
view, creates one real view (up to eight), and alternates eight complete
`status --json` pairs. It requires identical reports, prints both medians,
then checks Git cleanliness, removes the views, and verifies empty state after
GC. No timing threshold is a correctness gate.

To compare `worktree list` against retained immutable bases on Unix/native
COW volumes:

```sh
node docs/benchmarks/list-bases.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 5000 10
```

This commits 5,000 tracked files 10 times, adds and removes a view on each
commit to retain 10 bases without `gc`, keeps one live view, and alternates
six `worktree list --json` pairs. Reports must be byte-identical. It prints
both medians, then removes the view and verifies empty state after GC and
repair. No timing threshold is a correctness gate.

On an 8-core Apple M1 (APFS, load average 7 to 22) with release builds, two
runs at the defaults measured a `worktree list --json` median of 109.3 ms
before and 51.2 ms after, then 84.7 ms before and 49.8 ms after. An A/A
control running the before binary on both sides measured 88.0 ms and 94.3 ms,
so differences under about 10% on that machine are noise.

For real Git LFS coverage at the bounded-batch edges, put `git-lfs` on `PATH`
and use matching release builds:

```sh
node docs/benchmarks/real-lfs.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 127,128,129 3
```

The fixture uses the real clean/process filters to create canonical pointers
and local objects of varied sizes, with both distinct and repeated objects.
There is no remote, implicit fetch, or global Git setup. It verifies missing
and same-size-corrupt object refusals, expanded bytes, Git cleanliness, private
write isolation, compaction, removal, GC, repair, and final empty state. Trace2
must show one candidate pointer batch for 127/128 files and two for 129. Raw
paired cached-add timings and the LFS version are saved. macOS CI runs one pair
per boundary against the same binary as a correctness gate, not a speedup claim;
manual comparisons default to three alternating pairs per boundary.

For cold-base LFS expansion, use the supervised comparison (32 checkout paths,
2 MiB each, eight alternating pairs by default):

```sh
node docs/benchmarks/cold-lfs.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 32 2097152 8 1800000
```

This uses real local Git LFS without fetching or changing user configuration.
Each timed add must create a new immutable base; the OS page cache is not
cleared. It checks SHA-256 contents, executable bits, HEAD, Git cleanliness,
private-write isolation from the base and local object store, safe corruption
and missing-object refusal, removal, repair and empty state after GC. A shared
process supervisor bounds every command and the entire run. Failures retain
the fixture, attempts, command logs and raw Git traces. Success also retains
raw samples and binary/runner hashes. Run independent same-binary controls
before and after a comparison; `speedupClaim` stays false in the raw receipt.
Do not infer cached-add speedups from this workload or count CI smoke-test
timings as performance evidence. macOS CI exercises a four-file, 8-MiB-per-file pair and a
budget-expiry receipt with the release binary.

Compare the three retained lanes with
`node docs/benchmarks/cold-lfs-summary.mjs /path/to/lanes`, where the directory
contains `control-before/results.json`, `candidate/results.json`, and
`control-after/results.json`. Qualification requires at least eight complete
pairs in every lane; shorter smoke runs still produce statistics but cannot
claim a speedup. Missing or malformed runner/binary hashes, workload metadata,
or recorded OS/kernel/CPU information are rejected, as are mismatched recorded
environments. Matching those fields does not prove identical host load or
filesystem conditions: keep the same measurement host and volume, fresh build
receipts, and bracketing same-binary controls. Both controls must stay within
5% at p50/p95; the candidate must improve full-creation p50 by at least 5%
without worsening p95 by more than 5%. An optional build-provenance JSON path
as the second argument also checks `baseline.sha256` and `candidate.sha256`
against the recorded binaries.

The opt-in **Cold LFS qualification** workflow runs the same comparison on a
dedicated `macos-15` runner. It runs for PRs changing the hosted study, or by
manual dispatch with an explicit baseline revision and selected candidate ref.
It resolves both commits, records a plan before timing, and builds independent
uncached release binaries with verified Cargo receipts. Three sequential lanes
use 16 × 8-MiB objects and 20 alternating pairs each (120 verified adds total).
The existing thresholds are unchanged; the larger fixed sample size does not
remove outliers, retry a noisy lane, or guarantee low host noise.

The job fails if the comparison does not qualify, independently of the ordinary
correctness CI. Its 90-day artifact retains the plan, build provenance, all
receipts, command output and raw Trace2 files even on failure; fixture
repositories and build directories are not uploaded. The summary verifies
every trace offline and binds the workload and measured binaries to the plan.
After downloading the artifact, reproduce it with
`node docs/benchmarks/cold-lfs-ci.mjs evaluate /path/to/evidence` from the
recorded candidate source (move the existing `summary.json` aside first; the
tool refuses to overwrite evidence). Earlier local or hosted failures remain
part of the evidence and must not be replaced by a later favorable run.

Cold LFS cloning must be evaluated separately from cached worktree creation.
The verified streaming materializer keeps the Git-created checkout file's
mode, ACL and extended attributes.
Two checkout paths for the same object may have different metadata. The core
`lfs_materialization_tests` now make this contract explicit, including source
attributes that must not appear in the checkout.

The APFS `lfs_clone_metadata_restoration_feasibility` test demonstrates why a
direct object clone is insufficient: it copies object-store modes and extended
attributes, and does not retain the existing checkout's ACL. In a private-file
fixture, restoring metadata from the pointer file with `fcopyfile` and
`COPYFILE_METADATA` preserves the cloned contents, replaces attributes and
restores the expected ACL/mode across four source/destination ACL combinations.
The test also verifies private-write isolation. This is a test-only native
experiment, not an LFS transaction, allocation measurement or speedup claim.
See Apple's [copyfile contract](https://github.com/apple-oss-distributions/copyfile/blob/main/copyfile.3)
for the metadata flags; the clone flags for `copyfile` are not proof that an
`fcopyfile` call shared data blocks.

The narrowly scoped APFS runtime candidate handles objects of at least 8 MiB
only when source and destination are same-volume, single-link, caller-owned
ordinary files with matching ownership and no ACLs, xattrs, special modes or
file flags. Other cases retain verified streaming. Descriptor-based cloning,
private staging, complete SHA-256 verification and pre-publication identity
checks protect the new path; a subprocess-exit regression leaves a real clone
behind and proves that add-journal recovery removes it without touching the
object store. No timing claim follows from these correctness tests. Use the
cold-LFS comparison above with `16 8388608 8` to exercise the candidate (128 MiB
per fresh base), including both same-binary control lanes. Do not bypass hashing,
use hardlinks, or infer that this changes the cached-base path.

For journal-history scaling, build the baseline and candidate with the same
release profile, then run this Unix/native-COW fixture:

```sh
node docs/benchmarks/journal-history.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 100
```

It creates the requested number of real add/remove cycles while retaining a
live anchor, alternates four paired `status` and GC-plan measurements, and
requires identical complete JSON reports. Four more alternating pairs then time
`worktree add` and `worktree remove` of a fresh view separately, so remove's own
journal scans do not hide a change to add's. It then applies retirement, verifies
the live view, removes it, collects its base, runs repair, and checks empty
status. A failed run retains its fixture and is not a completed benchmark.
Use larger cycle counts (up to 1,000) when evaluating long-lived repositories.

For live-view repair and protected-base GC planning, use:

```sh
node docs/benchmarks/lifecycle-scaling.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory repair 256 8
```

Replace `repair` with `gc` to create a distinct exact-tree base per view. Build
both binaries with the same release profile and record their source commits.
The runner records binary hashes and all process receipts, alternates eight
pairs per lane, and brackets the candidate with same-baseline controls. Its
predeclared qualification requires both control medians and p95s within 5%,
at least a 5% candidate median reduction, and at most a 5% p95 regression. It
does not evict OS caches or discard samples. Complete JSON reports must match,
all clean views and one deliberately dirty view must survive, and explicit
managed cleanup must finish with no views, bases, or diagnostics. A failed or
noisy run is retained, not evidence of an established latency improvement.

The cold-LFS and lifecycle-scaling runners save result checkpoints by atomic
rename. If saving a failure also fails, stderr retains both errors and the
fixture location; the last checkpoint may be stale. A failed final save leaves
the run incomplete, and lifecycle failures cannot qualify as a speedup. No
failure path force-deletes the retained fixture.

The ignored `reports_journal_relationship_index_latency` core test isolates
grouping 10,000 records, including index construction. A local release run
measured 45,191–48,072 microseconds for linear grouping and 591–776 microseconds
for indexed grouping. This does not establish an end-to-end improvement:
100-cycle command timings were dominated by other costs/noise and did not
demonstrate a clear benefit. Fresh under-lock deletion validation is unchanged.

For a paired, complete cached-add comparison of pointer batching on Unix/native
COW volumes:

```sh
node docs/benchmarks/lfs-pointer-batching.mjs /path/to/before /path/to/after \
  /path/to/new-output-directory 129
```

The baseline must support the same checkout profile and the candidate must use
bounded pointer batching. Both should be matching release builds. This fixture
uses a deterministic clean-filter stub that validates bytes against the local
object; it does not require/install git-lfs and is not a real git-lfs throughput
benchmark. It alternates four pairs, verifies every expanded file and Git
cleanliness, tests private-write isolation, compacts the anchor, removes all
views, collects the base, and checks repair/empty status. Trace2 must show two
candidate body batches for 129 pointers. It saves raw timings/counts and marks
completion only after all checks pass; failures retain the fixture for diagnosis.

A local APFS run against baseline `f970f05` (matching release builds, 129
pointers sharing one 64 KiB local object) passed all checks. Git starts per
cached add fell from 149 to 21, including two candidate pointer-body batches.
Four alternating before/after pairs took, in milliseconds:
`3599/2600`, `3485/1846`, `3668/2445`, and `6675/1727`.
These are complete cached-add timings, not just pointer reads. All four pairs
favored batching, but the shared-object fixture, validating filter stub, small
sample, and busy local host limit generalization to real LFS repositories.

Reusing the already inspected common Git directory removes a further three Git
starts per normal-repository LFS add (21 to 18 in every sample of the same
129-pointer fixture, baseline `0054655`). Four alternating release-build pairs
took `3072/2893`, `5084/3760`, `4170/2408`, and `4369/7440` milliseconds.
All validation and cleanup passed, but this busy-host run does not demonstrate
a consistent wall-clock improvement. The deterministic benefit is fewer Git
processes; no pointer, object, or final-cleanliness check is cached or removed.

For a sparse/full comparison on an exported source tree, run:

```sh
node docs/benchmarks/sparse-cone.mjs /path/to/riftri /path/to/source \
  EXACT_COMMIT /path/to/new-output-directory packages/react
```

The [sparse harness](benchmarks/sparse-cone.mjs) verifies that its independent
fixture has the source's exact Git tree ID. Ordinary Git supplies the expected
cone shape and skip-worktree bits. It checks every created view against those
semantics, keeps sparse and full bases separate, records one cold and three
cached samples for each profile, then removes the views and collects the bases.
Logical bytes/file counts, latency, and volume-level allocation deltas are
separate fields. Volume deltas are noisy on a busy host; use a quiet volume with
ample free space. Dependencies and builds are not included, and incomplete runs
are not benchmark evidence. The selected directory must exist in the exact tree.

For a real-project, ten-agent run using the public direct-download CLI, see
[the assistant-ui experiment](benchmarks/assistant-ui-ten-agents-2026-09-12.md).
It records both allocation savings and slower creation, along with the
repository compatibility adjustment and workload limitations.

For a historical cached-creation baseline on a real repository, see
[the assistant-ui cached creation baseline](benchmarks/assistant-ui-cached-creation-2026-09-25.md).
It records serial and ten-way concurrent latencies, reports the two physical
allocation measurements separately, and retains an outlier rather than dropping
it. It is a baseline for #211, not a comparison between versions.

The [October 1 diagnostic](benchmarks/assistant-ui-diagnostic-2026-10-01.md)
records serial process counts and next profiling targets. Heavy host pressure
prevented a complete comparison, so it makes no latency claim.

For the narrower checkout-configuration optimization, see
[the batching comparison](benchmarks/checkout-config-batching-2026-09-13.md).
It includes process counts, paired timings, correctness checks, and raw samples.

For the follow-up shared-reader base-lock change, see
[the concurrent verification comparison](benchmarks/shared-base-readers-2026-09-13.md).
It measures the incremental change on top of configuration batching and records
both the median improvement and slower individual pairs.

For the test-only APFS directory-clone candidate, see
[the bulk directory evaluation](benchmarks/apfs-bulk-directory-clone-2026-09-13.md).
It records behavioral parity, a directory-metadata difference, allocation, and
five local timing samples. The candidate is deliberately not used in production.

The [paired creation harness](benchmarks/checkout-config-batching.mjs) can also
compare a proposed optimization with a baseline on an exact exported Git tree:

```sh
RIFTRI_BENCH_SINGLE_ROUNDS=4 RIFTRI_BENCH_BATCH_ROUNDS=2 \
RIFTRI_BENCH_WORKERS=10 node docs/benchmarks/checkout-config-batching.mjs \
  /path/to/baseline/riftri /path/to/candidate/riftri \
  /path/to/source EXACT_COMMIT /path/to/new-output-directory
```

Use matching build profiles and a quiet volume with ample free space. The
harness also runs ordinary Git as a control, alternating its position between
rounds. Concurrent `git worktree add` in one repository can fail, so in
concurrent batches the control registers worktrees one at a time, as Riftri
does, and checks them out concurrently. It defaults to ten workers and writes
nearest-rank p50/p95 summaries for serial adds, concurrent views, and batch
wall times, retaining every sample.
Cold samples and the warm-up anchor are excluded from cached summaries.

`RIFTRI_BENCH_COLD_ROUNDS=4` repeats empty-base-cache creation in alternating
before/after order, with managed removal and garbage collection between each
sample. `coldSummaries` reports these samples separately; this is a cold Riftri
base cache, not a claim that the OS page cache was flushed. Small
sample counts are exposed; a p95 from one or two samples is not a stable tail
estimate. Summaries are written only after content/mode/symlink checks, private
write isolation, removal, and final empty-state checks all succeed. Timings
include process startup and Trace2 instrumentation; volume deltas include
concurrent host activity and are not per-file physical allocation.

The test-only `reports_bounded_checkout_worker_latency` benchmark compares
sequential materialization with an explicitly supplied Git worker cap (at most
four available CPUs, with a 1,024-file threshold):

```sh
cargo test --release -p riftri-git --lib reports_bounded_checkout_worker_latency \
  -- --ignored --nocapture
```

This candidate is **not enabled in production**. On October 8, 2026, a local
APFS experiment reduced isolated 4,096-file materialization from approximately
735 ms to 521 ms median. However, a separate 4,098-file, 33.6 MB full CLI fixture
against release 0.6.3 was slower in three of four alternating cold pairs:
nearest-rank p50 was 2.56 s sequential versus 3.07 s with the prototype enabled.
The index-synchronization phase varied substantially, so these measurements do
not establish the cause or predict every filesystem. Content, modes, symlinks,
Git cleanliness, concurrent private-write isolation, shared-base reuse, removal,
and final empty-state verification passed. Keep the benchmark and compatibility
coverage, but require repeatable end-to-end gains before changing the default.

The same-binary smoke test proves the harness works, not a speedup. macOS CI
runs it against release builds on a 1,026-file fixture with ten concurrent
views. Run it locally with:

```sh
RIFTRI_BENCH_TEST_BINARY="$PWD/target/release/riftri" node --test docs/benchmarks/*.test.mjs
```

The
harness records cold samples, alternating cached serial samples, and ten-way
cached batches through both explicit and process-scoped interfaces. It records
Git Trace2 process counts, observed CLI phase timestamps, and batch volume
deltas separately. Phase timestamps are observed at stderr receipt, not an
internal profiler; the shim does not emit the explicit CLI's phase stream.
The fixture must have the source's exact tree ID, and every successful view is
checked against the tracked-content manifest and removed through Riftri. Each
concurrent batch also checks private-write isolation. A failed or disk-full run
is incomplete evidence; do not use its partial samples for a speedup claim.

Riftri includes one ignored integration benchmark for comparing worktree
creation and physical allocation on a real supported destination filesystem.
It exercises the same public core transaction used by the CLI; no synthetic
storage implementation is involved.

Run it on an otherwise quiet APFS volume:

```console
$ RIFTRI_BENCHMARK_OUTPUT=riftri-benchmark.json \
  cargo test -p riftri-core --test native_cow_benchmark \
  reports_cold_cached_and_private_write_costs -- \
  --ignored --exact --nocapture
```

Linux and Windows runs also enable the integration feature and place their
temporary directory on the volume under test:

```console
$ TMPDIR=/path/on/supported-volume \
  RIFTRI_BENCHMARK_OUTPUT=riftri-benchmark.json \
  cargo test -p riftri-core --features native-cow-integration \
  --test native_cow_benchmark reports_cold_cached_and_private_write_costs -- \
  --ignored --exact --nocapture
```

The JSON report records:

- the selected backend and host platform;
- cold creation time, including immutable-base materialization;
- cached creation time, reusing that exact-tree base;
- destination-volume growth for both creations;
- volume growth after a private 4 MiB write; and
- filesystem-accounted bytes for the cached view before and after that write.

The per-view accounting fields are `null` for helper-backed OverlayFS because
its journal-owned kernel work directory is deliberately root-owned and not
scannable by the calling user. Volume-growth evidence remains available for
that backend; the benchmark does not relax helper permissions to obtain an
extra metric.

Timing values are observations, not pass/fail thresholds. Host load, Git and
filesystem caches, antivirus software, file count, and storage hardware all
affect them. The correctness gate remains deterministic: both worktrees must be
clean and isolated, the second add must reuse the base, and a cached 32 MiB view
must consume less than 25% of its logical payload in new volume allocation.

Filesystem-accounted bytes can count shared blocks more than once and are not
exclusive physical disk use. The before/after free-space deltas are the primary
physical-sharing evidence and should be measured on a quiet disposable volume.
OverlayFS may allocate the full backing file on its first data write because
copy-up happens at file granularity; that is expected and is reported rather
than hidden.

CI uploads one JSON artifact for APFS, Btrfs, reflink-enabled XFS,
helper-backed OverlayFS, and ReFS. Artifact names start with
`native-cow-benchmark-`, making runs directly comparable without treating one
shared hosted runner as a permanent performance baseline.

## Cached creation baseline

`reports_cached_creation_baseline_serial_and_concurrent` in
`crates/riftri-core/tests/native_cow_benchmark.rs` records what a cached
creation costs, serially and with ten views released together against one
already-verified base. It exists for #211, whose first requirement is a current
baseline before anything is optimized.

The concurrent phase is the interesting one: a barrier releases all ten threads
at once so they overlap rather than queue, every per-view latency is reported
rather than a mean, and the run asserts that all ten reused the single base
instead of rebuilding it.

**This harness is not itself a published baseline.** It runs under `cargo test`
with debug binaries, unlike the records in `docs/benchmarks/`, which use release
binaries, alternating pairs, and a real repository fixture. Two runs on a busy
laptop moved every absolute number by a factor of two to four, so figures taken
that way are worth nothing as a baseline. CI records it on the disposable APFS
volume and uploads `cached-creation-baseline-macos-apfs`; a baseline worth
optimizing against should come from there, or from a run following the
methodology the `docs/benchmarks/` records already use.

The Git invocation counts the issue also asks about are a hard contract
elsewhere: `crates/riftri-cli/tests/git_invocation_budget.rs` caps a cold add at
19 invocations and a detached cached add at 14; a cached existing-branch add
is capped at 17. These budgets cover the test's attribute-free fixture, rather
than every checkout profile, and the test fails when a budget grows.
