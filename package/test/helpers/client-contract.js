const assert = require("node:assert/strict");
const { spawnSync } = require("node:child_process");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const ts = require("typescript");
const { Riftri } = require("../../lib/client.js");

const root = path.resolve(__dirname, "../../..");

// Immutable bases are read-only directories, so restore owner write before
// removing the tree.
function removeTree(directory) {
  const visit = (entry) => {
    if (!fs.lstatSync(entry).isDirectory()) return;
    fs.chmodSync(entry, 0o700);
    for (const name of fs.readdirSync(entry)) visit(path.join(entry, name));
  };
  if (fs.existsSync(directory)) visit(directory);
  fs.rmSync(directory, { recursive: true, force: true });
}

function fixture(t) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "riftri-contract-"));
  t.after(() => removeTree(directory));
  const repository = path.join(directory, "repository");
  const stateDir = path.join(directory, "state");
  fs.mkdirSync(stateDir);
  const git = spawnSync("git", ["init", "--quiet", repository], { encoding: "utf8" });
  assert.equal(git.status, 0, git.stderr);
  const binary = path.join(root, "target", "debug", process.platform === "win32" ? "riftri.exe" : "riftri");
  return { directory, repository, stateDir, client: new Riftri({ repository, stateDir, binary }) };
}

// A repository with one commit and, when the volume supports copy-on-write,
// one managed worktree, plus a corrupt operation journal so every report has a
// diagnostic issue. Without copy-on-write the state directory is registered
// directly so the diagnostic still appears in the all-states inventory.
async function populatedFixture(t) {
  const context = fixture(t);
  const { directory, repository, stateDir, client } = context;
  const identity = ["-c", "user.name=test", "-c", "user.email=test@example.invalid"];
  fs.writeFileSync(path.join(repository, "README.md"), "populated\n");
  for (const args of [["add", "README.md"], [...identity, "commit", "--quiet", "-m", "initial"]]) {
    const git = spawnSync("git", ["-C", repository, ...args], { encoding: "utf8" });
    assert.equal(git.status, 0, git.stderr);
  }
  const doctor = await client.doctor();
  if (process.platform === "darwin") assert.equal(doctor.cow_backend_active, true, "APFS must support clones");
  const destination = path.join(directory, "view");
  let added = false;
  if (doctor.cow_backend_active) {
    await client.worktree.add(destination, { detach: true, meta: { agent: "test" } });
    added = true;
  } else {
    const git = spawnSync("git", ["-C", repository, "config", "--add", "riftri.stateDirectory", stateDir], { encoding: "utf8" });
    assert.equal(git.status, 0, git.stderr);
  }
  fs.mkdirSync(path.join(stateDir, "operations"), { recursive: true });
  fs.writeFileSync(path.join(stateDir, "operations", "corrupt.json"), "{not-json\n");
  return { ...context, destination, added };
}

function assertTypes(directory, source, types = []) {
  const file = path.join(directory, "contract.ts");
  const declaration = path.join(root, "package/lib/client").replaceAll("\\", "/");
  const imports = ["Riftri", "StatusReport", ...types].join(", ");
  fs.writeFileSync(file, `import { ${imports} } from ${JSON.stringify(declaration)};\n${source}`);
  const program = ts.createProgram([file], {
    noEmit: true,
    strict: true,
    target: ts.ScriptTarget.ES2022,
    module: ts.ModuleKind.CommonJS,
    moduleResolution: ts.ModuleResolutionKind.Node10,
    typeRoots: [path.join(root, "node_modules/@types")],
    types: ["node"],
  });
  const diagnostics = ts.getPreEmitDiagnostics(program);
  assert.equal(diagnostics.length, 0, ts.formatDiagnosticsWithColorAndContext(diagnostics, {
    getCanonicalFileName: (name) => name,
    getCurrentDirectory: () => root,
    getNewLine: () => "\n",
  }));
}

module.exports = { fixture, populatedFixture, assertTypes };
