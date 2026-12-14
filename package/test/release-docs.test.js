const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const root = path.resolve(__dirname, "../..");
const read = (file) => fs.readFileSync(path.join(root, file), "utf8");

test("release-facing documentation matches current guarantees", () => {
  const readme = read("README.md");
  assert.match(readme, /MIT License/);
  assert.doesNotMatch(readme, /Apache License 2\.0/);
  // npm serves every platform since riftri-win32-arm64 published at 0.5.1;
  // the README must not keep telling Windows ARM64 users to avoid it.
  assert.match(readme, /npm install --global riftri/);
  assert.doesNotMatch(readme, /not yet available through npm/);
  assert.doesNotMatch(readme, /npm launcher is a separate distribution channel/);

  const support = read("SUPPORT.md");
  assert.match(support, /APFS/);
  assert.match(support, /Btrfs/);
  assert.match(support, /OverlayFS/);
  assert.match(support, /ReFS/);
  assert.doesNotMatch(support, /Linux and Windows mutation\s+backends are not implemented/);

  const security = read("SECURITY.md");
  assert.doesNotMatch(security, /Until the first tagged release/);

  const guarantees = read("docs/backend-guarantees.md");
  assert.match(guarantees, /Canonical Git LFS paths/);
  assert.match(guarantees, /Snapshot-guarded forced remove/);
  assert.match(guarantees, /Compact pristine view/);
  assert.doesNotMatch(guarantees, /Riftri has no forced managed removal/);
});

test("Linux support is explicit without hiding OverlayFS requirements or limits", () => {
  const readme = read("README.md");
  assert.match(readme, /\| Linux \| Btrfs \/ reflink-enabled XFS \| Supported \|/);
  assert.match(readme, /\| Linux \| OverlayFS \| Supported[^\n]*mount access or helper/);
  assert.match(readme, /mounted OverlayFS moves\s+and compaction remain unsupported/);

  for (const guide of ["docs/linux-overlayfs.md", "website/content/guides/linux-overlayfs.md"]) {
    const text = read(guide);
    assert.match(text, /Riftri supports OverlayFS on Linux/, guide);
    assert.match(text, /mount namespace/, `${guide} must retain the mount requirement`);
    assert.match(text, /riftri overlayfs install-helper/, `${guide} must retain explicit helper setup`);
    assert.match(text, /[Mm]ounted moves\s+and compaction (?:remain |are )unsupported/, guide);
  }
  for (const doc of [
    "README.md", "SUPPORT.md", "docs/linux-reflink.md", "docs/linux-overlayfs.md",
    "website/content/guides/linux-reflink.md", "website/content/guides/linux-overlayfs.md",
    "website/content/guides/filesystem-compatibility.md", "website/public/index.md",
  ]) {
    assert.doesNotMatch(read(doc), /experimental|pre-release software/i, `${doc} has stale support wording`);
  }
});

test("public docs do not call sparse checkout unsupported", () => {
  // `riftri worktree add --sparse-dir` ships. README, the agent reference, and
  // troubleshooting all grouped sparse checkout with submodules and custom
  // filters, which told readers a working feature did not exist.
  for (const doc of ["README.md", "website/public/index.md", "docs/troubleshooting.md"]) {
    const text = read(doc);
    assert.match(text, /--sparse-dir/, `${doc} must point at the supported interface`);
    // The unsupported half is the repository's own profile, not the feature.
    assert.doesNotMatch(
      text,
      /(?:filters, |attributes, )sparse checkout(?:,| and)/,
      `${doc} still lists sparse checkout as an unsupported checkout feature`,
    );
  }
  assert.doesNotMatch(
    read("docs/troubleshooting.md"),
    /not yet supported and fail closed/,
    "troubleshooting still says sparse checkout is unsupported",
  );
});

test("install and Node API guides state the npm package's minimum Node.js version", () => {
  const { engines } = JSON.parse(read("package.json"));
  const requirement = `Node.js ${engines.node.replace(/^>=/, "")} or newer`;
  for (const guide of [
    "docs/install.md",
    "docs/node-api.md",
    "website/content/guides/installation.md",
    "website/content/guides/node-api.md",
  ]) {
    const text = read(guide).replace(/\s+/g, " ");
    assert.ok(text.includes(requirement), `${guide} must state "${requirement}"`);
  }
});

test("both Node API guides describe npm availability the same way", () => {
  // The rendered page and the canonical Markdown are separate files, so they
  // drifted: riftri.dev/docs/node-api still told readers npm was blocked long
  // after 0.3.5 published. Guard both, not just the one that got edited.
  for (const guide of ["docs/node-api.md", "website/content/guides/node-api.md"]) {
    const text = read(guide);
    assert.match(text, /npm install riftri/, `${guide} must show the install command`);
    assert.doesNotMatch(text, /native package is not (yet )?on npm/, `${guide} is stale`);

    assert.doesNotMatch(text, /blocked pending registry review/, `${guide} is stale`);
    assert.doesNotMatch(text, /does not work yet/, `${guide} is stale`);
    // client.js requires ./platform.js, so "copy this one file" never worked.
    assert.doesNotMatch(
      text,
      /copy\s+`?package\/lib\/client\.js`?\s+into your project/,
      `${guide} recommends an incomplete copy-only fallback`,
    );
  }
});
