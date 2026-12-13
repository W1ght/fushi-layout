// GitHub Issues 同步。发布作业只接收经过白名单校验的页面、矩阵及计数。
import { isEntryPoint } from '../../../conformance/reference/common.mjs';
import { kinds, validate } from './conformance_report.mjs';

const repo = 'hajisensai/fushi-layout';
const bot = 'github-actions[bot]';
// 已由人工工单跟踪的页面只维护一条机器评论，保留原文与人工决定的状态。
const existing = new Map([
  ['smoke/lao/basic.html', 112],
  ['features/han-traditional/ruby.html', 15],
]);

/** @param {string} id @param {string} family @returns {string} */
function marker(id, family) {
  return '<!-- fl-l1:v1 ' + id + ' ' + family + ' -->';
}

/** @param {object[]} items @param {string} key @returns {object|undefined} */
function owned(items, key) {
  const matches = items.filter((x) => !x.pull_request && x.user?.login === bot
    && x.body?.replaceAll('\r\n', '\n').startsWith(key + '\n'));
  if (matches.length > 1) throw new Error('同一差异存在多条机器人记录，请先核对');
  return matches[0];
}

/** @param {object} page @param {string} kind @returns {string} */
function row(page, kind) {
  const cells = page.results.map((counts) => {
    if (kind !== 'all') return String(counts[kind] ?? 0);
    return [...kinds.keys()].filter((k) => counts[k]).map((k) => k + ' × ' + counts[k]).join('，') || '0';
  });
  return '| `' + page.id + '` | ' + cells.join(' | ') + ' |';
}

/** @param {string} key @param {string[]} variants @param {string[]} rows @param {object} run @returns {string} */
function body(key, variants, rows, run) {
  const url = 'https://github.com/' + repo;
  const summary = rows.length ? [
    '每列对应一个视口，数字为差异条数。缺测页面保留至完整复测。',
    ...variants.map((v, i) => (i + 1) + '. `' + v + '`'),
    '',
    '| 用例 | ' + variants.map((_, i) => '组合 ' + (i + 1)).join(' | ') + ' |',
    '| --- |' + ' ---: |'.repeat(variants.length),
    ...rows,
  ].join('\n') : '本轮相关用例的所有组合均已通过。';
  const result = [
    key, 'Linux Chromium 与 fl-engine 的 L1 对照', '', summary, '',
    '[复现说明](' + url + '/blob/' + run.sha + '/docs/conformance.md) · [最近一次状态变化](' + url + '/actions/runs/' + run.id + ')',
    '下载运行附件 `l1-differences` 查看逐项差异。附件保留 14 天。',
    '<!-- /fl-l1 -->',
  ].join('\n');
  if (result.length > 60000) throw new Error('差异报告超出单条 Issue 容量');
  return result;
}

/** @param {object|undefined} previous @param {string} next @returns {string|undefined} */
function updatedBody(previous, next) {
  if (!previous) return next;
  const old = previous.body.replaceAll('\r\n', '\n');
  const end = '<!-- /fl-l1 -->';
  if (!old.includes(end)) throw new Error('机器人记录的结束标记缺失，停止覆盖');
  // 同样的差异不因提交号、运行链接变化而更新。保留自动区块以后的人工补充。
  if (old.split('\n[复现说明](')[0] === next.split('\n[复现说明](')[0]) return undefined;
  return next + old.slice(old.indexOf(end) + end.length);
}

/** @param {object} api @param {object} issue @param {object} page @param {object} report @param {object} run @returns {Promise<void>} */
async function updateComment(api, issue, page, report, run) {
  const rows = page.results.some((counts) => Object.keys(counts).length) ? [row(page, 'all')] : [];
  const key = marker(page.id, 'all');
  const path = '/issues/' + issue.number + '/comments';
  const previous = owned(await api.list(path), key);
  if (!previous && !rows.length) return;
  const content = updatedBody(previous, body(key, report.variants, rows, run));
  if (content) {
    await api.write(previous ? 'PATCH' : 'POST', previous ? '/issues/comments/' + previous.id : path, { body: content });
  }
}

