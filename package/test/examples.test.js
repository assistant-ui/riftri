const assert = require("node:assert/strict");
const { execFileSync } = require("node:child_process");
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

test("parallel tasks renders gross, private, and saved bytes from one status report", (t) => {
  const fixture = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-parallel-tasks-"));
  t.after(() => fs.rmSync(fixture, { recursive: true, force: true }));
  const runner = path.join(fixture, "parallel-tasks/run.mjs");
  fs.cpSync(path.join(examples, "parallel-tasks"), path.dirname(runner), { recursive: true });
  fs.mkdirSync(path.join(fixture, "lib"));
  fs.writeFileSync(
    path.join(fixture, "lib/riftri.mjs"),
    `
    let statusReads = 0;
    export function riftri([command, subcommand]) {
      if (command === "worktree" && subcommand === "list") throw new Error("Unexpected inventory read");
      if (command !== "status") return {};
      if (++statusReads > 1) throw new Error("Status read twice");
      return JSON.parse(process.env.TEST_STATUS);
    }
  `,
  );

  function measurements(worktrees, saved_bytes, counts_complete = true) {
    const report = {
      state_directory: path.join(fixture, "state"),
      worktrees,
      saved_bytes,
      counts_complete,
    };
    const output = execFileSync(process.execPath, [runner, fixture, "1"], {
      encoding: "utf8",
      env: { ...process.env, TEST_STATUS: JSON.stringify(report) },
    });
    const scope = counts_complete ? "all" : "reported";
    assert.ok(output.includes(`${scope} active worktrees (${worktrees.length})`), output);
    assert.ok(output.includes(report.state_directory), output);
    return output.match(/\b(?:allocated_bytes|private_bytes|saved_bytes)=\S+/g);
  }

  const first = { allocated_bytes: 100, private_bytes: 4 };
  assert.deepEqual(measurements([first, { allocated_bytes: 20, private_bytes: 8 }], -7), [
    "allocated_bytes=120",
    "private_bytes=12",
    "saved_bytes=-7",
  ]);
  const zero = ["allocated_bytes=0", "private_bytes=0", "saved_bytes=0"];
  assert.deepEqual(measurements([{ allocated_bytes: 0, private_bytes: 0 }], 0), zero);
  assert.deepEqual(measurements([], 0, false), zero);
  assert.deepEqual(measurements([first], -4, false), [
    "allocated_bytes=100",
    "private_bytes=4",
    "saved_bytes=-4",
  ]);
  for (const unknown of [null, undefined]) {
    assert.deepEqual(
      measurements([first, { allocated_bytes: 20, private_bytes: unknown }], unknown),
      ["allocated_bytes=120", "private_bytes=unknown", "saved_bytes=unknown"],
    );
    assert.deepEqual(measurements([{ allocated_bytes: unknown, private_bytes: 0 }], 0), [
      "allocated_bytes=unknown",
      "private_bytes=0",
      "saved_bytes=0",
    ]);
  }
});
