// BEFORE AFTER NEW_OUTPUT_DIR [TRACKED_FILES=20000] [VIEWS=1] [ROUNDS=8]. Unix/native COW.
// Unlike accounting-workers.mjs, the files are committed, so the immutable
// base is as large as each view and `status` walks both.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { performance } from 'node:perf_hooks';

const [beforeArg, afterArg, outputArg, filesArg = '20000', viewsArg = '1', roundsArg = '8'] = process.argv.slice(2);
assert.ok(beforeArg && afterArg && outputArg);
const [files, viewCount, rounds] = [filesArg, viewsArg, roundsArg].map(Number);
assert.ok(Number.isInteger(files) && files > 0 && files <= 100000);
assert.ok(Number.isInteger(viewCount) && viewCount > 0 && viewCount <= 8);
assert.ok(Number.isInteger(rounds) && rounds > 0);
const binaries = { before: path.resolve(beforeArg), after: path.resolve(afterArg) };
fs.mkdirSync(path.resolve(outputArg)); // Never reuse an existing fixture.
const root = fs.realpathSync(path.resolve(outputArg));
const repository = path.join(root, 'repository'), state = path.join(root, 'state');
fs.mkdirSync(repository);
const env = { ...process.env, GIT_CONFIG_GLOBAL: '/dev/null', GIT_CONFIG_NOSYSTEM: '1' };
for (const key of ['GIT_CONFIG_COUNT', 'GIT_CONFIG_PARAMETERS', 'GIT_CONFIG', 'GIT_DIR', 'GIT_WORK_TREE', 'GIT_INDEX_FILE', 'GIT_COMMON_DIR', 'RIFTRI_SHIM_ACTIVE', 'RIFTRI_REAL_GIT', 'GIT_TRACE2_EVENT']) delete env[key];
function run(command, args, cwd = repository) {
  const result = spawnSync(command, args, { cwd, env, encoding: 'utf8', timeout: 600000, maxBuffer: 50e6 });
  assert.equal(result.status, 0, `${result.error ?? ''}\n${result.stderr}\nFixture retained at ${root}`);
  return result.stdout;
}
run('git', ['init', '--quiet']);
for (const [key, value] of [['user.name', 'Accounting Benchmark'], ['user.email', 'test@example.invalid'], ['core.autocrlf', 'false'], ['commit.gpgSign', 'false']]) run('git', ['config', key, value]);
for (let index = 0; index < files; index++) {
  const directory = path.join(repository, 'tracked', `${index % 100}`);
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, `${index}`), `${index}\n`);
}
run('git', ['add', '--all']); run('git', ['commit', '--quiet', '-m', 'fixture']);
const riftri = (version, args) => run(binaries[version], [...args, '--state-dir', state, '--no-progress']);
const views = [];
for (let index = 0; index < viewCount; index++) {
  const view = path.join(root, `view-${index}`);
  riftri('before', ['worktree', 'add', '--detach', view, 'HEAD']);
  views.push(view);
}
const result = { binaries, files, viewCount, cpus: os.availableParallelism(), cases: [], complete: false };
const save = () => fs.writeFileSync(path.join(root, 'results.json'), JSON.stringify(result, null, 2));
save();
let expected;
for (let round = 0; round < rounds; round++) {
  for (const version of round % 2 ? ['after', 'before'] : ['before', 'after']) {
    const start = performance.now();
    const report = JSON.parse(riftri(version, ['status', '--json']));
    const milliseconds = performance.now() - start;
    assert.equal(report.operations.active_views, viewCount);
    assert.equal(report.bases.length, 1);
    expected ??= report;
    assert.deepEqual(report, expected, 'Complete accounting and diagnostics must match');
    result.cases.push({ round, version, milliseconds }); save();
    console.log(`${round} ${version}: ${milliseconds.toFixed(2)} ms`);
  }
}
const median = version => {
  const values = result.cases.filter(item => item.version === version).map(item => item.milliseconds).sort((a, b) => a - b);
  const middle = values.length >> 1;
  return values.length % 2 ? values[middle] : (values[middle - 1] + values[middle]) / 2;
};
result.medians = { before: median('before'), after: median('after') };
for (const view of views) {
  assert.equal(run('git', ['status', '--porcelain=v1', '-z'], view), '');
  riftri('after', ['worktree', 'remove', view]);
}
riftri('after', ['gc', '--apply']);
const final = JSON.parse(riftri('after', ['status', '--json']));
assert.equal(final.operations.active_views, 0);
assert.equal(final.bases.length, 0);
result.complete = true; save();
console.log(`medians: before ${result.medians.before.toFixed(2)} ms, after ${result.medians.after.toFixed(2)} ms`);
console.log(`Verified identical reports, clean removal, and empty state: ${root}`);
