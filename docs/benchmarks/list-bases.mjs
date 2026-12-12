// BEFORE AFTER NEW_OUTPUT_DIR [TRACKED_FILES=5000] [RETAINED_BASES=10]. Unix/native COW.
// Each commit gets an add and a remove, which retains one immutable base per
// commit until `gc`; one live view stays. `worktree list` prints only the view.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { performance } from 'node:perf_hooks';

const [beforeArg, afterArg, outputArg, filesArg = '5000', basesArg = '10'] = process.argv.slice(2);
assert.ok(beforeArg && afterArg && outputArg);
const [files, retained] = [filesArg, basesArg].map(Number);
assert.ok(Number.isInteger(files) && files > 0 && files <= 100000);
assert.ok(Number.isInteger(retained) && retained > 0 && retained <= 100);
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
for (const [key, value] of [['user.name', 'List Benchmark'], ['user.email', 'test@example.invalid'], ['core.autocrlf', 'false'], ['commit.gpgSign', 'false']]) run('git', ['config', key, value]);
for (let index = 0; index < files; index++) {
  const directory = path.join(repository, 'tracked', `${index % 100}`);
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, `${index}`), `${index}\n`);
}
const riftri = (version, args) => run(binaries[version], [...args, '--state-dir', state, '--no-progress']);
for (let commit = 0; commit < retained; commit++) {
  fs.writeFileSync(path.join(repository, 'commit'), `${commit}\n`);
  run('git', ['add', '--all']); run('git', ['commit', '--quiet', '-m', `fixture ${commit}`]);
  const view = path.join(root, `retired-${commit}`);
  riftri('before', ['worktree', 'add', '--detach', view, 'HEAD']);
  riftri('before', ['worktree', 'remove', view]);
}
const live = path.join(root, 'live');
riftri('before', ['worktree', 'add', '--detach', live, 'HEAD']);
assert.equal(run('git', ['status', '--porcelain=v1', '-z'], live), '');
const status = JSON.parse(riftri('after', ['status', '--json']));
assert.equal(status.operations.active_views, 1);
// The live view shares the last commit's base, so every base is retained or in use.
assert.equal(status.bases.length, retained);
const result = { binaries, files, retained, cpus: os.availableParallelism(), cases: [], complete: false };
const save = () => fs.writeFileSync(path.join(root, 'results.json'), JSON.stringify(result, null, 2));
save();
let expected;
for (let round = 0; round < 6; round++) {
  for (const version of round % 2 ? ['after', 'before'] : ['before', 'after']) {
    const start = performance.now();
    const stdout = riftri(version, ['worktree', 'list', '--json']);
    const milliseconds = performance.now() - start;
    expected ??= stdout;
    assert.equal(stdout, expected, 'Reports must be byte-identical');
    const report = JSON.parse(stdout);
    assert.equal(report.worktrees.length, 1); assert.equal(report.diagnostic_issues.length, 0);
    assert.equal(report.worktrees[0].path, live);
    result.cases.push({ round, version, milliseconds }); save();
    console.log(`${round} ${version}: ${milliseconds.toFixed(2)} ms`);
  }
}
const median = version => {
  const samples = result.cases.filter(c => c.version === version).map(c => c.milliseconds).sort((a, b) => a - b);
  const middle = samples.length >> 1;
  return samples.length % 2 ? samples[middle] : (samples[middle - 1] + samples[middle]) / 2;
};
result.medians = { before: median('before'), after: median('after') };
riftri('after', ['worktree', 'remove', live]);
riftri('after', ['gc', '--apply']);
riftri('after', ['repair']);
const final = JSON.parse(riftri('after', ['status', '--json']));
assert.equal(final.operations.active_views, 0); assert.equal(final.bases.length, 0); assert.equal(final.diagnostic_issues.length, 0);
result.complete = true; save();
console.log(`Medians: before ${result.medians.before.toFixed(2)} ms, after ${result.medians.after.toFixed(2)} ms`);
console.log(`Verified byte-identical lists and cleanup: ${root}`);
