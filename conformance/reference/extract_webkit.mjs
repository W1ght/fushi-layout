#!/usr/bin/env node
// 第二参考端提取器（WebKit，经 Playwright WebKit 驱动，Issue #4）。
// 输出与 Chromium 参考端（extract.mjs）同构的 fl-tree/1 L1 JSON 与 L2 PNG，供 compare_refs.mjs
// 找出双参考引擎分歧，交 conformance/divergences.toml 按 GOVERNANCE.md 裁定。
// 命令行、矩阵注入、用例收集、case_id、fl-tree 提取脚本与输出写出都复用 common.mjs /
// matrix_inject.mjs，与 Chromium 端是同一份实现。
//
// 依赖（按需安装，不写进仓库；Playwright 为 Apache-2.0 许可）：
//   npm install --no-save playwright && npx playwright install webkit
//
// 用法：
//   node conformance/reference/extract_webkit.mjs [--out conformance/out/reference-webkit]
//        [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//        [--writing-mode horizontal-tb|vertical-rl|vertical-lr] [--theme light|dark|sepia]
//        [--ui-scale 1] [--timeout 30000]
//        <用例.html | 目录> ...
// 退出码：0 全部成功；1 有用例失败；2 用法错误或缺 Playwright。
//
// 判定为失败的情况（宁可红）：
// - 字体回退守卫（font_coverage.mjs 静态模型）发现任何文字会落到锁定字体之外；
// - 字体加载失败；
// - 页面尝试发起 http/https 等外网请求（load 前后均检查）。
import { dirname, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  ALLOWED_LOCAL_SCHEMES,
  EXTRACT_JS,
  FONT_ERRORS_JS,
  assertNoBlockedRequests,
  buildDump,
  collectCases,
  isEntryPoint,
  matrixCliDefaults,
  matrixSetters,
  matrixVariant,
  parseCli,
  resolveCaseId,
  usage,
  validateMatrixCli,
  writeReference,
} from './common.mjs';
import { PAGE_FONT_REPORT_JS, findFontProblems, loadLockedCoverage } from './font_coverage.mjs';
import { buildMatrixInjectScript } from './matrix_inject.mjs';
import { SETTLE_JS } from './steps.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const FONTS_CSS = resolve(here, '..', 'fonts', 'fonts.css');

// WebKit 可能在首批字体就绪后才发现缺字并加载下一层字体。字素和伪元素的读取本身也会触发布局。
// 在同一次求值中检查整个回退链已稳定并返回报告，避免检查与取样之间又开始加载。
// waitForFunction 使用 context.setDefaultTimeout 设置的用例超时，失败或未声明的字体仍由守卫报错。
const STABLE_FONT_REPORT_JS = `(() => {
  const before = [...document.fonts].map((face) => face.status);
  const report = ${PAGE_FONT_REPORT_JS};
  if (document.fonts.status !== 'loaded' || report.faces.length !== before.length ||
      report.faces.some((f, i) => f.status === 'loading' || f.status !== before[i])) return false;
  return report;
})()`;

/**
 * @typedef {import('./common.mjs').MatrixCliOptions & { timeout: number }} WebKitOptions
 */

/**
 * @param {string[]} argv
 * @returns {WebKitOptions}
 */
