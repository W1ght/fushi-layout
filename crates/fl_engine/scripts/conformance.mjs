#!/usr/bin/env node
// fl_engine 对照脚本：参考端提取 → 引擎渲染 → L1 比对 → 按格子汇总成 ratchet 结果。
//
// 用法（仓库根目录执行）：
//   node crates/fl_engine/scripts/conformance.mjs --chrome <chrome-headless-shell>
//        [--extractor conformance/reference/extract.mjs] [--reference conformance/out/reference]
//        [--matrix-injection layer|style-element|none] [--hyphen-data <dir>]
//        [--concurrency 1] [--skip-extract] [--results conformance/out/engine-results.json]
//
// 用例分两组：
//   语料      conformance/corpus 下的 smoke/ 与 features/：按用例的 <meta name="fl-features"> 计入 ratchet 格子，
//             格子汇总交给 `fl-conformance batch`（与批量对照同一套映射规则，不另设映射表）；
//   回归语料  crates/fl_engine/tests/corpus：引擎机制的最小回归用例，不对应任何格子、不计入 ratchet，
//             参考端用 extract.mjs 的 --case-root 指向该目录提取，答案写在 <reference>/fl_engine-regression/。
//
// 矩阵注入方式必须与生成参考答案的提取器一致（见 crates/fl_engine/README.md）：
//   layer          main 的 extract.mjs（#22 合入后）：adoptedStyleSheets 里的 `@layer __fl_matrix_base { :where(html) {…} }`
//   style-element  在 <head> 最前插入普通 <style>html{…}</style>（#22 之前 main 提取器的本意）
//   none           参考端没有注入（#22 之前 main 提取器在 Chromium 160 上 DOMContentLoaded 监听不触发时的实际情况）
// --hyphen-data 缺省取 <chrome 所在目录>/hyphen-data（Chromium 自带的 hyph-*.hyb）；不存在则不做自动断字。
// --concurrency 传给提取器，默认 1：提取器多路并发时参考答案偶发不稳定（见 README「已知问题」），对照先串行提取。
//
// 退出码：0 全部通过；1 有用例不一致（或引擎对该用例报错）；2 用法 / 前置条件错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { formatVariantId } from '../../../conformance/reference/matrix_inject.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const corpus = join(repo, 'conformance', 'corpus');
const regressionRoot = join(repo, 'crates', 'fl_engine', 'tests', 'corpus');
/** 计入 ratchet 格子的语料子目录。 */
const SUITES = ['smoke', 'features'];
const VARIANTS = [
  { viewport: '360x640', dpr: '2', fontSize: '16', lineHeight: 'normal' },
  { viewport: '390x844', dpr: '3', fontSize: '20', lineHeight: '1.5' },
  { viewport: '1920x1080', dpr: '1', fontSize: '14', lineHeight: '2.0' },
];

/** @param {string} msg @returns {never} */
function fail(msg) {
  console.error(msg);
  process.exit(2);
}

