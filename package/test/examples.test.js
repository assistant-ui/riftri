const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");

const root = path.resolve(__dirname, "../..");
const examples = path.join(root, "examples");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8");

const folders = ["basic-runner", "fallback-detection", "parallel-tasks", "wrapped-agent"];

test("every example folder is runnable and indexed", () => {
  const index = read("examples/README.md");
  for (const folder of folders) {
    const entry = path.join(examples, folder, "run.mjs");
    assert.ok(fs.existsSync(entry), `missing examples/${folder}/run.mjs`);
    assert.match(fs.readFileSync(entry, "utf8"), /^#!\/usr\/bin\/env node/);
    assert.ok(index.includes(`${folder}/`), `examples/README.md must link ${folder}`);
  }
  // Nothing new should appear without an index entry.
  const present = fs
    .readdirSync(examples, { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && entry.name !== "lib")
    .map((entry) => entry.name)
    .sort();
  assert.deepEqual(present, [...folders].sort());
});

test("examples stay dependency-free so they run from a clone", () => {
  for (const folder of [...folders, "lib"]) {
    assert.ok(
      !fs.existsSync(path.join(examples, folder, "package.json")),
      `examples/${folder} must not need an install step`,
    );
  }
  const sources = [
    "examples/lib/riftri.mjs",
    ...folders.map((folder) => `examples/${folder}/run.mjs`),
  ];
  for (const source of sources) {
    for (const specifier of read(source).matchAll(/from "([^"]+)"/g)) {
      const target = specifier[1];
      const local = target.startsWith(".") || target.startsWith("node:");
      assert.ok(local, `${source} imports ${target}; keep examples dependency-free`);
    }
  }
});

test("the shared client documents the exit codes it branches on", () => {
  const client = read("examples/lib/riftri.mjs");
  // These mirror docs/cli.md. A change there should fail here.
  for (const code of ["SUCCESS: 0", "OPERATIONAL: 1", "USAGE: 2", "POLICY: 3"]) {
    assert.ok(client.includes(code), `examples/lib/riftri.mjs must define ${code}`);
  }
  // `--json` is not accepted by every command, so the client must be able to
  // omit it rather than always appending it.
  assert.match(client, /json = true/);
  assert.match(client, /\["--json-errors"\]/);
});

test("the custom harness guide points at the runnable examples", () => {
  assert.match(read("docs/custom-harness.md"), /\.\.\/examples\/|examples\//);
});

test("fallback-detection leaves repository activation to the user", () => {
  const runner = read("examples/fallback-detection/run.mjs");
  assert.doesNotMatch(runner, /\[\s*["']enable["']\s*\]/);
  assert.doesNotMatch(runner, /\brepository_enabled\b/);
});

for (const [count, reusedBase, summary] of [
  [3, true, "bases materialized: 0, reused: 3"],
  [0, true, "bases materialized: 0, reused: 0"],
  [1, false, "bases materialized: 1, reused: 0"],
]) {
  test(`parallel-tasks reports "${summary}"`, { skip: process.platform === "win32" }, (t) => {
    const directory = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-parallel-"));
    t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
    const stub = `#!/bin/sh
case "$1 $2" in
  "worktree add") echo '{"backend":"apfs-clone","reused_base":${reusedBase}}' ;;
  "worktree list") echo '{"worktrees":[]}' ;;
  "repair "*|"worktree remove"|"gc "*) echo '{}' ;;
  *) exit 2 ;;
esac
`;
    fs.writeFileSync(path.join(directory, "riftri"), stub, { mode: 0o755 });
    const runner = path.join(examples, "parallel-tasks/run.mjs");
    const result = spawnSync(process.execPath, [runner, directory, String(count)], {
      env: { ...process.env, PATH: directory },
      encoding: "utf8",
    });
    assert.ifError(result.error);
    assert.equal(result.status, 0, result.stderr);
    assert.ok(result.stdout.split("\n").includes(summary), result.stdout);
  });
}
