import { test } from 'node:test';
import assert from 'node:assert/strict';
import { summarize, prNumber, forkBranch } from './ci_offload.mjs';

const job = (name, status, conclusion = null) => ({ name, status, conclusion });

test('两个跨平台 job 都成功才算通过', () => {
  const run = { status: 'completed', conclusion: 'success' };
  assert.equal(summarize(run, [job('determinism-compare', 'completed', 'success'), job('webkit-host', 'completed', 'success')]).state, 'success');
  assert.equal(summarize(run, [job('determinism-compare', 'completed', 'success'), job('webkit-host', 'completed', 'failure')]).state, 'failure');
  // 在 fork 上被跳过也不算通过：fork 必须真的跑过。
  assert.equal(summarize(run, [job('determinism-compare', 'completed', 'skipped'), job('webkit-host', 'completed', 'success')]).state, 'failure');
  // 运行结束但缺 job（改名 / workflow 坏了）判失败。
  assert.equal(summarize(run, [job('webkit-host', 'completed', 'success')]).state, 'failure');
});

test('还没有运行或还在跑时是 pending', () => {
  assert.equal(summarize(null, []).state, 'pending');
  const run = { status: 'in_progress', conclusion: null };
  const s = summarize(run, [job('determinism-compare', 'queued'), job('webkit-host', 'completed', 'success')]);
  assert.equal(s.state, 'pending');
  assert.deepEqual(s.jobs, { 'determinism-compare': 'queued', 'webkit-host': 'success' });
});

test('PR 编号与 fork 分支名', () => {
  assert.equal(forkBranch(prNumber('124')), 'pr-124');
  for (const bad of ['', '0', '-1', '12a', '../x', undefined]) assert.throws(() => prNumber(bad));
});