function parseArgs(argv) {
  const opt = {
    chrome: null,
    extractor: join(repo, 'conformance', 'reference', 'extract.mjs'),
    reference: join(repo, 'conformance', 'out', 'reference'),
    injection: 'layer',
    hyphenData: null,
    concurrency: '1',
    skipExtract: false,
    results: join(repo, 'conformance', 'out', 'engine-results.json'),
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺参数`);
    if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--extractor') opt.extractor = resolve(next());
    else if (a === '--reference') opt.reference = resolve(next());
    else if (a === '--matrix-injection') opt.injection = next();
    else if (a === '--hyphen-data') opt.hyphenData = resolve(next());
    else if (a === '--concurrency') opt.concurrency = next();
    else if (a === '--skip-extract') opt.skipExtract = true;
    else if (a === '--results') opt.results = resolve(next());
    else fail(`未知参数 ${a}`);
  }
  if (!['layer', 'style-element', 'none'].includes(opt.injection)) fail(`--matrix-injection 取值无效：${opt.injection}`);
  if (!/^[1-9]\d*$/.test(opt.concurrency)) fail(`--concurrency 必须是正整数：${opt.concurrency}`);
  if (!opt.skipExtract && !opt.chrome) fail('需要 --chrome（或 --skip-extract 复用已有参考答案）');
  if (!opt.hyphenData && opt.chrome) {
    const d = join(dirname(opt.chrome), 'hyphen-data');
    if (existsSync(d)) opt.hyphenData = d;
  }
  return opt;
}

/** 列出 root 下（限 dirs 子目录）全部 .html，返回相对 root 的 POSIX 路径。 */
function listCases(root, dirs) {
  const out = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else if (name.endsWith('.html')) out.push(relative(root, p).split(sep).join('/'));
    }
  };
  for (const d of dirs) if (existsSync(d)) walk(d);
  return out;
}

function variantId(v) {
  const [vw, vh] = v.viewport.split('x').map(Number);
  return formatVariantId({
    vw,
    vh,
    dpr: Number(v.dpr),
    fontSize: Number(v.fontSize),
    lineHeight: v.lineHeight,
    writingMode: 'horizontal-tb',
    theme: 'light',
    uiScale: 1,
  });
}

function run(cmd, args, quiet = false) {
  const r = spawnSync(cmd, args, { cwd: repo, encoding: 'utf8', stdio: quiet ? 'pipe' : 'inherit' });
  if (r.error) fail(`${cmd} 启动失败：${r.error.message}`);
  return r;
}

const opt = parseArgs(process.argv.slice(2));
const exe = process.platform === 'win32' ? '.exe' : '';
if (run('cargo', ['build', '--release', '-q', '-p', 'fl_engine', '-p', 'fl_conformance']).status !== 0) fail('cargo build 失败');
const engine = join(repo, 'target', 'release', `fl-engine${exe}`);
const differ = join(repo, 'target', 'release', `fl-conformance${exe}`);
if (!existsSync(join(repo, 'conformance', 'fonts', 'files'))) fail('缺锁定字体：先跑 node conformance/fonts/fetch_fonts.mjs');

const groups = [
  {
    name: '语料（smoke + features）',
    root: corpus,
    inputs: SUITES.map((s) => join(corpus, s)),
    caseRootArgs: [],
    reference: opt.reference,
    out: join(repo, 'conformance', 'out', 'engine'),
  },
  {
    name: '引擎回归语料',
    root: regressionRoot,
    inputs: [regressionRoot],
    caseRootArgs: ['--case-root', regressionRoot],
    reference: join(opt.reference, 'fl_engine-regression'),
    out: join(repo, 'conformance', 'out', 'engine-regression'),
  },
];
for (const g of groups) {
  g.cases = listCases(g.root, g.inputs);
  if (g.cases.length === 0) fail(`${g.name} 没有用例`);
}

const results = [];
for (const v of VARIANTS) {
  const vid = variantId(v);
  for (const g of groups) {
    if (!opt.skipExtract) {
      const r = run('node', [
        opt.extractor, '--chrome', opt.chrome, '--out', g.reference, ...g.caseRootArgs,
        '--concurrency', opt.concurrency,
        '--viewport', v.viewport, '--dpr', v.dpr, '--font-size', v.fontSize, '--line-height', v.lineHeight,
        ...g.inputs,
      ]);
      if (r.status !== 0) fail(`参考端提取失败（${g.name}，${vid}，退出码 ${r.status}）`);
    }
    for (const id of g.cases) {
      const base = id.replace(/\.html$/, '');
      const ref = join(g.reference, base, `${vid}.json`);
      if (!existsSync(ref)) fail(`缺参考答案 ${relative(repo, ref)}`);
      const act = join(g.out, base, `${vid}.json`);
      mkdirSync(dirname(act), { recursive: true });
      const args = [
        join(g.root, id), '--case-id', id, '--viewport', v.viewport, '--dpr', v.dpr,
        '--font-size', v.fontSize, '--line-height', v.lineHeight, '--matrix-injection', opt.injection,
        '--out', act,
      ];
      if (opt.hyphenData) args.push('--hyphen-data', opt.hyphenData);
      const e = run(engine, args, true);
      let pass = false;
      if (e.status !== 0) {
        // 引擎对单个用例报错只记为该用例失败，不中止整轮对照。
        writeFileSync(join(g.out, base, `${vid}.diff`), `引擎报错（退出码 ${e.status}）：\n${e.stderr}`);
      } else {
        const d = run(differ, ['diff', ref, act], true);
        pass = d.status === 0;
        if (!pass) writeFileSync(join(g.out, base, `${vid}.diff`), d.stdout + d.stderr);
      }
      results.push({ group: g.name, case: base, variant: vid, pass });
      console.log(`${pass ? 'PASS' : 'FAIL'} ${g === groups[1] ? 'regression/' : ''}${base} ${vid}`);
    }
  }
}

// 汇总：每组 × 每个变体的通过数。
for (const g of groups) {
  for (const v of VARIANTS) {
    const vid = variantId(v);
    const rs = results.filter((r) => r.group === g.name && r.variant === vid);
    console.log(`${g.name} ${vid}: ${rs.filter((r) => r.pass).length}/${rs.length}`);
  }
}

// ratchet 结果：语料组交给 fl-conformance batch 按 fl-features 汇总（回归语料不计入格子）。
mkdirSync(dirname(opt.results), { recursive: true });
const batchArgs = ['batch', corpus, opt.reference, groups[0].out];
for (const v of VARIANTS) batchArgs.push('--variant', variantId(v));
for (const s of SUITES) batchArgs.push('--scope', join(corpus, s));
// 带上基线：结果里列出基线全部格子（未覆盖的为 0/0），可直接 ratchet check / bump。
batchArgs.push('--baseline', join(repo, 'conformance', 'ratchet.json'));
batchArgs.push('--ratchet-out', opt.results, '--report-out', join(dirname(opt.results), 'engine-batch-report.json'));
const b = run(differ, batchArgs, true);
if (b.status !== 0 && b.status !== 1) fail(`fl-conformance batch 失败（退出码 ${b.status}）：${b.stderr}`);

const passed = results.filter((r) => r.pass).length;
console.log(`总计 ${passed}/${results.length}；ratchet 结果写入 ${relative(repo, opt.results)}`);
process.exit(passed === results.length ? 0 : 1);
