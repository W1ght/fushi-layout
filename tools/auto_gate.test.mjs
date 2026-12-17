import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  autoGatePlan,
  autoGateSkipReason,
  isConclusiveExitCode,
  launchLocalGate,
  loadAutoGateConfig,
  parsePullRequest,
} from './auto_gate.mjs';
import { ALLOWED_AUTHORS, MERGE_APPROVAL_LABEL } from './gate_policy.mjs';

const REPO = 'hajisensai/fushi-layout';
const SHA1 = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const SHA2 = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const SHA3 = 'cccccccccccccccccccccccccccccccccccccccc';

function sameRepoPr(overrides = {}) {
  return {
    number: 100,
    sha: SHA1,
    headRef: 'feat/demo',
    baseRef: 'main',
    author: 'hajisensai',
    labels: [],
    draft: false,
    fork: false,
    gateGreen: false,
    ...overrides,
  };
}

// =========================================================================
// 四层 fork 安全守卫测试（对照 Fushi sched_auto_gate_fork_guard_test.dart）
// =========================================================================

test('fork 守卫第 1 层（解析层）：任何缺失或非严格同仓标识均失败关闭为 fork', () => {
  // gh pr list 格式：仅 isCrossRepository === false 为同仓
  for (const badVal of [true, undefined, null, 'false', 0, {}]) {
    const p = parsePullRequest(
      {
        number: 1,
        headRefOid: SHA1,
        headRefName: 'integ/all',
        baseRefName: 'main',
        author: { login: 'hajisensai' },
        labels: [{ name: MERGE_APPROVAL_LABEL }],
        isDraft: false,
        isCrossRepository: badVal,
      },
      { repo: REPO },
    );
    assert.equal(p?.fork, true, `isCrossRepository=${JSON.stringify(badVal)} 必须判为 fork`);
  }
  const okGh = parsePullRequest(
    {
      number: 2,
      headRefOid: SHA1,
      headRefName: 'feat/a',
      baseRefName: 'main',
      author: { login: 'W1ght' },
      labels: [],
      isDraft: false,
      isCrossRepository: false,
    },
    { repo: REPO },
  );
  assert.equal(okGh?.fork, false);
  assert.equal(okGh?.draft, false);

  // REST API 格式：必须同 repo id + full_name 精确匹配 + fork === false
  const deletedFork = parsePullRequest(
    {
      number: 3,
      draft: false,
      user: { login: 'hajisensai' },
      labels: [{ name: MERGE_APPROVAL_LABEL }],
      head: { sha: SHA1, ref: 'integ/x', repo: null },
      base: { ref: 'main', repo: { id: 10, full_name: REPO, fork: false } },
    },
    { repo: REPO },
  );
  assert.equal(deletedFork?.fork, true);

  const crossFork = parsePullRequest(
    {
      number: 4,
      draft: false,
      user: { login: 'W1ght' },
      labels: [{ name: MERGE_APPROVAL_LABEL }],
      head: { sha: SHA1, ref: 'integ/x', repo: { id: 99, full_name: 'W1ght/fushi-layout', fork: true } },
      base: { ref: 'main', repo: { id: 10, full_name: REPO, fork: false } },
    },
    { repo: REPO },
  );
  assert.equal(crossFork?.fork, true);

  const sameRest = parsePullRequest(
    {
      number: 5,
      draft: false,
      user: { login: 'hajisensai' },
      labels: [],
      head: { sha: SHA1, ref: 'codex/a', repo: { id: 10, full_name: REPO, fork: false } },
      base: { ref: 'main', repo: { id: 10, full_name: REPO, fork: false } },
    },
    { repo: REPO },
  );
  assert.equal(sameRest?.fork, false);
});

