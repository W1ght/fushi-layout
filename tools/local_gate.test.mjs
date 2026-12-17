import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import {
  parseChromePinFromAction,
  parseLocalGateArgs,
  parseReferenceHostPinFromAction,
  planLocalUnits,
  shouldCancelHostedRuns,
} from './local_gate.mjs';
import {
  acquireGateRunLock,
  gateCodeHash,
  isGateLockHeld,
  readGateConclusion,
  writeGateRecord,
} from './local_gate_lock.mjs';
import { PR_UNITS, unitContext, unitDescription, unitDigest } from './unit_status.mjs';

const TREE = 'cccccccccccccccccccccccccccccccccccccccc';
const SHA = '2222222222222222222222222222222222222222';

test('parseLocalGateArgs 参数校验与默认值', () => {
  const p = parseLocalGateArgs(['--pr=220', '--only=rust,windows-painter', '--jobs=4', '--dry-run']);
  assert.equal(p.pr, 220);
  assert.equal(p.ref, null);
  assert.deepEqual(p.units, ['rust', 'windows-painter']);
  assert.equal(p.onlyUsed, true);
  assert.equal(p.jobs, 4);
  assert.equal(p.dryRun, true);

  assert.throws(() => parseLocalGateArgs([]));
  assert.throws(() => parseLocalGateArgs(['--pr=1', '--ref=HEAD']));
  assert.throws(() => parseLocalGateArgs(['--pr=0']));
  assert.throws(() => parseLocalGateArgs(['--pr=1', '--only=nope']));
  assert.throws(() => parseLocalGateArgs(['--pr=1', '--jobs=0']));
});

test('planLocalUnits：跳过已绿单元、Windows/Linux 分车道、托管 in_progress 排最后', () => {
  const statuses = [
    {
      id: 1,
      context: unitContext('reference-tests'),
      state: 'success',
      description: unitDescription({ digest: unitDigest('reference-tests', TREE), by: 'hosted' }),
    },
    // 错误 tree 的绿记录不能触发跳过
    {
      id: 2,
      context: unitContext('rust'),
      state: 'success',
      description: unitDescription({
        digest: unitDigest('rust', 'dddddddddddddddddddddddddddddddddddddddd'),
        by: 'hosted',
      }),
    },
  ];
  const hostedJobs = [
    { name: 'rust', status: 'in_progress' },
    { name: 'engine-extract (0)', status: 'in_progress' },
    { name: 'script-engine-bench', status: 'queued' },
    { name: 'windows-painter', status: 'queued' },
  ];

  const plan = planLocalUnits({ requestedUnits: PR_UNITS, statuses, hostedJobs, treeSha: TREE });
  assert.deepEqual(Object.keys(plan.skip), ['reference-tests']);
  assert.deepEqual(plan.winLane, ['windows-painter']);
  // 未开始（queued）的 script-engine-bench、reference-extract/* 排在前面，正在跑的 reference 与 rust 放到末尾
  assert.deepEqual(plan.linuxLane, [
    'script-engine-bench',
    'reference-extract/vertical-dark',
    'reference-extract/horizontal-wpt',
    'reference',
    'rust',
  ]);
  assert.deepEqual(plan.inProgressHosted, ['reference', 'rust']);
});

test('shouldCancelHostedRuns 保护旧 ruleset，仅单 gate 或显式参数时取消托管', () => {
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: ['rust', 'reference'], cancelHosted: null }), false);
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: ['gate'], cancelHosted: null }), true);
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: ['gate', 'rust'], cancelHosted: null }), false);
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: ['gate'], cancelHosted: false }), false);
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: ['rust', 'reference'], cancelHosted: true }), true);
  assert.equal(shouldCancelHostedRuns({ rulesetContexts: null, cancelHosted: null }), false);
});

test('action.yml 锁定信息解析', () => {
  const c = parseChromePinFromAction("CHROME_VERSION: '158.0.8127.88'\nCHROME_SHA256: '" + 'a'.repeat(64) + "'");
  assert.equal(c.version, '158.0.8127.88');
  const h = parseReferenceHostPinFromAction("EXPECTED_GLIBC: '2.43'\nREQUIRED_CPU_FLAGS: 'sse4_2 avx2 fma'");
  assert.equal(h.expectedGlibc, '2.43');
  assert.equal(h.requiredCpuFlags, 'sse4_2 avx2 fma');
});

test('acquireGateRunLock 互斥、死锁接管与结论记录（skipped 不算结论）', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-lock-test-'));
  try {
    const locksDir = join(dir, 'locks');
    const recordsDir = join(dir, 'records');

    // 1. 首次拿锁成功，活进程持有时二次竞争被拒绝
    const first = acquireGateRunLock({ locksDir, sha: SHA, pid: 10001, pidAliveFn: (p) => p === 10001 });
    assert.equal(first.acquired, true);
    first.lock.own(join(dir, 'fake-wt-1'));
    assert.equal(isGateLockHeld(locksDir, SHA, (p) => p === 10001), true);

    const second = acquireGateRunLock({ locksDir, sha: SHA, pid: 10002, pidAliveFn: (p) => p === 10001 });
    assert.equal(second.acquired, false);
    assert.equal(second.holder?.pid, 10001);

    // 2. 模拟进程 10001 死亡（不调 release 留下锁与账本）：先在测试里释放 fd 以便 Windows unlink，模拟真进程崩溃
    // 重新写入一份“死进程 999999”残留账本来验证接管逻辑
    first.lock.disown(join(dir, 'fake-wt-1'));
    first.lock.release();

    const dead = acquireGateRunLock({ locksDir, sha: SHA, pid: 999999, pidAliveFn: () => false });
    assert.equal(dead.acquired, true);
    dead.lock.own(join(dir, 'dead-wt'));
    // 保留账本模拟进程异常终止：先记下 own 再仅释放 fd/模拟崩溃不删 ledger
    dead.lock.release();
    // 确认未清理 worktree 的 ledger 仍存在，随后被新进程接管并上报 died.worktrees
    const takeover = acquireGateRunLock({ locksDir, sha: SHA, pid: 20002, pidAliveFn: () => false });
    assert.equal(takeover.acquired, true);
    assert.deepEqual(takeover.lock.died?.worktrees, [join(dir, 'dead-wt')]);
    takeover.lock.release();

    // 3. 结论记录：含 skipped 的不完整运行不能得出 red 结论
    const code = gateCodeHash();
    assert.match(code, /^[0-9a-f]{24}$/);
    const partial = Object.fromEntries(
      PR_UNITS.map((u, i) => [u, { state: i === 0 ? 'skipped' : 'green', source: 'local', seconds: 1 }]),
    );
    writeGateRecord(recordsDir, { sha: SHA, treeSha: TREE, gateCode: code, items: partial });
    assert.equal(readGateConclusion(recordsDir, SHA, { gateCode: code }), null);

    // 4. 补齐全部 7 项后得出 green，换 gateCode 自动失效
    writeGateRecord(recordsDir, {
      sha: SHA,
      treeSha: TREE,
      gateCode: code,
      items: { [PR_UNITS[0]]: { state: 'green', source: 'local', seconds: 2 } },
    });
    assert.equal(readGateConclusion(recordsDir, SHA, { gateCode: code }), 'green');
    assert.equal(readGateConclusion(recordsDir, SHA, { gateCode: 'other-gate-code' }), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});
