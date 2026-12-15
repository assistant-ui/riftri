const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const root = path.resolve(__dirname, "../..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8");

test("the harness guide directs bare-repository activation to a linked worktree", () => {
  const bullet = read("docs/custom-harness.md").split("\n- ")
    .find((entry) => entry.startsWith("`bare-repository`"));
  assert.ok(bullet, "missing bare-repository entry");
  for (const command of ["riftri enable", "riftri disable"]) {
    assert.ok(bullet.includes(command), command);
  }
  assert.match(bullet, /linked\s+worktree/i);
});

test("both Node guides read the recovery command from the error receipt", () => {
  for (const file of ["docs/node-api.md", "website/content/guides/node-api.md"]) {
    assert.match(read(file), /\berror\.receipt\.nextCommand\b/, file);
  }
});

test("both troubleshooting guides show an explicit add with state on the destination volume", () => {
  for (const file of ["docs/troubleshooting.md", "website/content/guides/troubleshooting.md"]) {
    assert.match(read(file), /\briftri worktree add [^\n`]*--state-dir \S+/, file);
  }
});

test("compaction guidance covers entries a clean Git status can hide", () => {
  const compact = read("docs/cli.md").split("### `riftri worktree compact [OPTIONS] <PATH>`")[1]
    .split("\n### ")[0];
  assert.match(compact, /ignored\s+files/i);
  assert.match(compact, /empty\s+directories/i);

  const advice = read("docs/build-caches.md").split("\n- ")
    .find((bullet) => bullet.includes("riftri worktree compact"));
  assert.match(advice, /`git status --ignored`/);
});

test("current product copy describes capabilities without blanket maturity labels", () => {
  // Historical changelog entries keep the wording used by those releases.
  for (const file of [
    "README.md", "SUPPORT.md", "SECURITY.md", "package.json",
    "docs/safety.md", "docs/backing-out.md", "docs/global-activation.md",
    "docs/linux-reflink.md", "docs/windows-refs.md",
    "website/public/index.md", "website/content/introduction.md",
    "website/content/guides/safety.md", "website/content/guides/backing-out.md",
    "website/content/guides/windows-refs.md",
    "website/src/components/faq.tsx", "website/src/components/materialization-track.tsx",
  ]) {
    assert.doesNotMatch(read(file), /\bexperimental\b|pre-release software|production-ready/i, file);
  }
  assert.equal(JSON.parse(read("package.json")).description,
    "Native copy-on-write Git worktrees for parallel development");
});

test("capability wording retains backup guidance and security boundaries", () => {
  for (const file of ["README.md", "docs/safety.md", "website/public/index.md", "website/content/guides/safety.md"]) {
    assert.match(read(file).replace(/^> ?/gm, "").replace(/\s+/g, " "), /Keep important work committed or backed up/i, file);
  }
  assert.match(read("SECURITY.md"), /not a security sandbox/);
  assert.match(read("SECURITY.md"), /latest tagged release and `main` receive security fixes/);
  assert.match(read("SUPPORT.md"), /unsupported filesystems stop before mutation/);
  assert.match(read("docs/windows-refs.md"), /NTFS is not an optimized backend/);
  assert.match(read("README.md"), /mount-capable namespace or a one-time\nhelper/);
});

test("checkout refusal lists name only non-cone sparse checkout", () => {
  // Cone-mode sparse worktrees ship through `--sparse-dir` and inheritance;
  // only non-cone sparse is refused outright. docs/decisions.md keeps D016's
  // original wording as history.
  const prose = (file) => read(file).replace(/^> ?/gm, "")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1").replace(/\s+/g, " ");
  for (const file of [
    "README.md", "website/public/index.md", "docs/safety.md",
    "website/content/guides/safety.md", "docs/agent-integration.md",
    "docs/comparison.md", "docs/custom-harness.md", "docs/windows-refs.md",
    "docs/backend-guarantees.md",
  ]) {
    const text = prose(file);
    assert.doesNotMatch(text, /(?<!non-cone )\bsparse[- ]checkout(?: profile)?, (?:and )?submodules/i, file);
    assert.doesNotMatch(text, /a repository's own sparse-checkout profile/i, file);
    assert.match(read(file), /\]\([^)]*sparse-checkout\.md\)|--sparse-dir/, file);
  }
  for (const file of ["README.md", "website/public/index.md"]) {
    assert.match(prose(file), /--sparse-dir.{0,120} inherited from a supported, nonempty cone/, file);
  }
  // Conditional includes holding only allowlisted settings are supported.
  assert.doesNotMatch(prose("docs/custom-harness.md"), /conditional config includes —/);
  assert.match(read("docs/custom-harness.md"),
    /\(troubleshooting\.md#conditional-git-configuration-is-rejected\)/);
});

test("the checkout hook refusal names hook.<name>.event and keeps hook scripts running", () => {
  // Riftri runs an ordinary post-checkout script itself; only a
  // hook.<name>.event registration for these events blocks an optimized add.
  // The entry shipped in 0.7.2, so read that release's section rather than
  // Unreleased, which every release empties.
  const released = read("CHANGELOG.md").split(/\n## /).find((section) => section.startsWith("[0.7.2] "));
  assert.ok(released, "missing 0.7.2 section");
  const architecture = read("docs/architecture.md");
  for (const [file, text] of [["CHANGELOG.md", released], ["docs/architecture.md", architecture]]) {
    const flat = text.replace(/\s+/g, " ");
    assert.doesNotMatch(flat, /refuses? configured (`post-checkout`|hooks)/, file);
    assert.match(flat, /refuses? a `hook\.<name>\.event` (setting|registration)/, file);
  }
  assert.match(released.replace(/\s+/g, " "), /`post-checkout` script .* still runs after the add/);
});
