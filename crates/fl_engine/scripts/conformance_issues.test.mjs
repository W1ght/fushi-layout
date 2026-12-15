import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { CLOSE_AFTER, github, MAX_WRITES, sync } from './conformance_issues.mjs';
import { buildReport, caseIds, checkBatch, diffCounts, kinds, validate } from './conformance_report.mjs';

const run = { id: '50', sha: 'a'.repeat(40) };
const bot = { login: 'github-actions[bot]' };
const VARIANTS = [
  'w360-h640-dpr2-f16-lhnormal-hor-light-s1',
  'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1',
  'w1920-h1080-dpr1-f14-lh2.0-hor-sepia-s1.25',
];

/** @returns {object} */
function fixture() {
  const report = { variants: [...VARIANTS], pages: caseIds().map((id) => ({ id, results: [{}, {}, {}] })) };
  // 人工登记的跟踪单（conformance_issues.mjs 的 existing）。
  const issues = [112, 15].map((number) => ({ number, body: '原有诊断', state: 'open', user: { login: 'author' } }));
  const comments = [];
  const writes = [];
  const api = {
    async get(path) {
      const item = issues.find((i) => i.number === Number(path.split('/').pop()));
      assert.ok(item, '工单不存在 ' + path);
      return item;
    },
    async list(path) { return path.startsWith('/issues?') ? issues.filter((i) => i.user.login === bot.login) : comments; },
    async write(method, path, payload) {
      writes.push({ method, path, payload });
      const collection = path.includes('/comments') ? comments : issues;
      if (method === 'POST') {
        const number = 200 + collection.length;
        collection.push({ number, id: number, state: 'open', user: bot, ...payload });
      } else {
        const item = collection.find((i) => i.number === Number(path.split('/').pop()));
        assert.ok(item);
        Object.assign(item, payload);
      }
    },
  };
  const own = () => issues.filter((i) => i.user.login === bot.login);
  return { report, issues, own, comments, writes, api };
}

/** 连续若干轮同一结果。 @returns {Promise<void>} */
async function rounds(api, report, n) {
  for (let i = 0; i < n; i++) await sync(api, report, run);
}

test('同类跨页面和组合合并，计数变化更新，连续复测通过才关，复发重开，缺测不关闭', async () => {
  const { report, issues, own, writes, api } = fixture();
  const [page, other] = report.pages.filter((p) => p.id.startsWith('regression/'));
  page.results = [{ box_rect: 1, cluster_rect: 2 }, {}, { cluster_rect: 3 }];
  other.results[2] = { box_rect: 8 };
  await sync(api, report, run);
  assert.equal(own().length, 2);
  const box = own().find((item) => item.title.includes('box_rect'));
  assert.ok(box.body.includes(page.id) && box.body.includes(other.id));
  assert.ok(box.body.includes(report.variants[2]));
  assert.match(box.body, /\| 0 \| 0 \| 8 \|/);
  box.body += '\n人工笔记';
  await sync(api, report, { ...run, id: '51' });
  assert.equal(writes.length, 2, '计数不变、只是运行号变化时不写');
  page.results[0].box_rect++;
  await sync(api, report, run);
  assert.equal(writes.length, 3);
  assert.ok(box.body.endsWith('人工笔记'));
  page.results = [{}, {}, {}];
  other.results[2] = {};
  const saved = box.body;
  box.body = box.body.replaceAll(other.id, 'regression/removed.html');
  await sync(api, report, run);
  assert.match(box.body, /未复测/);
  assert.equal(box.state, 'open');
  box.body = saved;
  await sync(api, report, run);
  assert.equal(box.state, 'open', '第一轮无差异只记数，不关单');
  // cluster_rect 在「未复测」那一轮已经无差异，到这里已连续 2 轮。
  assert.equal(own().find((item) => item.title.includes('cluster_rect')).state, 'closed');
  assert.match(box.body, /连续 1 轮/);
  await rounds(api, report, CLOSE_AFTER - 1);
  assert.ok(own().every((item) => item.state === 'closed' && item.state_reason === 'completed'));
  assert.ok(box.body.endsWith('人工笔记'));
  const closed = writes.length;
  await rounds(api, report, 3);
  assert.equal(writes.length, closed, '已关单且仍无差异时不再写');
  page.results[1] = { box_rect: 1 };
  await sync(api, report, run);
  assert.equal(own().length, 2, '复发时重开原单而不是新建');
  assert.equal(box.state, 'open');
  assert.equal(box.state_reason, 'reopened');
  assert.doesNotMatch(box.body, /连续/);
  assert.equal(own().filter((item) => item.state === 'closed').length, 1);
});

