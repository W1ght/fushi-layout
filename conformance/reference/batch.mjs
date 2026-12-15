#!/usr/bin/env node
// 矩阵批量参考端提取与对照驱动（仅用 Node 内置模块）。
//
// 流程：
// 1. 调用 `fl-conformance matrix` 展开 `conformance/matrix.toml`（core 全量 + pairwise）；
// 2. 逐个组合调用 `conformance/reference/extract.mjs` 产出参考端 L1 JSON 与 L2 PNG（7 个维度全部注入，
//    输出文件名即矩阵组合的完整 id）；
// 3. 若指定 `--actual <被测目录>`，再调用 `fl-conformance batch` 比对并产出 `ratchet` 结果，
//    若同时指定 `--check-baseline <ratchet.json>`，自动执行 `ratchet check` 守卫。
//
// 用法：
//   node conformance/reference/batch.mjs [--matrix conformance/matrix.toml] [--core-only]
//        [--chrome <可执行文件>] [--concurrency 1] [--out conformance/out/reference]
//        [--actual <被测输出目录>] [--baseline conformance/ratchet.json]
//        [--ratchet-out <结果.json>] [--report-out <报告.json>] [--check-baseline]
//        [--fl-bin <fl-conformance 路径>] [<语料目录或文件> ...]
//
// 比对范围与提取范围一致：给出的语料目录 / 文件（默认 corpus/smoke）以 `--scope` 传给 batch，
// 只比对这些用例；指定 --actual 时它们必须位于 conformance/corpus/ 下（case_id 相对语料根计算）。
import { spawnSync } from 'node:child_process';
import { existsSync, realpathSync } from 'node:fs';
import { dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { resolveExecutable } from './proc.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const conformanceDir = resolve(here, '..');
const repoRoot = resolve(conformanceDir, '..');
const extractScript = join(here, 'extract.mjs');
const corpusRoot = join(conformanceDir, 'corpus');

/**
 * @typedef {object} BatchOptions
 * @property {string} matrix matrix.toml 绝对路径
 * @property {boolean} coreOnly 只跑 [[core]] 组合
 * @property {string} chrome Chromium 可执行文件（空串表示交给 extract.mjs 自动探测）
 * @property {number} concurrency 每个矩阵组合的并发页面数
 * @property {string} out 参考端输出目录
 * @property {string} actual 被测端输出目录（空串表示只提取、不比对）
 * @property {string} baseline ratchet 基线路径
 * @property {string} ratchetOut 本次 ratchet 结果输出路径（空串用默认值）
 * @property {string} reportOut 批量报告输出路径（空串打印到 stdout）
 * @property {boolean} checkBaseline 比对后执行 ratchet check
 * @property {string} flBin fl-conformance 可执行文件（空串表示 cargo run）
 * @property {string[]} inputs 语料目录或 .html 用例（绝对路径）；提取与比对共用
 */

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
}

/**
 * 解析命令行参数；非法参数以退出码 2 退出。
 * @param {string[]} argv 去掉 node 与脚本路径后的参数
 * @returns {BatchOptions}
 */
export function parseArgs(argv) {
  /** @type {BatchOptions} */
  const opt = {
    matrix: join(conformanceDir, 'matrix.toml'),
    coreOnly: false,
    chrome: process.env.CHROME ?? '',
    // 与引擎对照脚本的默认值一致。#41（并发时纵中横偶发漂移）已按机制修复，可显式传 --concurrency 开并发。
    concurrency: 1,
    out: join(conformanceDir, 'out', 'reference'),
    actual: '',
    baseline: join(conformanceDir, 'ratchet.json'),
    ratchetOut: '',
    reportOut: '',
    checkBaseline: false,
    flBin: '',
    inputs: [],
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) usage(`${a} 缺参数`);
      return argv[++i];
    };
    if (a === '--matrix') opt.matrix = resolve(next());
    else if (a === '--core-only') opt.coreOnly = true;
    else if (a === '--chrome') opt.chrome = next();
    else if (a === '--concurrency') {
      const value = next();
      if (!/^[1-9]\d*$/.test(value) || !Number.isSafeInteger(Number(value))) {
        usage('--concurrency 必须是正整数');
      }
      opt.concurrency = Number(value);
    } else if (a === '--out') opt.out = resolve(next());
    else if (a === '--actual') opt.actual = resolve(next());
    else if (a === '--baseline') opt.baseline = resolve(next());
    else if (a === '--ratchet-out') opt.ratchetOut = resolve(next());
    else if (a === '--report-out') opt.reportOut = resolve(next());
    else if (a === '--check-baseline') opt.checkBaseline = true;
    else if (a === '--fl-bin') opt.flBin = resolve(next());
    else if (a.startsWith('--')) usage(`未知参数 ${a}`);
    else opt.inputs.push(resolve(a));
  }
  if (!existsSync(opt.matrix)) usage(`找不到矩阵配置：${opt.matrix}`);
  if (opt.inputs.length === 0) opt.inputs.push(join(corpusRoot, 'smoke'));
  if (opt.actual) {
    for (const input of opt.inputs) {
      if (!isInsideCorpus(input)) usage(`指定 --actual 时语料输入必须位于 ${corpusRoot} 下：${input}`);
    }
  }
  return opt;
}

/**
 * 路径是否位于语料根目录内（含根目录本身）。存在时按 realpath 比较。
 * @param {string} p 绝对路径
 * @param {string} [root] 语料根目录
 * @returns {boolean}
 */
export function isInsideCorpus(p, root = corpusRoot) {
  /** @param {string} x @returns {string} */
  const real = (x) => (existsSync(x) ? realpathSync(x) : x);
  const rel = relative(real(root), real(p));
  return !rel.startsWith('..') && !isAbsolute(rel);
}

