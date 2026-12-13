// 此模块由生成报告和发布 Issue 的两个作业共用。只把用例名与各类差异的计数带出渲染作业。
import { readdirSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { MATRIX_DEFAULTS, formatVariantId } from '../../../conformance/reference/matrix_inject.mjs';

const root = fileURLToPath(new URL('../../../', import.meta.url));
export const corpus = resolve(root, 'conformance/corpus');
export const regressionRoot = resolve(root, 'crates/fl_engine/tests/corpus');
export const SUITES = ['smoke', 'features'];
export const VARIANTS = [
  { viewport: '360x640', dpr: '2', fontSize: '16', lineHeight: 'normal' },
  { viewport: '390x844', dpr: '3', fontSize: '20', lineHeight: '1.5' },
  { viewport: '1920x1080', dpr: '1', fontSize: '14', lineHeight: '2.0' },
];

/** @param {typeof VARIANTS[number]} v @returns {string} */
export function variantId(v) {
  const [vw, vh] = v.viewport.split('x').map(Number);
  return formatVariantId({ ...MATRIX_DEFAULTS, vw, vh, dpr: Number(v.dpr),
    fontSize: Number(v.fontSize), lineHeight: v.lineHeight });
}

/** @param {string} dir @param {string} prefix @returns {string[]} */
function htmlCases(dir, prefix) {
  const files = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const id = prefix + entry.name;
    if (entry.isDirectory()) files.push(...htmlCases(join(dir, entry.name), id + '/'));
    if (entry.isFile() && id.endsWith('.html')) files.push(id);
  }
  return files;
}

/** @returns {string[]} */
export function caseIds() {
  return [
    ...SUITES.flatMap((suite) => htmlCases(join(corpus, suite), suite + '/')),
    ...htmlCases(regressionRoot, 'regression/'),
  ];
}

export const families = new Map([
  ['box_rect', 'geometry'], ['cluster_rect', 'geometry'],
  ['path', 'tree'], ['tag', 'tree'], ['missing_child', 'tree'], ['extra_child', 'tree'],
  ['text_nodes', 'text'], ['clusters', 'text'], ['cluster_offset', 'text'],
]);

/** @typedef {Record<string, number>} Counts */
/** @typedef {{id: string, results: Counts[]}} Page */
/** @typedef {{variants: string[], pages: Page[]}} Report */

/** @param {{status: number|null, stdout: string}|undefined} result @returns {Counts} */
export function mismatchCounts(result) {
  if (result?.status === 0) return {};
  if (result?.status !== 1) throw new Error('渲染或比对工具出错，本轮不发布');
  const items = JSON.parse(result.stdout);
  if (!Array.isArray(items) || !items.length) throw new Error('缺少具体差异');
  const counts = {};
  for (const { kind } of items) {
    // meta 不同表示环境不一致，不能把这一轮当成排版差异。
    if (!families.has(kind)) throw new Error('对照环境不匹配或差异类型未知');
    counts[kind] = (counts[kind] ?? 0) + 1;
  }
  return counts;
}

/** @param {Report} report @param {string[]} expected @returns {void} */
export function validate(report, expected = caseIds()) {
  const remaining = new Set(expected);
  const variants = VARIANTS.map(variantId);
  if (!remaining.size || JSON.stringify(report.variants) !== JSON.stringify(variants)) {
    throw new Error('对照矩阵不完整');
  }
  for (const { id, results } of report.pages) {
    if (!remaining.delete(id) || !/^(smoke|features|regression)\/[\w./-]+\.html$/.test(id)
        || !Array.isArray(results) || results.length !== variants.length) {
      throw new Error('页面重复、未知或缺少变体');
    }
    for (const counts of results) {
      if (!counts || typeof counts !== 'object' || Array.isArray(counts)) throw new Error('变体无结果');
      for (const [kind, n] of Object.entries(counts)) {
        if (!families.has(kind) || !Number.isSafeInteger(n) || n < 1) throw new Error('差异计数无效');
      }
    }
  }
  if (remaining.size) throw new Error('对照漏跑了页面');
}

/** @param {Report} report @param {object} batch @returns {void} */
export function checkBatch(report, batch) {
  const rows = report.pages.filter((p) => !p.id.startsWith('regression/')).flatMap((p) => p.results);
  const failures = rows.filter((counts) => Object.keys(counts).length).length;
  if (batch.case_errors.length || batch.failures.some((f) => f.error != null)
      || batch.total_runs !== rows.length || batch.failed_runs !== failures
      || batch.passed_runs !== rows.length - failures || batch.failures.length !== failures) {
    throw new Error('批量报告有工具错误或与逐页结果不一致，本轮不发布');
  }
}