test('偶发差异在关单前复现时计数清零，不产生开关风暴', async () => {
  const { report, issues, own, writes, api } = fixture();
  const page = report.pages.find((p) => p.id.includes('#') || p.id.startsWith('dict/'));
  for (let i = 0; i < 6; i++) {
    page.results[1] = i % 2 ? {} : { box_rect: 3 };
    await sync(api, report, run);
  }
  assert.equal(own().length, 1);
  assert.equal(own()[0].state, 'open', '每次只连续通过 1 轮，始终不关');
  assert.ok(writes.every((w) => !w.payload.state), '期间没有任何开关操作');
});

test('不接管人工正文或 PR，不重开标记为不计划处理的工单', async () => {
  const { report, issues, own, writes, api } = fixture();
  const page = report.pages.find((p) => p.id.startsWith('regression/'));
  page.results[0] = { clusters: 1 };
  await sync(api, report, run);
  const original = own()[0];
  issues.push({ ...original, number: 300, user: { login: 'author' } });
  issues.push({ ...original, number: 301, pull_request: {} });
  original.state = 'closed';
  original.state_reason = 'not_planned';
  await sync(api, report, run);
  page.results[0] = {};
  await rounds(api, report, CLOSE_AFTER + 1);
  assert.equal(writes.length, 1);
});

test('人工跟踪的用例只维护一条机器人评论，不自动关闭人工单', async () => {
  const { report, issues, comments, writes, api } = fixture();
  const page = report.pages.find((p) => p.id === 'smoke/lao/basic.html');
  await sync(api, report, run);
  assert.equal(writes.length, 0);
  page.results[2] = { cluster_rect: 5 };
  await sync(api, report, run);
  assert.equal(writes[0].path, '/issues/112/comments');
  await sync(api, report, run);
  assert.equal(writes.length, 1);
  page.results[2] = {};
  await sync(api, report, run);
  assert.equal(comments.length, 1);
  assert.match(comments[0].body, /所有组合均已通过/);
  assert.equal(issues[0].state, 'open');
  assert.equal(issues[0].body, '原有诊断');
  assert.ok(issues.every((i) => i.number < 200), '人工单覆盖的页面不另建机器人单');
});

test('交互步作为独立行，缺测的交互步保留到复测', async () => {
  const { report, own, api } = fixture();
  report.pages.push({ id: 'dict/mdx/jquery-entry.html#step3', results: [{}, { box_rect: 2, cluster_rect: 1 }, {}] });
  await sync(api, report, run);
  const box = own().find((i) => i.title.includes('box_rect'));
  assert.match(box.body, /\| `dict\/mdx\/jquery-entry\.html#step3` \| 0 \| 2 \| 0 \|/);
  report.pages.pop();
  await sync(api, report, run);
  assert.match(box.body, /`dict\/mdx\/jquery-entry\.html#step3` \| 未复测 \| 未复测 \| 未复测 \|/);
  assert.equal(box.state, 'open');
});

test('拒绝不完整、重复、错配的结果，整轮不写入', async () => {
  for (const corrupt of [
    (r) => r.pages.pop(),
    (r) => r.pages.push(r.pages[0]),
    (r) => { r.variants[1] = r.variants[0]; },
    (r) => { r.variants = []; },
    (r) => r.pages.at(-1).results.pop(),
    (r) => { r.pages.at(-1).results[1] = null; },
    (r) => { r.pages.at(-1).results[1] = { meta: 1 }; },
    (r) => { r.pages.at(-1).results[1] = { tag: 0 }; },
    (r) => r.pages.push({ id: 'smoke/unknown.html', results: [{}, {}, {}] }),
    (r) => r.pages.push({ id: 'smoke/x.html#step1', results: [{}, {}, {}] }),
    (r) => r.pages.push({ id: 'smoke/`x`.html', results: [{}, {}, {}] }),
    (r) => r.pages.push({ id: 'smoke/../x.html', results: [{}, {}, {}] }),
  ]) {
    const { report, writes, api } = fixture();
    report.pages[0].results[0] = { tag: 1 };
    corrupt(report);
    await assert.rejects(sync(api, report, run));
    assert.equal(writes.length, 0);
  }
});

