const assert = require("node:assert/strict");
const { test } = require("node:test");
const { populatedFixture, assertTypes } = require("./helpers/client-contract.js");

// Empty arrays type as never[] and accept any element type, so these reports
// must hold a real worktree and diagnostic issue for the d.ts check to bite.
test("populated list, history and status reports match their declared types", async (t) => {
  const { directory, client, added } = await populatedFixture(t);
  const single = await client.worktree.list();
  const all = await client.worktree.list({ allStates: true });
  const history = await client.history();
  const status = await client.status();
  const views = added ? 1 : 0;
  for (const report of [single, all, history]) {
    assert.equal(report.worktrees.length, views);
    assert.ok(report.diagnostic_issues.length >= 1);
  }
  assert.ok(status.diagnostic_issues.length >= 1);
  assertTypes(directory, `
    const single: WorktreeInventory = ${JSON.stringify(single)};
    const all: AllStatesWorktreeInventory = ${JSON.stringify(all)};
    const history: HistoryReport = ${JSON.stringify(history)};
    const status: StatusReport = ${JSON.stringify(status)};
  `, ["WorktreeInventory", "AllStatesWorktreeInventory", "HistoryReport"]);
});
