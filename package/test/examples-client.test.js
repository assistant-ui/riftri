"use strict";

// examples/lib/riftri.mjs is copyable code: a reader pastes it into their own
// harness, so a defect here ships into other people's runners. It drifted from
// the package client and carried the same four bugs #349-#352 fixed there.

const assert = require("node:assert/strict");
const { execFileSync, spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { pathToFileURL } = require("node:url");

const root = path.resolve(__dirname, "../..");
// Windows rejects a bare absolute path here: the ESM loader reads "D:\\..." as
// a URL scheme. Every dynamic import of a local file needs a file:// URL.
const client = () => import(pathToFileURL(path.join(root, "examples/lib/riftri.mjs")).href);
const onWindows = process.platform === "win32";

test("real child output preserves Unicode in example reports and receipts", async () => {
  const { riftri } = await client();
  const expected = { message: "café/日本/🚀", nextCommand: "riftri status café/日本/🚀" };
  for (const code of [0, 1]) {
    const script = `
      const stream = process.${code === 0 ? "stdout" : "stderr"};
      const bytes = Buffer.from(${JSON.stringify(JSON.stringify(expected))});
      const split = bytes.indexOf(0xc3) + 1;
      stream.write(bytes.subarray(0, split));
      setTimeout(() => {
        stream.write(bytes.subarray(split));
        process.exitCode = ${code};
      }, 100);
    `;
    const result = riftri(["-e", script, "fixture"], { bin: process.execPath });
    if (code === 0) assert.deepEqual(await result, expected);
    else await assert.rejects(result, (error) => {
      assert.deepEqual(error.receipt, expected);
      assert.equal(error.message, expected.message);
      return true;
    });
  }
});

function scratch(t) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-example-"));
  t.after(() => fs.rmSync(directory, { recursive: true, force: true }));
  return directory;
}

function stub(directory, body, name = "fake-riftri") {
  const file = path.join(directory, name);
  fs.writeFileSync(file, `#!/bin/sh\n${body}\n`);
  fs.chmodSync(file, 0o755);
  return file;
}

test("riftri flags go before the exec payload, never inside it", { skip: onWindows }, async (t) => {
  const { riftri } = await client();
  const directory = scratch(t);
  const log = path.join(directory, "argv.txt");
  const bin = stub(directory, `: > ${log}\nfor a in "$@"; do printf '%s\\n' "$a" >> ${log}; done`);

  await riftri(["exec", "--", "git", "--version"], { cwd: directory, bin, json: false });
  assert.deepEqual(fs.readFileSync(log, "utf8").trim().split("\n"), [
    "exec",
    "--json-errors",
    "--",
    "git",
    "--version",
  ]);
});

