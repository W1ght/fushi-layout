#!/usr/bin/env node
// 由引擎对照（conformance.mjs）的产物生成 L1 差异摘要，供主线建单作业使用。
// 输入是同一次运行写出的 engine-checks.json、engine-batch-report.json 和逐项 .diff，不再单独重跑对照。
// 摘要只带出用例名、组合与各类差异的计数，不带差异明细，也不带任何来自页面内容的文字。
//
// 用法：node crates/fl_engine/scripts/conformance_report.mjs <对照输出目录> <摘要.json>
// 退出码：0 已写出摘要；2 产物不完整、有工具错误或与批量报告不符（本轮不得发布）。
import { existsSync, readdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { isEntryPoint } from '../../../conformance/reference/common.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
export const corpus = resolve(root, 'conformance/corpus');
export const regressionRoot = resolve(root, 'crates/fl_engine/tests/corpus');
/** 与 conformance.mjs 的 SUITES 一致：计入 L1 的语料子目录（WPT 只走 L3，不在此列）。 */
export const SUITES = ['smoke', 'features', 'dict'];
/** 摘要经作业输出传递，GitHub 对单个作业的输出上限为 1 MB。 */
const MAX_REPORT_BYTES = 512 * 1024;
/** 组合编号，格式见 matrix_inject.mjs 的 formatVariantId。交互步另带 -stepN 后缀。 */
const VARIANT = /^w\d+-h\d+-dpr[\d.]+-f\d+-lh[\w.]+-[a-z]+-[a-z]+-s[\d.]+$/;
/** 页面编号：语料或回归用例的相对路径，交互步追加 #stepN。只允许这几个字符，保证写进 Markdown 不会被解释。 */
export const PAGE = /^(smoke|features|dict|regression)\/(?!.*\.\.)[\w./-]+\.html(#step[1-9]\d*)?$/;

/** fl-conformance diff 的差异类型（crates/fl_conformance/src/diff.rs 的 Mismatch，snake_case）。meta 表示两端环境不同，不在此列；
 * 与 Rust 枚举的一致性由 conformance_issues.test.mjs 守卫。 */
export const kinds = new Map([
  ['box_rect', '元素矩形'], ['fragment_count', '元素分段数'], ['fragment_rect', '元素分段矩形'], ['cluster_rect', '字素簇矩形'],
  ['path', '元素路径'], ['tag', '元素标签'], ['missing_child', '缺少子元素'], ['extra_child', '多出子元素'],
  ['text_nodes', '文本节点'], ['clusters', '字素簇切分'], ['cluster_offset', '字素簇偏移'],
]);

/** @typedef {Record<string, number>} Counts */
/** @typedef {{id: string, results: Counts[]}} Page */
/** @typedef {{variants: string[], pages: Page[]}} Report */

/** @param {string} dir @param {string} prefix @returns {string[]} */
function htmlCases(dir, prefix) {
  if (!existsSync(dir)) return [];
  const files = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const id = prefix + entry.name;
    if (entry.isDirectory()) files.push(...htmlCases(join(dir, entry.name), id + '/'));
    if (entry.isFile() && id.endsWith('.html')) files.push(id);
  }
  return files;
}

/** 按 UTF-16 码元排序，不受运行环境的区域设置影响。 @param {string} a @param {string} b @returns {number} */
function byCodeUnit(a, b) {
  if (a === b) return 0;
  return a < b ? -1 : 1;
}

/** 必须出现在摘要里的初始态页面（不含交互步）。 @returns {string[]} */
export function caseIds() {
  return [
    ...SUITES.flatMap((suite) => htmlCases(join(corpus, suite), suite + '/')),
    ...htmlCases(regressionRoot, 'regression/'),
  ].sort(byCodeUnit);
}

/**
 * 解析 batch 比对写出的 .diff：先是差异数组的 JSON，最后一行是「N 处不一致……」摘要。
 * @param {string} text @returns {Counts}
 */
export function diffCounts(text) {
  const body = text.trimEnd();
  const cut = body.lastIndexOf('\n');
  if (cut < 0) throw new Error('差异报告缺少摘要行');
  const summary = /^(\d+) 处不一致/.exec(body.slice(cut + 1));
  let items;
  try {
    items = JSON.parse(body.slice(0, cut));
  } catch {
    throw new Error('差异报告不是比对器输出（可能是渲染错误）');
  }
  if (!summary ||!Array.isArray(items) || !items.length || items.length !== Number(summary[1])) {
    throw new Error('差异报告缺少具体差异或条数不符');
  }
  const counts = {};
  for (const item of items) {
    // meta 不同表示环境不一致，不能把这一轮当成排版差异。
    if (!kinds.has(item?.kind)) throw new Error('对照环境不匹配或差异类型未知：' + String(item?.kind));
    counts[item.kind] = (counts[item.kind] ?? 0) + 1;
  }
  return counts;
}

/**
 * 只校验形状和完整性，不信任来源。建单作业从作业输出读入后再校验一次。
 * @param {Report} report @param {string[]} expected 必须出现的初始态页面 @returns {void}
 */
export function validate(report, expected = caseIds()) {
  const variants = report?.variants;
  if (!Array.isArray(variants) || !variants.length || new Set(variants).size !== variants.length
      || !variants.every((v) => typeof v === 'string' && VARIANT.test(v))) {
    throw new Error('对照矩阵不完整');
  }
  if (!Array.isArray(report.pages)) throw new Error('缺少页面列表');
  if (!expected.length) throw new Error('没有对照用例');
  const remaining = new Set(expected);
  const seen = new Set();
  for (const page of report.pages) {
    validatePage(page, variants.length, seen);
    const base = page.id.replace(/#step\d+$/, '');
    // 初始态页面必须在本次检出的语料里；交互步必须挂在已知页面上。
    const known = base === page.id ? remaining.delete(page.id) : expected.includes(base);
    if (!known) throw new Error('未知页面：' + page.id);
  }
  if (remaining.size) throw new Error('对照漏跑了页面：' + [...remaining].slice(0, 5).join('、'));
}

/** @param {Page} page @param {number} width @param {Set<string>} seen @returns {void} */
function validatePage(page, width, seen) {
  const { id, results } = page ?? {};
  if (typeof id !== 'string' || !PAGE.test(id) || seen.has(id) || !Array.isArray(results) || results.length !== width) {
    throw new Error('页面重复、未知或缺少组合：' + String(id));
  }
  seen.add(id);
  for (const counts of results) {
    if (!counts || typeof counts !== 'object' || Array.isArray(counts)) throw new Error('组合无结果：' + id);
    const valid = Object.entries(counts).every(([kind, n]) => kinds.has(kind) && Number.isSafeInteger(n) && n >= 1);
    if (!valid) throw new Error('差异计数无效：' + id);
  }
}

/**
 * 逐页 L1 结果与 fl-conformance batch 的格子统计必须互相印证（批量只覆盖语料初始态）。
 * @param {Report} report @param {object} batch @returns {void}
 */
export function checkBatch(report, batch) {
  const rows = report.pages.filter((p) => !p.id.startsWith('regression/') && !p.id.includes('#'))
    .flatMap((p) => p.results);
  const failures = rows.filter((counts) => Object.keys(counts).length).length;
  if (!batch || !Array.isArray(batch.case_errors) || !Array.isArray(batch.failures)
      || batch.case_errors.length || batch.failures.some((f) => f.error != null)
      || batch.total_runs !== rows.length || batch.failed_runs !== failures
      || batch.passed_runs !== rows.length - failures || batch.failures.length !== failures) {
    throw new Error('批量报告有工具错误或与逐页结果不一致，本轮不发布');
  }
}

/**
 * 把一条 L1 记录计入对应页面的对应组合。
 * @param {Map<string, {id: string, results: (Counts|null)[]}>} pages @param {object} row @param {string[]} variants @param {string} dir
 * @returns {void}
 */
function addRow(pages, row, variants, dir) {
  const [, base, step] = /^(.*?)(?:-step([1-9]\d*))?$/.exec(String(row.variant));
  const column = variants.indexOf(base);
  const regression = row.group === 'regression';
  const interaction = row.group === 'interaction';
  const grouped = regression || interaction || String(row.id).startsWith(row.group + '/');
  if (column < 0 || typeof row.id !== 'string' || !row.id.endsWith('.html') || interaction !== Boolean(step) || !grouped) {
    throw new Error('无法识别的 L1 记录：' + JSON.stringify(row));
  }
  const id = (regression ? 'regression/' : '') + row.id + (step ? '#step' + step : '');
  const page = pages.get(id) ?? { id, results: variants.map(() => null) };
  pages.set(id, page);
  if (page.results[column]) throw new Error('重复的 L1 记录：' + id + ' ' + row.variant);
  // 每个组合开跑前会删掉旧 .diff，比对通过时不写。通过却留有 .diff 说明产物混入了旧结果。
  const report = join(dir, regression ? 'engine-regression' : 'engine', row.id.slice(0, -5), row.variant + '.diff');
  if (row.pass !== true && row.pass !== false) throw new Error('L1 记录缺少结论：' + id);
  if (existsSync(report) === row.pass) {
    throw new Error((row.pass ? '通过的组合留有差异报告：' : '缺少差异报告：') + report);
  }
  page.results[column] = row.pass ? {} : diffCounts(readFileSync(report, 'utf8'));
}

/**
 * 从对照输出目录生成摘要。目录结构见 crates/fl_engine/README.md。
 * @param {string} dir @param {string[]} [expected] @returns {Report}
 */
export function buildReport(dir, expected = caseIds()) {
  const checks = JSON.parse(readFileSync(join(dir, 'engine-checks.json'), 'utf8'));
  // complete 只在全部组合跑完且没有引擎错误后才写 true，中断或部分结果都不能发布。
  if (checks.complete !== true || !Array.isArray(checks.failures) || checks.failures.length
      || !Array.isArray(checks.results)) {
    throw new Error('引擎对照未完整结束或有运行错误，本轮不发布');
  }
  const variants = checks.scope?.variants;
  if (!Array.isArray(variants)) throw new Error('engine-checks.json 缺少组合列表');
  const pages = new Map();
  for (const row of checks.results) {
    if (row?.level === 'L1') addRow(pages, row, variants, dir);
  }
  for (const page of pages.values()) {
    if (page.results.some((r) => !r)) throw new Error('页面缺少组合：' + page.id);
  }
  const report = { variants, pages: [...pages.values()].sort((a, b) => byCodeUnit(a.id, b.id)) };
  validate(report, expected);
  checkBatch(report, JSON.parse(readFileSync(join(dir, 'engine-batch-report.json'), 'utf8')));
  if (Buffer.byteLength(JSON.stringify(report)) > MAX_REPORT_BYTES) throw new Error('差异摘要过大，超出作业输出容量');
  return report;
}

if (isEntryPoint(import.meta.url)) {
  const [dir, out] = process.argv.slice(2);
  try {
    if (!dir || !out) throw new Error('用法：conformance_report.mjs <对照输出目录> <摘要.json>');
    const report = buildReport(resolve(dir));
    writeFileSync(out, JSON.stringify(report) + '\n');
    const failing = report.pages.filter((p) => p.results.some((c) => Object.keys(c).length));
    console.log('L1 摘要：' + report.pages.length + ' 页 × ' + report.variants.length + ' 组合，有差异 ' + failing.length + ' 页');
    for (const p of failing) console.log('  ' + p.id + ' ' + JSON.stringify(p.results));
  } catch (error) {
    console.error(error.message);
    process.exitCode = 2;
  }
}