test('最坏情况（所有页面、所有差异类型）的写入数也不超过上限，每单至多一次写入', async () => {
  const { report, issues, own, writes, api } = fixture();
  const all = Object.fromEntries([...kinds.keys()].map((k) => [k, 1]));
  for (const page of report.pages) page.results = [{ ...all }, { ...all }, { ...all }];
  const plan = await sync(api, report, run);
  assert.equal(plan.length, MAX_WRITES);
  assert.equal(writes.length, MAX_WRITES);
  assert.equal(new Set(writes.map((w) => w.path + (w.payload.title ?? ''))).size, MAX_WRITES);
});

test('演练模式只返回计划，不调用写接口', async () => {
  const { report, writes, api } = fixture();
  report.pages.find((p) => p.id.startsWith('regression/')).results[0] = { box_rect: 1, tag: 2 };
  const plan = await sync(api, report, run, { dryRun: true });
  assert.deepEqual(plan.map((a) => a.method + ' ' + a.path), ['POST /issues', 'POST /issues']);
  assert.equal(writes.length, 0);
});

test('L1 差异报告只保留分类和计数，异常和环境错误不能作为普通失败', () => {
  assert.deepEqual(diffCounts('[{"kind":"tag","text":"private"},{"kind":"tag"}]\n2 处不一致\n'), { tag: 2 });
  for (const text of ['', '[]\n0 处不一致', '引擎报错\n退出码 2', '[{"kind":"tag"}]\n2 处不一致',
    '[{"kind":"meta","field":"viewport"}]\n1 处不一致', '[{"kind":"tag"}]']) {
    assert.throws(() => diffCounts(text), undefined, JSON.stringify(text));
  }
  const { report } = fixture();
  validate(report);
  const n = report.pages.filter((p) => !p.id.startsWith('regression/')).length * VARIANTS.length;
  const batch = { total_runs: n, failed_runs: 0, passed_runs: n, failures: [], case_errors: [] };
  checkBatch(report, batch);
  assert.throws(() => checkBatch(report, { ...batch, case_errors: [{}] }));
  assert.throws(() => checkBatch(report, { ...batch, total_runs: n - 1 }));
  assert.throws(() => checkBatch(report, { ...batch, failures: [{ error: 'error' }] }));
});

/** 按 conformance.mjs 的产物布局写一个最小输出目录。 */
function outputDir({ complete = true, failures = [], stale = false, missingDiff = false } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'fl-l1-'));
  const ids = ['smoke/a.html', 'dict/mdx/e.html', 'a.html'];
  const results = [];
  for (const variant of VARIANTS) {
    results.push({ level: 'L1', group: 'smoke', id: ids[0], variant, pass: variant !== VARIANTS[1] });
    results.push({ level: 'L2', group: 'smoke', id: ids[0], variant, pass: false, failedPixels: 9 });
    results.push({ level: 'L1', group: 'dict', id: ids[1], variant, pass: true });
    results.push({ level: 'L1', group: 'interaction', id: ids[1], variant: variant + '-step1', pass: variant !== VARIANTS[2] });
    results.push({ level: 'L1', group: 'regression', id: ids[2], variant, pass: true });
    results.push({ level: 'L3', group: 'wpt', id: 'wpt/x', variant, pass: false, failedPixels: 1 });
  }
  const put = (path, text) => { mkdirSync(dirname(path), { recursive: true }); writeFileSync(path, text); };
  put(join(dir, 'engine-checks.json'), JSON.stringify({ scope: { variants: VARIANTS }, complete, summary: {}, failures, results }));
  put(join(dir, 'engine-batch-report.json'), JSON.stringify({ total_runs: 6, passed_runs: 5, failed_runs: 1,
    failures: [{ case: ids[0], variant: VARIANTS[1] }], case_errors: [] }));
  if (!missingDiff) put(join(dir, 'engine/smoke/a', VARIANTS[1] + '.diff'), '[{"kind":"box_rect"},{"kind":"cluster_rect"}]\n2 处不一致（最大几何偏差 1 px）\n');
  put(join(dir, 'engine/dict/mdx/e', VARIANTS[2] + '-step1.diff'), '[{"kind":"box_rect"}]\n1 处不一致\n');
  if (stale) put(join(dir, 'engine-regression/a', VARIANTS[0] + '.diff'), '[{"kind":"tag"}]\n1 处不一致\n');
  return { dir, expected: ['dict/mdx/e.html', 'regression/a.html', 'smoke/a.html'] };
}

