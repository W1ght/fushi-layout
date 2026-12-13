// GitHub Issues 同步。发布作业只接收经过白名单校验的页面、矩阵及计数。
import { isEntryPoint } from '../../../conformance/reference/common.mjs';
import { families, validate } from './conformance_report.mjs';

const repo = 'hajisensai/fushi-layout';
const bot = 'github-actions[bot]';
const names = { geometry: '布局几何', text: '字素与文本', tree: '元素结构' };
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

/** @param {object} page @param {string[]} variants @param {string} family @returns {string[]} */
function details(page, variants, family) {
  const rows = [];
  for (const [i, counts] of page.results.entries()) {
    const entries = Object.entries(counts).filter(([kind]) => family === 'all' || families.get(kind) === family);
    entries.sort(([a], [b]) => a.localeCompare(b, 'en'));
    if (entries.length) {
      const summary = entries.map(([kind, count]) => kind + ' × ' + count).join('，');
      rows.push('| `' + variants[i] + '` | ' + summary + ' |');
    }
  }
  return rows;
}

/** @param {string} key @param {string} id @param {string[]} rows @param {object} run @returns {string} */
function body(key, id, rows, run) {
  const path = id.startsWith('regression/') ? id.replace('regression/', 'crates/fl_engine/tests/corpus/') : 'conformance/corpus/' + id;
  const url = 'https://github.com/' + repo;
  const summary = rows.length ? [
    '| 未通过的矩阵组合 | 差异类型与数量 |',
    '| --- | --- |',
    ...rows,
  ].join('\n') : '本轮所有组合均已通过。';
  return [
    key, 'Linux Chromium 与 fl-engine 的 L1 对照 · `' + id + '`', '', summary, '',
    '[用例](' + url + '/blob/' + run.sha + '/' + path + ') · [最近一次状态变化](' + url + '/actions/runs/' + run.id + ')',
    '下载该次运行的 `l1-differences` 查看逐项差异。复现命令见 `docs/conformance.md`。',
    '<!-- /fl-l1 -->',
  ].join('\n');
}

/** @param {object|undefined} previous @param {string} next @returns {string|undefined} */
function updatedBody(previous, next) {
  if (!previous) return next;
  const old = previous.body.replaceAll('\r\n', '\n');
  const end = '<!-- /fl-l1 -->';
  if (!old.includes(end)) throw new Error('机器人记录的结束标记缺失，停止覆盖');
  // 同样的差异不因提交号、运行链接变化而更新。保留自动区块以后的人工补充。
  if (old.split('\n[用例](')[0] === next.split('\n[用例](')[0]) return undefined;
  return next + old.slice(old.indexOf(end) + end.length);
}

/** @param {object} api @param {object} issue @param {object} page @param {object} report @param {object} run @returns {Promise<void>} */
async function updateComment(api, issue, page, report, run) {
  const rows = details(page, report.variants, 'all');
  const key = marker(page.id, 'all');
  const path = '/issues/' + issue.number + '/comments';
  const previous = owned(await api.list(path), key);
  if (!previous && !rows.length) return;
  const content = updatedBody(previous, body(key, page.id, rows, run));
  if (content) {
    await api.write(previous ? 'PATCH' : 'POST', previous ? '/issues/comments/' + previous.id : path, { body: content });
  }
}

/** @param {object} api @param {object[]} issues @param {object} page @param {object} report @param {object} run @returns {Promise<void>} */
async function updatePage(api, issues, page, report, run) {
  const manual = issues.find((i) => i.number === existing.get(page.id) && !i.pull_request);
  if (manual) return updateComment(api, manual, page, report, run);

  for (const [family, label] of Object.entries(names)) {
    const key = marker(page.id, family);
    const previous = owned(issues, key);
    const rows = details(page, report.variants, family);
    if (previous?.state_reason === 'not_planned' || previous?.locked) continue;
    if (!rows.length && (!previous || previous.state === 'closed')) continue;
    // 结构错误可能掩盖后续几何差异，整页通过才允许关单。
    if (!rows.length && page.results.some((counts) => Object.keys(counts).length)) continue;
    const content = updatedBody(previous, body(key, page.id, rows, run));
    if (!previous) {
      await api.write('POST', '/issues', {
        title: '[L1] ' + label + '差异 · ' + page.id, body: content, labels: ['conformance'],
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
  for (const page of report.pages) await updatePage(api, issues, page, report, run);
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
