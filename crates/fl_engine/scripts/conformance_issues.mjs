#!/usr/bin/env node
// GitHub Issues 同步。只接收经 validate 白名单校验的页面、组合及计数，正文里不出现任何来自页面内容的文字。
// 先读出现状、算出本轮全部写操作，再按顺序执行：单轮写入数有结构上限，演练模式只打印计划。
//
// 用法：
//   L1_REPORT='<摘要 JSON>' node crates/fl_engine/scripts/conformance_issues.mjs            主线推送作业，实际写入
//   node crates/fl_engine/scripts/conformance_issues.mjs --dry-run [--report <摘要.json>]  只读现有工单，打印将要执行的操作
import { appendFileSync, readFileSync } from 'node:fs';
import { isEntryPoint } from '../../../conformance/reference/common.mjs';
import { kinds, validate } from './conformance_report.mjs';

const repo = 'hajisensai/fushi-layout';
const bot = 'github-actions[bot]';
// 已由人工工单跟踪的页面只维护一条机器评论，保留原文与人工决定的状态。
const existing = new Map([
  ['smoke/lao/basic.html', 112],
  ['features/han-traditional/ruby.html', 15],
]);
/** 连续这么多轮完整复测都没有该类差异才关单，避免偶发不稳定的用例反复开关。 */
export const CLOSE_AFTER = 2;
/** 每类差异至多一次写入（建单、改正文或改状态合并为一次），每张人工单至多一条评论写入。 */
export const MAX_WRITES = kinds.size + existing.size;
/** GitHub 建议同一身份的写请求之间至少间隔 1 秒，避免触发次级限流。 */
const WRITE_INTERVAL_MS = 1000;
const END = '<!-- /fl-l1 -->';
const CLEAN = /^<!-- fl-l1-clean (\d+) -->$/m;

/** @typedef {import('./conformance_report.mjs').Report} Report */
/** @typedef {{method: string, path: string, payload: object, note: string}} Action */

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

/** @param {string[]} variants @param {string[]} rows @returns {string} */
function table(variants, rows) {
  return [
    '每列对应一个组合，数字为差异条数；交互步以 `#stepN` 标在用例后。缺测页面保留至完整复测。',
    ...variants.map((v, i) => (i + 1) + '. `' + v + '`'),
    '',
    '| 用例 | ' + variants.map((_, i) => '组合 ' + (i + 1)).join(' | ') + ' |',
    '| --- |' + ' ---: |'.repeat(variants.length),
    ...rows,
  ].join('\n');
}

/** @param {number} clean 连续无差异的轮数，0 表示不记录 @returns {string} */
function passed(clean) {
  if (!clean) return '本轮相关用例的所有组合均已通过。';
  return '本轮相关用例的所有组合均已通过（连续 ' + clean + ' 轮，满 ' + CLOSE_AFTER + ' 轮自动关闭）。\n<!-- fl-l1-clean ' + clean + ' -->';
}

/**
 * @param {string} key @param {string[]} variants @param {string[]} rows @param {{sha: string, id: string}} run
 * @param {number} clean 连续无差异的轮数，0 表示不记录
 * @returns {string}
 */
function body(key, variants, rows, run, clean = 0) {
  const url = 'https://github.com/' + repo;
  const summary = rows.length ? table(variants, rows) : passed(clean);
  const result = [
    key, 'Linux Chromium 与 fl-engine 的 L1 对照', '', summary, '',
    '[复现说明](' + url + '/blob/' + run.sha + '/docs/conformance.md) · [最近一次状态变化](' + url + '/actions/runs/' + run.id + ')',
    '下载运行附件 `engine-conformance` 查看逐项差异（`engine/**/*.diff`）。附件保留 14 天。',
    END,
  ].join('\n');
  if (result.length > 60000) throw new Error('差异报告超出单条 Issue 容量');
  return result;
}

/** @param {object|undefined} previous @returns {string} 机器人区块（结束标记之前） */
function block(previous) {
  return previous?.body?.replaceAll('\r\n', '\n').split(END)[0] ?? '';
}

/** @param {object|undefined} previous @param {string} next @returns {string|undefined} */
function updatedBody(previous, next) {
  if (!previous) return next;
  const old = previous.body.replaceAll('\r\n', '\n');
  if (!old.includes(END)) throw new Error('机器人记录的结束标记缺失，停止覆盖');
  // 同样的差异不因提交号、运行链接变化而更新。保留自动区块以后的人工补充。
  if (old.split('\n[复现说明](')[0] === next.split('\n[复现说明](')[0]) return undefined;
  return next + old.slice(old.indexOf(END) + END.length);
}