test('fork 守卫第 2/3/4 层：任何作者、标签、分支名组合都无法绕过 fork 拒绝', () => {
  const authors = ['hajisensai', 'W1ght', 'samutw', 'dependabot[bot]'];
  const labelSets = [[], [MERGE_APPROVAL_LABEL]];
  const branches = ['integ/1', 'main', 'fix/a'];
  const drafts = [false, true];
  const greens = [false, true];

  let cases = 0;
  for (const author of authors) {
    for (const labels of labelSets) {
      for (const headRef of branches) {
        for (const draft of drafts) {
          for (const gateGreen of greens) {
            cases++;
            const pr = sameRepoPr({ number: cases, fork: true, author, labels, headRef, draft, gateGreen });
            // 第 2 层
            const skip = autoGateSkipReason(pr, { base: 'main', allowlist: ALLOWED_AUTHORS });
            assert.ok(skip && skip.includes('fork'), `第 2 层未拦住 fork 组合 #${cases}`);
            // 第 3 层
            const plan = autoGatePlan({
              prs: [pr],
              active: [],
              base: 'main',
              allowlist: ALLOWED_AUTHORS,
              maxRunning: 2,
              enabled: true,
              isSettled: () => null,
            });
            assert.equal(plan.start.length, 0, `第 3 层误启动 fork 组合 #${cases}`);
            assert.equal(plan.waiting.length, 0);
            // 第 4 层
            const cfg = loadAutoGateConfig(['--enable'], '/nonexistent/auto-gate.json');
            assert.throws(() => launchLocalGate(pr, cfg, () => assert.fail('绝不应调用 spawn')), /fork/);
          }
        }
      }
    }
  }
  assert.equal(cases, 96);
});

test('autoGatePlan：集成分支优先、去重、新推送取消旧头、关停取消在跑', () => {
  const prNormal = sameRepoPr({ number: 201, sha: SHA1, headRef: 'fix/a', author: 'hajisensai' });
  const prInteg = sameRepoPr({ number: 150, sha: SHA2, headRef: 'integ/dec17', author: 'W1ght' });
  const prDraft = sameRepoPr({ number: 205, sha: SHA3, headRef: 'codex/wip', draft: true });

  const plan = autoGatePlan({
    prs: [prNormal, prInteg, prDraft],
    active: [],
    base: 'main',
    allowlist: ALLOWED_AUTHORS,
    maxRunning: 1,
    enabled: true,
    isSettled: () => null,
  });
  // maxRunning=1：integ 分支优先于编号更大的普通 PR
  assert.deepEqual(
    plan.start.map((p) => p.number),
    [150],
  );
  assert.deepEqual(
    plan.waiting.map((p) => p.number),
    [201],
  );
  assert.ok(plan.skipped[205]?.includes('草稿'));

  // PR #150 推了新提交 SHA3 → 终止旧 SHA2 并启动新 SHA3
  const moved = autoGatePlan({
    prs: [sameRepoPr({ number: 150, sha: SHA3, headRef: 'integ/dec17', author: 'W1ght' })],
    active: [{ number: 150, sha: SHA2, headRef: 'integ/dec17' }],
    base: 'main',
    allowlist: ALLOWED_AUTHORS,
    maxRunning: 1,
    enabled: true,
    isSettled: () => null,
  });
  assert.equal(moved.cancel.length, 1);
  assert.equal(moved.cancel[0].sha, SHA2);
  assert.deepEqual(
    moved.start.map((p) => p.sha),
    [SHA3],
  );

  // 开关关闭 → 终止所有运行中任务，不再启动
  const disabled = autoGatePlan({
    prs: [prInteg],
    active: [{ number: 150, sha: SHA2, headRef: 'integ/dec17' }],
    base: 'main',
    allowlist: ALLOWED_AUTHORS,
    maxRunning: 1,
    enabled: false,
    isSettled: () => null,
  });
  assert.equal(disabled.cancel.length, 1);
  assert.equal(disabled.start.length, 0);

  // 退出码结案判断：0/1/77 结案，70/75 不结案
  assert.equal(isConclusiveExitCode(0), true);
  assert.equal(isConclusiveExitCode(1), true);
  assert.equal(isConclusiveExitCode(77), true);
  assert.equal(isConclusiveExitCode(70), false);
  assert.equal(isConclusiveExitCode(75), false);
});