test("malformed JSON rejects instead of killing the host process", { skip: onWindows }, async (t) => {
  const { riftri } = await client();
  const directory = scratch(t);
  const bin = stub(directory, "printf '{bad'\nexit 0");
  await assert.rejects(
    () => riftri(["status"], { cwd: directory, bin }),
    (error) => {
      assert.match(error.message, /not JSON/);
      assert.match(error.message, /\{bad/, "includes the output to diagnose from");
      return true;
    },
  );
});

test("a silent nonzero exit still produces a message", { skip: onWindows }, async (t) => {
  // `stderr.trim() ?? fallback` kept the empty string, because "" is not
  // nullish, so the thrown error had no message at all.
  const { riftri } = await client();
  const directory = scratch(t);
  const bin = stub(directory, "exit 7");
  await assert.rejects(
    () => riftri(["status"], { cwd: directory, bin }),
    (error) => {
      assert.equal(error.exitCode, 7);
      assert.equal(error.message, "riftri exited 7");
      return true;
    },
  );
});

test("a signalled riftri reports the signal, not a null status", { skip: onWindows }, async (t) => {
  const { riftri } = await client();
  const directory = scratch(t);
  const bin = stub(directory, "kill -TERM $$");
  await assert.rejects(
    () => riftri(["status"], { cwd: directory, bin }),
    (error) => {
      assert.equal(error.signal, "SIGTERM");
      assert.equal(error.wasSignalled, true);
      assert.equal(error.exitCode, 128 + os.constants.signals.SIGTERM);
      assert.equal(error.message, "riftri terminated by SIGTERM");
      return true;
    },
  );
});

test("run() resolves a number for a signalled child", { skip: onWindows }, async (t) => {
  // It resolved null, though its contract promises an exit code, so a caller
  // checking `code !== 0` silently treated a killed command as success.
  const { run } = await client();
  const code = await run("/bin/sh", ["-c", "kill -TERM $$"], { cwd: scratch(t) });
  assert.equal(code, 128 + os.constants.signals.SIGTERM);
  assert.notEqual(code, 0, "a killed command must not look like success");
});

test("run() still reports ordinary exit codes", { skip: onWindows }, async (t) => {
  const { run } = await client();
  assert.equal(await run("/bin/sh", ["-c", "exit 0"], { cwd: scratch(t) }), 0);
  assert.equal(await run("/bin/sh", ["-c", "exit 9"], { cwd: scratch(t) }), 9);
});

test("isOptimizable answers false only for a refusal", { skip: onWindows }, async (t) => {
  const { isOptimizable, EXIT } = await client();
  const directory = scratch(t);

  const receipt = { schemaVersion: 1, outcome: "failed", code: "unsupported", category: "policy", cleanup: "not-needed" };
  const refused = stub(directory, `printf '%s' '${JSON.stringify(receipt)}' >&2\nexit ${3}`, "refuse");
  assert.equal(await isOptimizable(directory, "t", { bin: refused }), false);
  assert.equal(EXIT.POLICY, 3);

  const missing = path.join(directory, "not-here");
  await assert.rejects(
    () => isOptimizable(directory, "t", { bin: missing }),
    (error) => (assert.equal(error.code, "ENOENT"), true),
  );
});

test("fallback-detection and isOptimizable follow destination readiness", async (t) => {
  const { isOptimizable } = await client();
  const directory = scratch(t);
  const repository = path.join(directory, "repo");
  const destination = path.join(directory, "task-detected");
  const bin = path.join(directory, onWindows ? "riftri.exe" : "riftri");
  // With Node as the executable, each Riftri subcommand runs its own fixture script.
  if (onWindows) fs.copyFileSync(process.execPath, bin);
  else fs.symlinkSync(process.execPath, bin);
  const env = {
    ...process.env,
    PATH: directory + path.delimiter + process.env.PATH,
    GIT_CONFIG_GLOBAL: path.join(root, ".cargo/test-config/git/config"),
    GIT_CONFIG_NOSYSTEM: "1",
    RIFTRI_BYPASS: "1",
  };
  const git = (...args) => execFileSync("git", args, { env, encoding: "utf8" }).trim();
  const identity = ["-c", "user.name=Test", "-c", "user.email=test@example.invalid"];
  git("init", "-q", "-b", "main", repository);
  git("-C", repository, ...identity, "commit", "--allow-empty", "-qm", "fixture");

  const doctor = (status, blockers) => {
    const report = {
      cow_backend_active: true,
      repository_enabled: false,
      destination_readiness: { status, blockers },
    };
    fs.writeFileSync(
      path.join(repository, "doctor"),
      `console.log(JSON.stringify(${JSON.stringify(report)}));`,
    );
  };
  const runExample = () => {
    const runner = path.join(root, "examples/fallback-detection/run.mjs");
    const result = spawnSync(process.execPath, [runner, repository], { env, encoding: "utf8" });
    assert.ifError(result.error);
    return result;
  };

  const activation = { kind: "repository-activation", explanation: "interception is disabled" };
  doctor("needs-activation", [activation]);
  assert.equal(await isOptimizable(repository, destination, { bin }), true);
  const refuseAdd = (code) => {
    const receipt = {
      schemaVersion: 1,
      outcome: "failed",
      category: "policy",
      cleanup: "not-needed",
      code,
    };
    fs.writeFileSync(
      path.join(repository, "worktree"),
      `console.error(JSON.stringify(${JSON.stringify(receipt)})); process.exitCode = 3;`,
    );
  };
  refuseAdd("unsupported-checkout");
  const refused = runExample();
  assert.equal(refused.status, 0, refused.stderr);
  assert.match(refused.stdout, /riftri refused \(unsupported-checkout\), falling back to git/);
  assert.match(refused.stdout, /created with plain git/);
  assert.equal(git("-C", destination, "branch", "--show-current"), "agent/detected");
  assert.equal(
    git("-C", destination, "rev-parse", "HEAD"),
    git("-C", repository, "rev-parse", "HEAD"),
  );

  const assertGitFailure = (result) => {
    const plainGit = spawnSync("git", ["worktree", "add", destination, "-b", "agent/detected"], {
      cwd: repository,
      env,
      encoding: "utf8",
    });
    assert.ifError(plainGit.error);
    assert.ok(plainGit.status > 0, "the plain Git add must fail");
    assert.equal(result.status, plainGit.status, result.stderr);
    assert.doesNotMatch(result.stdout, /created with plain git/);
  };
  doctor("blocked", [activation, { kind: "destination", explanation: "destination is occupied" }]);
  assert.equal(await isOptimizable(repository, destination, { bin }), false);
  const blocked = runExample();
  assert.match(blocked.stdout, /backend: git \(destination is occupied\)/);
  assertGitFailure(blocked);

  git("-C", repository, "worktree", "remove", destination);
  doctor("needs-activation", [activation]);
  refuseAdd("branch-already-exists");
  const existingBranch = runExample();
  assert.match(
    existingBranch.stdout,
    /riftri refused \(branch-already-exists\), falling back to git/,
  );
  assertGitFailure(existingBranch);
});

test("the example client matches the package client's error contract", async () => {
  // Same names, so a reader moving between the two is not silently wrong.
  const { RiftriError } = await client();
  const pkg = require(path.join(root, "package/lib/client.js"));
  const error = new RiftriError(3, null, "");
  const packaged = new pkg.RiftriError(3, null, "");
  for (const field of [
    "exitCode",
    "signal",
    "receipt",
    "report",
    "wasSignalled",
    "isPolicyRefusal",
    "isUsageError",
    "isBusy",
    "isStorageFull",
    "needsRepair",
  ]) {
    assert.equal(field in error || error[field] !== undefined, true, `example client is missing ${field}`);
    assert.equal(
      typeof error[field],
      typeof packaged[field],
      `${field} differs in type between the two clients`,
    );
  }
  assert.equal(error.exitCode, packaged.exitCode);
  assert.equal(error.isPolicyRefusal, false);
});

test("recover surfaces each repair error a human must handle", { skip: onWindows }, async (t) => {
  // Repair prints its report and then exits 1 when an operation needs a human,
  // so a check of `errors` on a resolved report never ran.
  const { recover } = await client();
  const directory = scratch(t);
  const report = { schema_version: 1, scanned: 2, errors: ["op-1: changed worktree kept"] };
  const failing = stub(
    directory,
    `printf '%s' '${JSON.stringify(report)}'\necho '1 operation(s) need manual attention' >&2\nexit 1`,
    "repair-fails",
  );
  await assert.rejects(recover(directory, { bin: failing }), (error) => {
    assert.match(error.message, /op-1: changed worktree kept/);
    assert.match(error.message, /need manual attention/);
    assert.deepEqual(error.report.errors, report.errors);
    assert.equal(error.exitCode, 1);
    assert.equal(error.isPolicyRefusal, false);
    return true;
  });

  const clean = { scanned: 0, errors: [] };
  const passing = stub(directory, `printf '%s' '${JSON.stringify(clean)}'\nexit 0`, "repair-passes");
  assert.deepEqual(await recover(directory, { bin: passing }), clean);
});

test("example fallback refuses to retry a worktree created before a failed hook", { skip: onWindows }, async (t) => {
  const { riftri } = await client();
  const directory = scratch(t);
  const report = { schema_version: 1, destination: "../created", post_checkout: { exit_code: 3 } };
  const bin = stub(directory, `printf '%s' '${JSON.stringify(report)}'\nexit 3`);
  await assert.rejects(riftri(["worktree", "add", "../created"], { bin, cwd: directory }), (error) => {
    assert.equal(error.isPolicyRefusal, false);
    assert.deepEqual(error.report, report);
    return true;
  });
});

// The client's doc comment decides which calls a harness makes with the default
// `json: true`. Naming a command that rejects `--json` on the wrong side turns a
// receipt's nextCommand, such as `riftri state unregister`, into a usage error.
test("the example client's --json guidance matches the CLI", () => {
  const source = fs.readFileSync(path.join(root, "examples/lib/riftri.mjs"), "utf8");
  const comment = source.slice(0, source.indexOf("export function riftri(")).split("/**").pop();
  const prose = comment.replace(/\s*\n\s*\*\s*/g, " ");
  const binary = path.join(root, "target/debug", onWindows ? "riftri.exe" : "riftri");
  const acceptsJson = (command) => {
    const help = spawnSync(binary, [...command.split(" "), "--help"], { encoding: "utf8" });
    assert.equal(help.status, 0, `riftri ${command} --help failed: ${help.stderr}`);
    return /--json(?![-\w])/.test(help.stdout);
  };
  const accepted = ["doctor", "backends", "status", "history", "repair", "gc", "worktree list"];
  const rejected = ["enable", "disable", "exec", "shell status", "state unregister"];
  for (const command of accepted) {
    const name = command.startsWith("worktree ") ? "every worktree subcommand" : command;
    assert.ok(prose.includes(name), `the client comment must list ${command} as taking --json`);
    assert.equal(acceptsJson(command), true, `riftri ${command} should accept --json`);
  }
  for (const command of rejected) {
    assert.ok(prose.includes(command), `the client comment must tell callers to pass json: false for ${command}`);
    assert.equal(acceptsJson(command), false, `riftri ${command} should reject --json`);
  }
});