test('从 engine-checks.json 与逐项 .diff 生成摘要，交互步与回归用例各自成行', () => {
  const { dir, expected } = outputDir();
  try {
    const report = buildReport(dir, expected);
    assert.deepEqual(report.variants, VARIANTS);
    assert.deepEqual(report.pages, [
      { id: 'dict/mdx/e.html', results: [{}, {}, {}] },
      { id: 'dict/mdx/e.html#step1', results: [{}, {}, { box_rect: 1 }] },
      { id: 'regression/a.html', results: [{}, {}, {}] },
      { id: 'smoke/a.html', results: [{}, { box_rect: 1, cluster_rect: 1 }, {}] },
    ]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('未完成、有引擎错误、留有旧差异或缺差异报告的产物不生成摘要', () => {
  for (const options of [{ complete: false }, { failures: [{ id: 'x', status: 2 }] }, { stale: true }, { missingDiff: true }]) {
    const { dir, expected } = outputDir(options);
    try {
      assert.throws(() => buildReport(dir, expected), undefined, JSON.stringify(options));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  }
  const { dir, expected } = outputDir();
  try {
    assert.throws(() => buildReport(dir, [...expected, 'smoke/b.html']), /漏跑/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('只允许主线写入，分页拉取，写入限速，主线前进后不提交过时结果', async () => {
  const env = { GITHUB_EVENT_NAME: 'push', GITHUB_REF: 'refs/heads/main',
    GITHUB_REPOSITORY: 'hajisensai/fushi-layout', GITHUB_SHA: run.sha, GITHUB_RUN_ID: run.id, GITHUB_TOKEN: 'test' };
  assert.throws(() => github({ ...env, GITHUB_EVENT_NAME: 'pull_request' }));
  assert.throws(() => github({ ...env, GITHUB_REF: 'refs/heads/topic' }));
  assert.throws(() => github({ ...env, GITHUB_REPOSITORY: 'someone/fork' }));
  assert.throws(() => github({ ...env, GITHUB_REPOSITORY: 'someone/fork' }, fetch, { dryRun: true }));
  const api = github(env, async (url, init) => {
    assert.equal(init.method, 'GET');
    assert.equal(init.headers.Authorization, 'Bearer test');
    if (url.endsWith('/git/ref/heads/main')) return Response.json({ object: { sha: 'b'.repeat(40) } });
    return Response.json(url.endsWith('page=1') ? Array(100).fill({}) : [{}]);
  });
  assert.equal((await api.list('/issues?state=all')).length, 101);
  await assert.rejects(api.write('POST', '/issues', {}), /主线已更新/);
  const denied = github(env, async () => new Response('', { status: 403 }));
  await assert.rejects(denied.list('/issues'), /HTTP 403/);

  const waits = [];
  const ok = github(env, async (url) => Response.json(url.endsWith('/git/ref/heads/main') ? { object: { sha: run.sha } } : {}),
    { sleep: async (ms) => { waits.push(ms); } });
  await ok.write('POST', '/issues', {});
  await ok.write('POST', '/issues', {});
  assert.equal(waits.length, 1, '第二次写入前等待');
  assert.ok(waits[0] > 0 && waits[0] <= 1000);

  const dry = github({ GITHUB_REPOSITORY: env.GITHUB_REPOSITORY, GITHUB_EVENT_NAME: 'pull_request' },
    async (url, init) => { assert.equal(init.headers.Authorization, undefined); return Response.json([]); }, { dryRun: true });
  assert.deepEqual(await dry.list('/issues'), []);
  await assert.rejects(dry.write('POST', '/issues', {}), /演练模式/);
});

test('报告认识 fl-conformance 的全部差异类型（与 diff.rs 的 Mismatch 枚举一致）', () => {
  const src = readFileSync(new URL('../../fl_conformance/src/diff.rs', import.meta.url), 'utf8');
  const body = src.slice(src.indexOf('pub enum Mismatch {'));
  const variants = [];
  let depth = 0;
  for (const line of body.split('\n').slice(1)) {
    const m = depth === 0 && /^\s{4}([A-Z]\w*)\s*[{,(]/.exec(line);
    if (m) variants.push(m[1].replace(/(?<!^)[A-Z]/g, (c) => '_' + c).toLowerCase());
    depth += (line.match(/{/g) ?? []).length - (line.match(/}/g) ?? []).length;
    if (depth < 0) break;
  }
  assert.deepEqual(variants.filter((v) => v !== 'meta').sort(), [...kinds.keys()].sort());
});
