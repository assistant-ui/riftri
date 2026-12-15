#!/usr/bin/env node
// Using Riftri as your default workspace layer, safely.
//
//   node examples/fallback-detection/run.mjs <repository>
//
// Optimized worktrees need APFS, Btrfs, reflink XFS, ReFS, or OverlayFS, so a
// harness that hard-requires Riftri breaks for users who have none of them.
// Detect once, use Riftri when it is available, fall back to plain Git when it
// is not. Both paths produce a real Git worktree.

import path from "node:path";
import { riftri, run } from "../lib/riftri.mjs";

const repository = path.resolve(process.argv[2] ?? ".");
const destination = path.join(path.dirname(repository), "task-detected");
const branch = "agent/detected";

/** Decide once, before committing to a path. `doctor` creates nothing. */
async function chooseBackend() {
  let report;
  try {
    report = await riftri(["doctor", "--destination", destination], {
      cwd: repository,
    });
  } catch (error) {
    if (error.code === "ENOENT") return { use: "git", why: "riftri not installed" };
    return { use: "git", why: `doctor failed: ${error.message}` };
  }

  if (!report.cow_backend_active) {
    return { use: "git", why: "no copy-on-write backend on this volume" };
  }
  const readiness = report.destination_readiness;
  if (readiness?.status === "blocked") {
    const blocker = readiness.blockers?.find(({ kind }) => kind !== "repository-activation");
    return { use: "git", why: blocker?.explanation ?? "destination is blocked" };
  }
  // Repository enablement only gates interception of plain `git worktree add`.
  return { use: "riftri", why: `${readiness?.backend ?? "copy-on-write backend"} ready` };
}

async function main() {
  const choice = await chooseBackend();
  console.log(`backend: ${choice.use} (${choice.why})`);

  const args = ["worktree", "add", destination, "-b", branch];
  if (choice.use === "riftri") {
    try {
      const created = await riftri(args, { cwd: repository });
      console.log(`created with riftri: backend=${created.backend}`);
      return;
    } catch (error) {
      if (!error.isPolicyRefusal) throw error;
      // Riftri can refuse non-cone sparse checkout, submodules, custom filters,
      // or an existing branch. It changed nothing, so Git can try the same add.
      console.log(`riftri refused (${error.receipt?.code}), falling back to git`);
    }
  }

  const code = await run("git", args, { cwd: repository });
  process.exitCode = code;
  console.log(code === 0 ? "created with plain git" : `git failed: ${code}`);
}

main().catch((error) => {
  console.error(error.message);
  process.exit(1);
});