/**
 * 构造 `fl-conformance batch` 参数：比对范围用 `--scope` 限定为与提取相同的输入。
 * @param {BatchOptions} opt
 * @param {string} ratchetOut 本次 ratchet 结果输出路径
 * @param {boolean} hasBaseline 基线文件是否存在
 * @returns {string[]}
 */
export function buildBatchArgs(opt, ratchetOut, hasBaseline) {
  // 提取器注入全部 7 个维度，参考答案按完整组合 id 落盘，比对也按完整 id（不用 --active-dims 的 4 维去重）。
  const args = ['batch', corpusRoot, opt.out, opt.actual, '--matrix', opt.matrix];
  if (opt.coreOnly) args.push('--core-only');
  for (const input of opt.inputs) args.push('--scope', input);
  if (hasBaseline) args.push('--baseline', opt.baseline);
  args.push('--ratchet-out', ratchetOut);
  if (opt.reportOut) args.push('--report-out', opt.reportOut);
  return args;
}

/**
 * `fl-conformance matrix --json` 展开出的一个矩阵组合（只列提取需要的字段）。
 * @typedef {object} MatrixVariant
 * @property {string} id 完整组合 id（与 extract.mjs 输出的 variant 一致）
 * @property {string} viewport
 * @property {number} device_pixel_ratio
 * @property {number} font_size_px
 * @property {string} line_height
 * @property {string} writing_mode
 * @property {string} theme
 * @property {number} ui_scale
 * @property {boolean} core
 */

/**
 * 构造单个矩阵组合的 extract.mjs 参数：7 个维度全部传入。
 * @param {MatrixVariant} v
 * @param {BatchOptions} opt
 * @returns {string[]}
 */
export function buildExtractArgs(v, opt) {
  const args = [
    extractScript,
    '--concurrency',
    String(opt.concurrency),
    '--out',
    opt.out,
    '--viewport',
    v.viewport,
    '--dpr',
    String(v.device_pixel_ratio),
    '--font-size',
    String(v.font_size_px),
    '--line-height',
    v.line_height,
    '--writing-mode',
    v.writing_mode,
    '--theme',
    v.theme,
    '--ui-scale',
    String(v.ui_scale),
  ];
  if (opt.chrome) args.push('--chrome', opt.chrome);
  args.push(...opt.inputs);
  return args;
}

/**
 * 调用 fl-conformance（优先使用 --fl-bin，否则通过 cargo run 调用）。
 * @param {string} flBin
 * @param {string[]} args
 * @param {boolean} [captureStdout]
 * @returns {import('node:child_process').SpawnSyncReturns<string>}
 */
function runFlConformance(flBin, args, captureStdout = false) {
  const cmd = flBin || resolveExecutable('cargo');
  const fullArgs = flBin ? args : ['run', '-q', '-p', 'fl_conformance', '--', ...args];
  return spawnSync(cmd, fullArgs, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: captureStdout ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}

/**
 * 入口：展开矩阵 → 逐组合提取参考端 → （可选）批量比对与 ratchet 守卫；以退出码结束进程。
 * @returns {void}
 */
function main() {
  const opt = parseArgs(process.argv.slice(2));

  const matrixArgs = ['matrix', opt.matrix, '--json'];
  if (opt.coreOnly) matrixArgs.push('--core-only');
  const matRes = runFlConformance(opt.flBin, matrixArgs, true);
  if (matRes.status !== 0) {
    process.exit(matRes.status ?? 1);
  }
  /** @type {MatrixVariant[]} */
  const variants = JSON.parse(matRes.stdout);
  console.log(`矩阵展开得到 ${variants.length} 个有效提取组合（core_only=${opt.coreOnly}）`);

  let extractFailures = 0;
  for (const [idx, v] of variants.entries()) {
    console.log(`\n[${idx + 1}/${variants.length}] 提取组合 ${v.id}${v.core ? '（core）' : ''}`);
    const args = buildExtractArgs(v, opt);

    const res = spawnSync(process.execPath, args, { cwd: repoRoot, stdio: 'inherit' });
    if (res.status !== 0) {
      extractFailures++;
    }
  }

  if (extractFailures > 0) {
    console.error(`\n✗ ${extractFailures}/${variants.length} 个矩阵组合提取失败`);
    process.exit(1);
  }
  console.log(`\n✓ 全部 ${variants.length} 个矩阵组合参考端提取完成`);

  if (!opt.actual) {
    process.exit(0);
  }

  const ratchetOut = opt.ratchetOut || join(conformanceDir, 'out', 'ratchet-result.json');
  const batchArgs = buildBatchArgs(opt, ratchetOut, existsSync(opt.baseline));

  const batchRes = runFlConformance(opt.flBin, batchArgs, false);
  if (opt.checkBaseline && existsSync(opt.baseline) && existsSync(ratchetOut)) {
    const checkRes = runFlConformance(opt.flBin, ['ratchet', 'check', opt.baseline, ratchetOut], false);
    if (checkRes.status !== 0) {
      process.exit(checkRes.status ?? 1);
    }
  }
  process.exit(batchRes.status ?? 1);
}

/**
 * 本模块是否作为入口脚本运行（被测试 import 时不跑 main）。
 * @returns {boolean}
 */
function isEntryPoint() {
  if (!process.argv[1]) return false;
  /** @param {string} p @returns {string} */
  const norm = (p) => {
    const real = realpathSync(p);
    return process.platform === 'win32' ? real.toLowerCase() : real;
  };
  return norm(resolve(process.argv[1])) === norm(fileURLToPath(import.meta.url));
}

if (isEntryPoint()) main();