/** @param {object} api @param {Action[]} plan @param {object} issue @param {object} page @param {Report} report @param {object} run @returns {Promise<void>} */
async function planComment(api, plan, issue, page, report, run) {
  const rows = page.results.some((counts) => Object.keys(counts).length) ? [row(page, 'all')] : [];
  const key = marker(page.id, 'all');
  const path = '/issues/' + issue.number + '/comments';
  const previous = owned(await api.list(path), key);
  if (!previous && !rows.length) return;
  const content = updatedBody(previous, body(key, report.variants, rows, run));
  if (!content) return;
  plan.push(previous
    ? { method: 'PATCH', path: '/issues/comments/' + previous.id, payload: { body: content }, note: '更新 #' + issue.number + ' 的机器人评论' }
    : { method: 'POST', path, payload: { body: content }, note: '在 #' + issue.number + ' 新增机器人评论' });
}

/** @param {object|undefined} previous @param {Map<string, object>} pages @param {string} kind @param {number} width @returns {string[]} */
function affectedRows(previous, pages, kind, width) {
  const rows = [];
  for (const page of pages.values()) {
    if (page.results.some((counts) => counts[kind])) rows.push(row(page, kind));
  }
  // 删页或改名不能证明原问题已修复。只看机器人区块中的用例列，不读取人工补充。
  for (const [, id] of block(previous).matchAll(/^\| `([\w./#-]+)` \|/gm)) {
    if (!pages.has(id) && !existing.has(id)) rows.push('| `' + id + '` |' + ' 未复测 |'.repeat(width));
  }
  return rows;
}

/**
 * 单个差异类型的写操作；无需写入时返回 undefined。
 * @param {object|undefined} previous @param {string} kind @param {string} label @param {string[]} rows
 * @param {Report} report @param {object} run @returns {Action|undefined}
 */
function planGroup(previous, kind, label, rows, report, run) {
  const key = marker('all', kind);
  const title = '[L1] ' + label + '差异（' + kind + '）';
  if (!previous) {
    return { method: 'POST', path: '/issues', payload: { title, body: body(key, report.variants, rows, run), labels: ['conformance'] },
      note: '新建「' + title + '」，' + rows.length + ' 行' };
  }
  // 有差异时清零；无差异时在上一轮的连续计数上加一，达到 CLOSE_AFTER 才关单。
  const clean = rows.length ? 0 : Number(CLEAN.exec(block(previous))?.[1] ?? 0) + 1;
  const content = updatedBody(previous, body(key, report.variants, rows, run, clean));
  let state = previous.state;
  if (rows.length) state = 'open';
  else if (clean >= CLOSE_AFTER) state = 'closed';
  if (!content && previous.state === state) return undefined;
  const patch = content ? { body: content } : {};
  let what = '更新正文';
  if (previous.state !== state) {
    patch.state = state;
    patch.state_reason = rows.length ? 'reopened' : 'completed';
    what = rows.length ? '重开' : '关闭';
  }
  const detail = rows.length ? rows.length + ' 行' : '连续无差异 ' + clean + ' 轮';
  return { method: 'PATCH', path: '/issues/' + previous.number, payload: patch,
    note: what + ' #' + previous.number + '「' + title + '」，' + detail };
}

/** @param {Action[]} plan @param {object[]} issues @param {Map<string, object>} pages @param {Report} report @param {object} run @returns {void} */
function planGroups(plan, issues, pages, report, run) {
  for (const [kind, label] of kinds) {
    const previous = owned(issues, marker('all', kind));
    if (previous?.state_reason === 'not_planned' || previous?.locked) continue;
    const rows = affectedRows(previous, pages, kind, report.variants.length);
    if (!rows.length && (!previous || previous.state === 'closed')) continue;
    const action = planGroup(previous, kind, label, rows, report, run);
    if (action) plan.push(action);
  }
}

/**
 * 计算并执行（或在演练模式下只返回）本轮的写操作。
 * @param {object} api @param {Report} report @param {{sha: string, id: string}} run @param {{dryRun?: boolean}} [options]
 * @returns {Promise<Action[]>}
 */
