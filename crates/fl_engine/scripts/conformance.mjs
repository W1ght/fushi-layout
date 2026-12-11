#!/usr/bin/env node
// fl_engine 对照脚本：参考端提取 → 引擎渲染 → L1 比对 → 按格子汇总成 ratchet 结果。
//
// 用法（仓库根目录执行）：
//   node crates/fl_engine/scripts/conformance.mjs --chrome <chrome-headless-shell>
//        [--extractor conformance/reference/extract.mjs] [--reference conformance/out/reference]
//        [--matrix-injection layer|style-element|none] [--hyphen-data <dir>]
//        [--skip-extract] [--results conformance/out/engine-results.json]
//
// 矩阵注入方式必须与生成参考答案的提取器一致（见 crates/fl_engine/README.md）：
//   layer          main 的 extract.mjs（#22 合入后）：adoptedStyleSheets 里的 `@layer __fl_matrix_base { :where(html) {…} }`
//   style-element  在 <head> 最前插入普通 <style>html{…}</style>（#22 之前 main 提取器的本意）
//   none           参考端没有注入（#22 之前 main 提取器在 Chromium 160 上 DOMContentLoaded 监听不触发时的实际情况）
// --hyphen-data 缺省取 <chrome 所在目录>/hyphen-data（Chromium 自带的 hyph-*.hyb）；不存在则不做自动断字。
//
// 退出码：0 全部通过；1 有用例不一致；2 用法 / 前置条件错误。

import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const corpus = join(repo, 'conformance', 'corpus');
const SUITES = ['smoke', 'engine'];
const VARIANTS = [
  { viewport: '360x640', dpr: '2', fontSize: '16', lineHeight: 'normal' },
  { viewport: '390x844', dpr: '3', fontSize: '20', lineHeight: '1.5' },
  { viewport: '1920x1080', dpr: '1', fontSize: '14', lineHeight: '2.0' },
];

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
    else if (a === '--skip-extract') opt.skipExtract = true;
    else if (a === '--results') opt.results = resolve(next());
    else fail(`未知参数 ${a}`);
  }
  if (!['layer', 'style-element', 'none'].includes(opt.injection)) fail(`--matrix-injection 取值无效：${opt.injection}`);
  if (!opt.skipExtract && !opt.chrome) fail('需要 --chrome（或 --skip-extract 复用已有参考答案）');
  if (!opt.hyphenData && opt.chrome) {
    const d = join(dirname(opt.chrome), 'hyphen-data');
    if (existsSync(d)) opt.hyphenData = d;
  }
  return opt;
}

function listCases() {
  const out = [];
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort()) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else if (name.endsWith('.html')) out.push(relative(corpus, p).split(sep).join('/'));
    }
  };
  for (const s of SUITES) if (existsSync(join(corpus, s))) walk(join(corpus, s));
  return out;
}

function variantId(v) {
  const [w, h] = v.viewport.split('x');
  return `w${w}-h${h}-dpr${v.dpr}-f${v.fontSize}-lh${v.lineHeight}`;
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

const cases = listCases();
const outRoot = join(repo, 'conformance', 'out', 'engine');
const results = [];
for (const v of VARIANTS) {
  const vid = variantId(v);
  if (!opt.skipExtract) {
    const r = run('node', [
      opt.extractor, '--chrome', opt.chrome, '--out', opt.reference,
      '--viewport', v.viewport, '--dpr', v.dpr, '--font-size', v.fontSize, '--line-height', v.lineHeight,
      ...SUITES.map((s) => join(corpus, s)),
    ]);
    if (r.status !== 0) fail(`参考端提取失败（${vid}，退出码 ${r.status}）`);
  }
  for (const id of cases) {
    const base = id.replace(/\.html$/, '');
    const ref = join(opt.reference, base, `${vid}.json`);
    if (!existsSync(ref)) fail(`缺参考答案 ${relative(repo, ref)}`);
    const act = join(outRoot, base, `${vid}.json`);
    mkdirSync(dirname(act), { recursive: true });
    const args = [
      join(corpus, id), '--case-id', id, '--viewport', v.viewport, '--dpr', v.dpr,
      '--font-size', v.fontSize, '--line-height', v.lineHeight, '--matrix-injection', opt.injection,
      '--out', act,
    ];
    if (opt.hyphenData) args.push('--hyphen-data', opt.hyphenData);
    const e = run(engine, args, true);
    if (e.status !== 0) fail(`引擎失败 ${id} ${vid}：${e.stderr}`);
    const d = run(differ, ['diff', ref, act], true);
    const pass = d.status === 0;
    if (!pass) writeFileSync(join(outRoot, base, `${vid}.diff`), d.stdout + d.stderr);
    results.push({ case: base, variant: vid, pass });
    console.log(`${pass ? 'PASS' : 'FAIL'} ${base} ${vid}`);
  }
}

// 汇总：每个变体的通过数 + 按格子的 ratchet 结果（基线里所有格子都出现，未映射的为 0/0）。
for (const v of VARIANTS) {
  const vid = variantId(v);
  const rs = results.filter((r) => r.variant === vid);
  console.log(`${vid}: ${rs.filter((r) => r.pass).length}/${rs.length}`);
}
const mapping = JSON.parse(readFileSync(join(here, 'cells.json'), 'utf8'));
const baseline = JSON.parse(readFileSync(join(repo, 'conformance', 'ratchet.json'), 'utf8'));
const cells = {};
for (const key of Object.keys(baseline.cells)) cells[key] = { pass: 0, total: 0 };
for (const r of results) {
  for (const key of mapping[r.case] ?? []) {
    if (!cells[key]) fail(`cells.json 引用了 ratchet.json 里没有的格子 ${key}`);
    cells[key].total += 1;
    if (r.pass) cells[key].pass += 1;
  }
}
mkdirSync(dirname(opt.results), { recursive: true });
writeFileSync(opt.results, JSON.stringify({ cells }, null, 2) + '\n');
const passed = results.filter((r) => r.pass).length;
console.log(`总计 ${passed}/${results.length}；ratchet 结果写入 ${relative(repo, opt.results)}`);
process.exit(passed === results.length ? 0 : 1);
