// BEFORE AFTER NEW_OUTPUT_DIR [FILES=5000] [BASES=10]. Paired `worktree list`
// timings beside retained immutable bases that the list does not print.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { performance } from 'node:perf_hooks';
const [before, after, output, filesArg = '5000', basesArg = '10'] = process.argv.slice(2);
assert.ok(before && after && output, 'usage: list-bases.mjs BEFORE AFTER NEW_OUTPUT_DIR [FILES] [BASES]');
const files = Number(filesArg), bases = Number(basesArg);
assert.ok(Number.isInteger(files) && files > 0 && Number.isInteger(bases) && bases > 0);
const binaries = { before: path.resolve(before), after: path.resolve(after) };
fs.mkdirSync(path.resolve(output));
const root = fs.realpathSync(path.resolve(output));
const repository = path.join(root, 'repository'), state = path.join(root, 'state'), live = path.join(root, 'live');
const env = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' };
for (const key of ['GIT_DIR', 'GIT_WORK_TREE', 'GIT_COMMON_DIR', 'GIT_INDEX_FILE', 'GIT_CONFIG_PARAMETERS', 'GIT_CONFIG_COUNT', 'GIT_CONFIG', 'GIT_TRACE2_EVENT', 'RIFTRI_SHIM_ACTIVE', 'RIFTRI_REAL_GIT']) delete env[key];
function run(cmd, args, cwd) {
  const r = spawnSync(cmd, args, { cwd, env, encoding: 'utf8', timeout: 600000, maxBuffer: 50e6 });
  assert.equal(r.status, 0, `${r.error ?? ''}\n${r.stderr}\nFixture retained at ${root}`);
  return r.stdout;
}
const median = values => { const s = [...values].sort((a, b) => a - b), m = s.length >> 1; return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2; };

fs.mkdirSync(repository);
run('git', ['init', '--quiet'], repository);
for (const [key, value] of [['user.name', 'Benchmark'], ['user.email', 'test@example.invalid'], ['core.autocrlf', 'false'], ['commit.gpgSign', 'false']]) run('git', ['config', key, value], repository);
for (let index = 0; index < files; index++) {
  const directory = path.join(repository, `d${index % 50}`);
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, `f${index}.txt`), `file ${index}\n`.repeat(16));
}
const commits = [];
for (let commit = 0; commit < bases; commit++) {
  // Each commit is a distinct tree, so each add makes its own base.
  fs.writeFileSync(path.join(repository, 'revision'), `${commit}\n`);
  run('git', ['add', '--all'], repository); run('git', ['commit', '--quiet', '-m', `fixture ${commit}`], repository);
  commits.push(run('git', ['rev-parse', 'HEAD'], repository).trim());
}
for (const [index, commit] of commits.entries()) {
  const view = path.join(root, `retained-${index}`);
  run(binaries.before, ['worktree', 'add', '--detach', view, commit, '--state-dir', state, '--no-progress'], repository);
  run(binaries.before, ['worktree', 'remove', view, '--state-dir', state, '--no-progress'], repository);
}
run(binaries.before, ['worktree', 'add', '--detach', live, commits.at(-1), '--state-dir', state, '--no-progress'], repository);
assert.equal(run('git', ['status', '--porcelain=v1', '-z'], live), '');
const status = JSON.parse(run(binaries.after, ['status', '--json', '--state-dir', state], repository));
assert.equal(status.operations.active_views, 1); assert.equal(status.bases.length, bases);

const result = { binaries, files, bases, cases: [], medians: {}, complete: false };
const save = () => fs.writeFileSync(path.join(root, 'results.json'), JSON.stringify(result, null, 2));
let expected;
for (let round = 0; round < 6; round++) {
  for (const version of round % 2 ? ['after', 'before'] : ['before', 'after']) {
    const start = performance.now();
    const report = run(binaries[version], ['worktree', 'list', '--json', '--state-dir', state], repository);
    const milliseconds = performance.now() - start;
    expected ??= report; assert.equal(report, expected, 'list reports must be byte-identical');
    const parsed = JSON.parse(report);
    assert.equal(parsed.worktrees.length, 1); assert.equal(parsed.diagnostic_issues.length, 0);
    assert.equal(parsed.worktrees[0].path, live);
    result.cases.push({ round, version, milliseconds }); save();
    console.log(`${round} ${version}: ${milliseconds.toFixed(2)} ms`);
  }
}
for (const version of ['before', 'after']) result.medians[version] = median(result.cases.filter(c => c.version === version).map(c => c.milliseconds));
console.log(`median before ${result.medians.before.toFixed(2)} ms; after ${result.medians.after.toFixed(2)} ms`);

run(binaries.after, ['worktree', 'remove', live, '--state-dir', state, '--no-progress'], repository);
run(binaries.after, ['gc', '--apply', '--state-dir', state, '--no-progress'], repository);
run(binaries.after, ['repair', '--state-dir', state, '--no-progress'], repository);
const final = JSON.parse(run(binaries.after, ['status', '--json', '--state-dir', state], repository));
assert.equal(final.operations.active_views, 0); assert.equal(final.bases.length, 0); assert.equal(final.diagnostic_issues.length, 0);
result.complete = true; save();
console.log(`Verified byte-identical lists and cleanup: ${root}`);