/** @param {object|undefined} previous @param {Map<string, object>} pages @param {string} kind @param {number} width @returns {string[]} */
function affectedRows(previous, pages, kind, width) {
  const rows = [];
  for (const page of pages.values()) {
    if (page.results.some((counts) => counts[kind])) rows.push(row(page, kind));
  }
  // 删页或改名不能证明原问题已修复。只看机器人区块中的用例列，不读取人工补充。
  const old = previous?.body.split('<!-- /fl-l1 -->')[0] ?? '';
  for (const [, id] of old.matchAll(/^\| `([\w./-]+\.html)` \|/gm)) {
    if (!pages.has(id) && !existing.has(id)) rows.push('| `' + id + '` |' + ' 未复测 |'.repeat(width));
  }
  return rows;
}

/** @param {object} api @param {object[]} issues @param {Map<string, object>} pages @param {object} report @param {object} run @returns {Promise<void>} */
async function updateGroups(api, issues, pages, report, run) {
  for (const [kind, label] of kinds) {
    const key = marker('all', kind);
    const previous = owned(issues, key);
    if (previous?.state_reason === 'not_planned' || previous?.locked) continue;
    const rows = affectedRows(previous, pages, kind, report.variants.length);
    if (!rows.length && (!previous || previous.state === 'closed')) continue;
    const content = updatedBody(previous, body(key, report.variants, rows, run));
    if (!previous) {
      await api.write('POST', '/issues', {
        title: '[L1] ' + label + '差异（' + kind + '）', body: content, labels: ['conformance'],
      });
      continue;
    }
    const state = rows.length ? 'open' : 'closed';
    if (!content && previous.state === state) continue;
    const patch = content ? { body: content } : {};
    if (previous.state !== state) {
      patch.state = state;
      patch.state_reason = rows.length ? 'reopened' : 'completed';
    }
    await api.write('PATCH', '/issues/' + previous.number, patch);
  }
}

/** @param {object} api @param {object} report @param {object} run @returns {Promise<void>} */
export async function sync(api, report, run) {
  validate(report);
  const issues = await api.list('/issues?state=all');
  const pages = new Map(report.pages.map((p) => [p.id, p]));
  for (const [id, number] of existing) {
    const issue = issues.find((i) => i.number === number && !i.pull_request);
    if (!issue || !pages.has(id)) continue;
    await updateComment(api, issue, pages.get(id), report, run);
    pages.delete(id);
  }
  await updateGroups(api, issues, pages, report, run);
}

/** @param {NodeJS.ProcessEnv} env @param {typeof fetch} send @returns {object} */
export function github(env, send = fetch) {
  if (env.GITHUB_EVENT_NAME !== 'push' || env.GITHUB_REF !== 'refs/heads/main'
      || env.GITHUB_REPOSITORY !== repo || !env.GITHUB_TOKEN
      || !/^[a-f0-9]{40}$/.test(env.GITHUB_SHA ?? '') || !/^\d+$/.test(env.GITHUB_RUN_ID ?? '')) {
    throw new Error('只允许目标仓库主线推送作业同步 Issue');
  }
  /** @param {string} path @param {string} method @param {object} [payload] @returns {Promise<any>} */
  async function request(path, method = 'GET', payload) {
    const response = await send('https://api.github.com/repos/' + repo + path, {
      method, redirect: 'error', signal: AbortSignal.timeout(30000),
      headers: { Authorization: 'Bearer ' + env.GITHUB_TOKEN, Accept: 'application/vnd.github+json',
        'Content-Type': 'application/json' },
      body: JSON.stringify(payload),
    });
    if (!response.ok) throw new Error('GitHub ' + method + ' ' + path + ' 失败，HTTP ' + response.status);
    return response.json();
  }
  return {
    /** @param {string} path @returns {Promise<object[]>} */
    async list(path) {
      const result = [];
      for (let page = 1; ; page++) {
        const items = await request(path + (path.includes('?') ? '&' : '?') + 'per_page=100&page=' + page);
        if (!Array.isArray(items)) throw new Error('GitHub 分页响应无效');
        result.push(...items);
        if (items.length < 100) return result;
      }
    },
    /** @param {string} method @param {string} path @param {object} payload @returns {Promise<void>} */
    async write(method, path, payload) {
      const head = await request('/git/ref/heads/main');
      if (head.object.sha !== env.GITHUB_SHA) throw new Error('主线已更新，停止同步旧结果');
      const result = await request(path, method, payload);
      console.log(method, result.html_url);
    },
  };
}

if (isEntryPoint(import.meta.url)) {
  const env = process.env;
  await sync(github(env), JSON.parse(env.L1_REPORT ?? ''), { sha: env.GITHUB_SHA, id: env.GITHUB_RUN_ID });
}
