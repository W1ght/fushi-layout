import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  ALLOWED_AUTHORS,
  MERGE_APPROVAL_LABEL,
  mergeNotPermittedReason,
  parseAllowlistFromSource,
} from './gate_policy.mjs';
import {
  allUnitsGreen,
  clipDescription,
  extractDigest,
  findGreenUnit,
  GATE_CONTEXT,
  GateStatusBook,
  hasGateSuccess,
  parseStatusRecords,
  parseUnitContext,
  PR_UNITS,
  STATUS_DESCRIPTION_MAX,
  statusMismatches,
  unitContext,
  unitDescription,
  unitDigest,
} from './unit_status.mjs';

const TREE_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa';
const TREE_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb';
const SHA_A = '1111111111111111111111111111111111111111';

test('unitDigest 对同一 (unit, treeSha) 确定性一致，不同 unit 或 tree 必不同', () => {
  const d1 = unitDigest('rust', TREE_A);
  const d2 = unitDigest('rust', TREE_A);
  const d3 = unitDigest('reference', TREE_A);
  const d4 = unitDigest('rust', TREE_B);
  assert.equal(d1, d2);
  assert.match(d1, /^[0-9a-f]{16}$/);
  assert.notEqual(d1, d3);
  assert.notEqual(d1, d4);
  assert.throws(() => unitDigest('unknown-unit', TREE_A));
  assert.throws(() => unitDigest('rust', 'short'));
});

test('unitDescription 保证超长 detail 也不会截断 digest 字段且总长 <= 140', () => {
  const d = unitDigest('rust', TREE_A);
  const longDetail = '这是一个非常非常长的描述'.repeat(30);
  const desc = unitDescription({ digest: d, by: 'local', detail: longDetail });
  assert.ok(desc.length <= STATUS_DESCRIPTION_MAX, `实际长度 ${desc.length}`);
  assert.equal(extractDigest(desc), d);
  assert.ok(desc.startsWith('local: '));
});

test('unitContext 与 parseUnitContext 互逆', () => {
  for (const u of PR_UNITS) {
    assert.equal(parseUnitContext(unitContext(u)), u);
  }
  assert.equal(parseUnitContext('fl-unit/not-a-unit'), null);
  assert.equal(parseUnitContext('gate'), null);
});

test('findGreenUnit 与 allUnitsGreen 严格校验 digest 与 state=success', () => {
  const statuses = PR_UNITS.map((u, idx) => ({
    id: idx + 1,
    context: unitContext(u),
    state: 'success',
    description: unitDescription({
      digest: unitDigest(u, TREE_A),
      by: idx % 2 === 0 ? 'hosted' : 'local',
      detail: `${u} ok`,
    }),
  }));

  // 托管与本机混拼全绿：对 TREE_A 通过，对 TREE_B 全部失效
  const okA = allUnitsGreen(statuses, TREE_A);
  assert.equal(okA.ok, true);
  assert.deepEqual(okA.missing, []);
  const badB = allUnitsGreen(statuses, TREE_B);
  assert.equal(badB.ok, false);
  assert.equal(badB.missing.length, PR_UNITS.length);

  // failure / pending 不算通过
  const onlyFail = [
    {
      id: 99,
      context: unitContext('rust'),
      state: 'failure',
      description: unitDescription({ digest: unitDigest('rust', TREE_A), by: 'local' }),
    },
  ];
  assert.equal(findGreenUnit(onlyFail, { unit: 'rust', treeSha: TREE_A }), null);

  // coveredBy 仅在显式指定时生效
  const onlyRef = [statuses.find((s) => s.context === unitContext('reference'))];
  assert.equal(findGreenUnit(onlyRef, { unit: 'reference-tests', treeSha: TREE_A }), null);
  assert.ok(findGreenUnit(onlyRef, { unit: 'reference-tests', treeSha: TREE_A, coveredBy: ['reference'] }));
});

test('parseStatusRecords 对非法结构失败关闭', () => {
  assert.throws(() => parseStatusRecords('not-an-array'));
  assert.throws(() => parseStatusRecords([{ id: '1', context: 'gate', state: 'success' }]));
  assert.throws(() => parseStatusRecords([{ id: 1, context: 'gate', state: 'success', description: 123 }]));
  const ok = parseStatusRecords([{ id: 1, context: GATE_CONTEXT, state: 'success', description: null }]);
  assert.equal(hasGateSuccess(ok), true);
});

test('GateStatusBook 失败重试并在 reconcile 时补写与 GitHub 不一致的状态', async () => {
  let posts = 0;
  /** @type {Record<string, string>} */
  let remote = {};
  const logs = [];
  const book = new GateStatusBook({
    token: 'tok',
    repo: 'hajisensai/fushi-layout',
    sha: SHA_A,
    attempts: 3,
    delayMs: () => 0,
    log: (l) => logs.push(l),
    apiFn: async (_tok, _method, _path, body) => {
      posts++;
      // 第一次 POST 模拟 502，第二次成功
      if (posts === 1) return { status: 502, data: { message: 'bad gateway' }, headers: new Headers() };
      remote[body.context] = body.state;
      return { status: 201, data: body, headers: new Headers() };
    },
    fetchCombinedFn: async () => ({ ...remote }),
  });

  const wrote = await book.write('fl-unit/rust', 'success', 'local: ok');
  assert.equal(wrote, true);
  assert.equal(posts, 2);

  // 模拟远端丢了状态（比如并发延迟），reconcile 应自动补写一次后对齐
  remote = {};
  const mismatches = await book.reconcile();
  assert.deepEqual(mismatches, []);
  assert.equal(remote['fl-unit/rust'], 'success');
  assert.equal(posts, 3);
  assert.deepEqual(statusMismatches({ a: 'success', b: 'pending' }, { a: 'success' }), ['b']);
});

test('gate_policy：白名单解析与合并许可规则', () => {
  assert.deepEqual(ALLOWED_AUTHORS, ['hajisensai', 'W1ght']);
  assert.deepEqual(
    parseAllowlistFromSource("export const ALLOWED_AUTHORS = Object.freeze(['hajisensai', 'W1ght']);"),
    ['hajisensai', 'W1ght'],
  );
  assert.equal(parseAllowlistFromSource('export const OTHER = [];'), null);
  assert.equal(parseAllowlistFromSource("export const ALLOWED_AUTHORS = Object.freeze(['bad user']);"), null);

  // 大小写不敏感放行白名单作者
  assert.equal(mergeNotPermittedReason({ author: 'w1ght', labels: [], allowlist: ALLOWED_AUTHORS }), null);
  // 外部作者无标签拒绝、带 merge-approved 放行
  assert.ok(mergeNotPermittedReason({ author: 'samutw', labels: [], allowlist: ALLOWED_AUTHORS }));
  assert.equal(
    mergeNotPermittedReason({ author: 'samutw', labels: [MERGE_APPROVAL_LABEL], allowlist: ALLOWED_AUTHORS }),
    null,
  );
  // dependabot 即便带标签或出现在名单中也永不放行
  assert.ok(
    mergeNotPermittedReason({
      author: 'dependabot[bot]',
      labels: [MERGE_APPROVAL_LABEL],
      allowlist: ['dependabot[bot]'],
    }),
  );
  assert.ok(clipDescription('a'.repeat(200)).length === STATUS_DESCRIPTION_MAX);
});
