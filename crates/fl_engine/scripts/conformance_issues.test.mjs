import assert from 'node:assert/strict';
import { test } from 'node:test';
import { github, sync } from './conformance_issues.mjs';
import { caseIds, checkBatch, mismatchCounts, validate, VARIANTS, variantId } from './conformance_report.mjs';

const run = { id: '50', sha: 'a'.repeat(40) };
const bot = { login: 'github-actions[bot]' };

/** @returns {object} */
function fixture() {
  const report = { variants: VARIANTS.map(variantId), pages: caseIds().map((id) => ({ id, results: [{}, {}, {}] })) };
  const issues = [];
  const comments = [];
  const writes = [];
  const api = {
    async list(path) { return path.startsWith('/issues?') ? issues : comments; },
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
  return { report, issues, comments, writes, api };
}

test('同类跨页面和视口合并，计数变化更新，复发重开，缺测不关闭', async () => {
  const { report, issues, writes, api } = fixture();
  const [page, other] = report.pages.filter((p) => p.id.startsWith('regression/'));
  page.results = [{ box_rect: 1, cluster_rect: 2 }, {}, { cluster_rect: 3 }];
  other.results[2] = { box_rect: 8 };
  await sync(api, report, run);
  assert.equal(issues.length, 2);
  const box = issues.find((item) => item.title.includes('box_rect'));
  assert.ok(box.body.includes(page.id) && box.body.includes(other.id));
  assert.ok(box.body.includes(report.variants[2]));
  assert.match(box.body, /\| 0 \| 0 \| 8 \|/);
  box.body += '\n人工笔记';
  await sync(api, report, { ...run, id: '51' });
  assert.equal(writes.length, 2);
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
  assert.ok(issues.every((item) => item.state === 'closed'));
  page.results[1] = { box_rect: 1 };
  await sync(api, report, run);
  assert.equal(issues.length, 2);
  assert.equal(box.state, 'open');
  assert.equal(issues.filter((item) => item.state === 'closed').length, 1);
});

test('不接管人工正文或 PR，不重开标记为不计划处理的工单', async () => {
  const { report, issues, writes, api } = fixture();
  const page = report.pages.find((p) => p.id.startsWith('regression/'));
  page.results[0] = { clusters: 1 };
  await sync(api, report, run);
  const original = issues[0];
  issues.push({ ...original, number: 300, user: { login: 'author' } });
  issues.push({ ...original, number: 301, pull_request: {} });
  original.state = 'closed';
  original.state_reason = 'not_planned';
  await sync(api, report, run);
  page.results[0] = {};
  await sync(api, report, run);
  assert.equal(writes.length, 1);
});

test('人工跟踪的用例只维护一条机器人评论，不自动关闭人工单', async () => {
  const { report, issues, comments, writes, api } = fixture();
  issues.push({ number: 112, body: '原有诊断', state: 'open', user: { login: 'author' } });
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
});

test('拒绝不完整、重复、错配的结果，整轮不写入', async () => {
  for (const corrupt of [
    (r) => r.pages.pop(),
    (r) => r.pages.push(r.pages[0]),
    (r) => r.variants.reverse(),
    (r) => r.pages.at(-1).results.pop(),
    (r) => { r.pages.at(-1).results[1] = null; },
    (r) => { r.pages.at(-1).results[1] = { meta: 1 }; },
  ]) {
    const { report, writes, api } = fixture();
    report.pages[0].results[0] = { tag: 1 };
    corrupt(report);
    await assert.rejects(sync(api, report, run));
    assert.equal(writes.length, 0);
  }
});

test('比对器只保留分类和计数，异常和环境错误不能作为普通失败', () => {
  assert.deepEqual(mismatchCounts({ status: 1, stdout: '[{"kind":"tag","text":"private"}]' }), { tag: 1 });
  for (const result of [undefined, { status: 2 }, { status: 1, stdout: '[]' },
    { status: 1, stdout: 'invalid' }, { status: 1, stdout: '[{"kind":"meta"}]' }]) {
    assert.throws(() => mismatchCounts(result));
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

test('只允许主线写入，分页拉取，主线前进后不提交过时结果', async () => {
  const env = { GITHUB_EVENT_NAME: 'push', GITHUB_REF: 'refs/heads/main',
    GITHUB_REPOSITORY: 'hajisensai/fushi-layout', GITHUB_SHA: run.sha, GITHUB_RUN_ID: run.id, GITHUB_TOKEN: 'test' };
  assert.throws(() => github({ ...env, GITHUB_EVENT_NAME: 'pull_request' }));
  assert.throws(() => github({ ...env, GITHUB_REF: 'refs/heads/topic' }));
  const api = github(env, async (url, init) => {
    assert.equal(init.method, 'GET');
    if (url.endsWith('/git/ref/heads/main')) return Response.json({ object: { sha: 'b'.repeat(40) } });
    return Response.json(url.endsWith('page=1') ? Array(100).fill({}) : [{}]);
  });
  assert.equal((await api.list('/issues?state=all')).length, 101);
  await assert.rejects(api.write('POST', '/issues', {}), /主线已更新/);
  const denied = github(env, async () => new Response('', { status: 403 }));
  await assert.rejects(denied.list('/issues'), /HTTP 403/);
});