function parseArgs(argv) {
  /** @type {WebKitOptions} */
  const opt = { ...matrixCliDefaults(resolve(here, '..', 'out', 'reference-webkit')), timeout: 30000 };
  const setters = {
    ...matrixSetters(opt),
    '--timeout': (v) => {
      opt.timeout = Number(v);
    },
  };
  try {
    parseCli(argv, opt, setters);
    validateMatrixCli(opt);
    if (!Number.isInteger(opt.timeout) || opt.timeout < 1000) {
      throw new Error('--timeout 必须是不少于 1000 的整数（毫秒）');
    }
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  return opt;
}

/** @returns {Promise<import('playwright').BrowserType>} */
async function loadPlaywrightWebKit() {
  for (const mod of ['playwright', 'playwright-core']) {
    try {
      const pw = await import(mod);
      if (pw.webkit) return pw.webkit;
    } catch {
      // 尝试下一个可选包名。
    }
  }
  return usage('未检测到 Playwright WebKit。请先安装：\n  npm install --no-save playwright && npx playwright install webkit');
}

/**
 * 字体守卫：加载失败或静态模型判定会回退到系统字体即抛错。
 * @param {import('playwright').Page} page
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @returns {Promise<void>}
 */
export async function assertLockedFonts(page, coverage) {
  await page.evaluate(SETTLE_JS);
  const handle = await page.waitForFunction(STABLE_FONT_REPORT_JS);
  const report = /** @type {import('./font_coverage.mjs').PageFontReport} */ (await handle.jsonValue());
  await handle.dispose();
  const fontErrors = /** @type {string[]} */ (await page.evaluate(FONT_ERRORS_JS));
  const problems = findFontProblems(report, coverage);
  if (fontErrors.length || problems.length) {
    const shown = problems.slice(0, 10).join('；');
    const more = problems.length > 10 ? `……共 ${problems.length} 处` : '';
    throw new Error(
      `字体不确定：加载失败 [${fontErrors.join(', ')}]；回退到系统字体 [${shown}${more}]。先跑 node conformance/fonts/fetch_fonts.mjs，并检查用例的 font-family。`,
    );
  }
}

/**
 * 提取单个用例。
 * @param {import('playwright').Browser} browser
 * @param {string} file
 * @param {{ engine: string, variant: string, injectScript: string, out: string, vw: number, vh: number, dpr: number, timeout: number }} ctx
 * @param {import('./font_coverage.mjs').Coverage} coverage
 * @returns {Promise<string>}
 */
async function extractCase(browser, file, ctx, coverage) {
  const caseId = resolveCaseId(file);
  const context = await browser.newContext({
    viewport: { width: ctx.vw, height: ctx.vh },
    deviceScaleFactor: ctx.dpr,
  });
  try {
    context.setDefaultTimeout(ctx.timeout);
    await context.addInitScript({ content: ctx.injectScript });
    /** @type {string[]} */
    const blockedUrls = [];
    await context.route(
      (url) => !ALLOWED_LOCAL_SCHEMES.test(url.href),
      (route) => {
        blockedUrls.push(route.request().url());
        return route.abort('blockedbyclient');
      },
    );
    const page = await context.newPage();
    await page.goto(pathToFileURL(file).href, { waitUntil: 'load' });
    assertNoBlockedRequests(blockedUrls, 'load 前');

    await assertLockedFonts(page, coverage);
    const root = JSON.parse(/** @type {string} */ (await page.evaluate(EXTRACT_JS)));
    const dump = buildDump({ ...ctx, caseId }, root);
    const png = await page.screenshot({ type: 'png' });
    assertNoBlockedRequests(blockedUrls, 'load 后');
    const outBase = writeReference(ctx.out, dump, png);
    return `✓ ${caseId} → ${relative(process.cwd(), outBase)}.json`;
  } finally {
    await context.close();
  }
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  /** @type {string[]} */
  let cases = [];
  try {
    cases = collectCases(opt.inputs);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  if (cases.length === 0) usage('没有找到任何 .html 用例');
  const coverage = loadLockedCoverage(FONTS_CSS);
  const webkit = await loadPlaywrightWebKit();
  const { vw, vh, variant } = matrixVariant(opt);
  const injectScript = buildMatrixInjectScript(opt);

  const browser = await webkit.launch({ headless: true, timeout: opt.timeout });
  const engine = `webkit/${browser.version()}`;
  const ctx = { engine, variant, injectScript, out: opt.out, vw, vh, dpr: opt.dpr, timeout: opt.timeout };
  let failures = 0;
  try {
    for (const file of cases) {
      try {
        console.log(await extractCase(browser, file, ctx, coverage));
      } catch (e) {
        failures++;
        console.error(`✗ ${resolveCaseId(file)}：${e instanceof Error ? e.message : String(e)}`);
      }
    }
  } finally {
    await browser.close();
  }

  console.log(`${cases.length - failures}/${cases.length} 个用例成功（${engine}，variant ${variant}）`);
  process.exit(failures ? 1 : 0);
}

if (isEntryPoint(import.meta.url)) {
  await main();
}
