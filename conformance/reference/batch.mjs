#!/usr/bin/env node
// 矩阵批量参考端提取与对照驱动（仅用 Node 内置模块）。
//
// 流程：
// 1. 调用 `fl-conformance matrix` 展开 `conformance/matrix.toml`（core 全量 + pairwise）；
// 2. 逐个组合调用 `conformance/reference/extract.mjs` 产出参考端 L1 JSON 与 L2 PNG；
// 3. 若指定 `--actual <被测目录>`，再调用 `fl-conformance batch` 比对并产出 `ratchet` 结果，
//    若同时指定 `--check-baseline <ratchet.json>`，自动执行 `ratchet check` 守卫。
//
// 用法：
//   node conformance/reference/batch.mjs [--matrix conformance/matrix.toml] [--core-only]
//        [--chrome <可执行文件>] [--out conformance/out/reference]
//        [--actual <被测输出目录>] [--baseline conformance/ratchet.json]
//        [--ratchet-out <结果.json>] [--report-out <报告.json>] [--check-baseline]
//        [--fl-bin <fl-conformance 路径>] [<语料目录或文件> ...]
import { spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const conformanceDir = resolve(here, '..');
const repoRoot = resolve(conformanceDir, '..');
const extractScript = join(here, 'extract.mjs');

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
}

function parseArgs(argv) {
  const opt = {
    matrix: join(conformanceDir, 'matrix.toml'),
    coreOnly: false,
    chrome: process.env.CHROME ?? '',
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
    else if (a === '--out') opt.out = resolve(next());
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
  if (opt.inputs.length === 0) opt.inputs.push(join(conformanceDir, 'corpus', 'smoke'));
  return opt;
}

/**
 * 调用 fl-conformance（优先使用 --fl-bin，否则通过 cargo run 调用）。
 * @param {string} flBin
 * @param {string[]} args
 * @param {boolean} captureStdout
 */
function runFlConformance(flBin, args, captureStdout = false) {
  const cmd = flBin || 'cargo';
  const fullArgs = flBin ? args : ['run', '-q', '-p', 'fl_conformance', '--', ...args];
  return spawnSync(cmd, fullArgs, {
    cwd: repoRoot,
    encoding: 'utf8',
    stdio: captureStdout ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
}

function main() {
  const opt = parseArgs(process.argv.slice(2));

  const matrixArgs = ['matrix', opt.matrix, '--active-dims', '--json'];
  if (opt.coreOnly) matrixArgs.push('--core-only');
  const matRes = runFlConformance(opt.flBin, matrixArgs, true);
  if (matRes.status !== 0) {
    process.exit(matRes.status ?? 1);
  }
  /** @type {Array<{ extract_id: string, viewport: string, device_pixel_ratio: number, font_size_px: number, line_height: string, core: boolean }>} */
  const variants = JSON.parse(matRes.stdout);
  console.log(`矩阵展开得到 ${variants.length} 个有效提取组合（core_only=${opt.coreOnly}）`);

  let extractFailures = 0;
  for (const [idx, v] of variants.entries()) {
    console.log(`\n[${idx + 1}/${variants.length}] 提取组合 ${v.extract_id}${v.core ? '（core）' : ''}`);
    const args = [
      extractScript,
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
    ];
    if (opt.chrome) args.push('--chrome', opt.chrome);
    args.push(...opt.inputs);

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

  const corpusRoot = join(conformanceDir, 'corpus');
  const batchArgs = [
    'batch',
    corpusRoot,
    opt.out,
    opt.actual,
    '--matrix',
    opt.matrix,
    '--active-dims',
  ];
  if (opt.coreOnly) batchArgs.push('--core-only');
  if (existsSync(opt.baseline)) batchArgs.push('--baseline', opt.baseline);
  const ratchetOut = opt.ratchetOut || join(conformanceDir, 'out', 'ratchet-result.json');
  batchArgs.push('--ratchet-out', ratchetOut);
  if (opt.reportOut) batchArgs.push('--report-out', opt.reportOut);

  const batchRes = runFlConformance(opt.flBin, batchArgs, false);
  if (opt.checkBaseline && existsSync(opt.baseline) && existsSync(ratchetOut)) {
    const checkRes = runFlConformance(opt.flBin, ['ratchet', 'check', opt.baseline, ratchetOut], false);
    if (checkRes.status !== 0) {
      process.exit(checkRes.status ?? 1);
    }
  }
  process.exit(batchRes.status ?? 1);
}

main();