export async function sync(api, report, run, { dryRun = false } = {}) {
  validate(report);
  const issues = await api.list('/issues?state=all&creator=' + encodeURIComponent(bot));
  const pages = new Map(report.pages.map((p) => [p.id, p]));
  /** @type {Action[]} */
  const plan = [];
  // 逐张顺序读取：人工单只有几张，且不并发请求 GitHub。
  for (const [id, number] of existing) {
    if (!pages.has(id)) continue;
    const issue = await api.get('/issues/' + number);
    if (!issue.pull_request) await planComment(api, plan, issue, pages.get(id), report, run);
    pages.delete(id);
  }
  planGroups(plan, issues, pages, report, run);
  if (plan.length > MAX_WRITES) throw new Error('本轮计划写入 ' + plan.length + ' 次，超过上限 ' + MAX_WRITES + '，停止同步');
  // 写入必须串行，write 内部按间隔限速并在每次写前确认主线提交。
  if (!dryRun) for (const a of plan) await api.write(a.method, a.path, a.payload);
  return plan;
}

/**
 * @param {NodeJS.ProcessEnv} env @param {typeof fetch} [send] @param {{dryRun?: boolean, sleep?: (ms: number) => Promise<void>}} [options]
 * @returns {object}
 */
export function github(env, send = fetch, { dryRun = false, sleep = (ms) => new Promise((r) => setTimeout(r, ms)) } = {}) {
  if (env.GITHUB_REPOSITORY !== repo) throw new Error('只同步 ' + repo + ' 的工单');
  if (!dryRun && (env.GITHUB_EVENT_NAME !== 'push' || env.GITHUB_REF !== 'refs/heads/main' || !env.GITHUB_TOKEN
      || !/^[a-f0-9]{40}$/.test(env.GITHUB_SHA ?? '') || !/^\d+$/.test(env.GITHUB_RUN_ID ?? ''))) {
    throw new Error('只允许目标仓库主线推送作业同步 Issue');
  }
  let last = 0;
  /** @param {string} path @param {string} method @param {object} [payload] @returns {Promise<any>} */
  async function request(path, method, payload) {
    const headers = { Accept: 'application/vnd.github+json', 'Content-Type': 'application/json',
      'X-GitHub-Api-Version': '2022-11-28' };
    if (env.GITHUB_TOKEN) headers.Authorization = 'Bearer ' + env.GITHUB_TOKEN;
    const response = await send('https://api.github.com/repos/' + repo + path, {
      method, redirect: 'error', signal: AbortSignal.timeout(30000), headers, body: JSON.stringify(payload),
    });
    if (!response.ok) throw new Error('GitHub ' + method + ' ' + path + ' 失败，HTTP ' + response.status);
    return response.json();
  }
  return {
    /** @param {string} path @returns {Promise<any>} */
    get: (path) => request(path, 'GET'),
    /** @param {string} path @returns {Promise<object[]>} */
    async list(path) {
      const result = [];
      for (let page = 1; ; page++) {
        const items = await request(path + (path.includes('?') ? '&' : '?') + 'per_page=100&page=' + page, 'GET');
        if (!Array.isArray(items)) throw new Error('GitHub 分页响应无效');
        result.push(...items);
        if (items.length < 100) return result;
      }
    },
    /** @param {string} method @param {string} path @param {object} payload @returns {Promise<void>} */
    async write(method, path, payload) {
      if (dryRun) throw new Error('演练模式不写入');
      const wait = last + WRITE_INTERVAL_MS - Date.now();
      if (wait > 0) await sleep(wait);
      const head = await request('/git/ref/heads/main', 'GET');
      if (head.object.sha !== env.GITHUB_SHA) throw new Error('主线已更新，停止同步旧结果');
      const result = await request(path, method, payload);
      last = Date.now();
      console.log(method, result.html_url);
    },
  };
}

if (isEntryPoint(import.meta.url)) {
  const env = process.env;
  const args = process.argv.slice(2);
  const dryRun = args.includes('--dry-run');
  const file = args.includes('--report') ? args[args.indexOf('--report') + 1] : null;
  try {
    const report = JSON.parse(file ? readFileSync(file, 'utf8') : env.L1_REPORT ?? '');
    const run = { sha: env.GITHUB_SHA ?? '0'.repeat(40), id: env.GITHUB_RUN_ID ?? '0' };
    const plan = await sync(github(env, fetch, { dryRun }), report, run, { dryRun });
    const lines = [(dryRun ? '演练：' : '') + '本轮写入 ' + plan.length + ' 次（上限 ' + MAX_WRITES + '）',
      ...plan.map((a) => '- ' + a.method + ' ' + a.path + '：' + a.note)];
    console.log(lines.join('\n'));
    if (env.GITHUB_STEP_SUMMARY) appendFileSync(env.GITHUB_STEP_SUMMARY, '### L1 差异工单\n\n' + lines.join('\n') + '\n');
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  }
}
