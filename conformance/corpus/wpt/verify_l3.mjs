#!/usr/bin/env node
// WPT L3 reftest 子集校验器（Issue #5）。
// 1. 校验 `wpt.json` 清单中的每个 test / reference 文件均存在；
// 2. 用参考端 `extract.mjs` 渲染全部 20 个文件（验证锁定字体无回退）；
// 3. 逐字节比对每对 test.png 与 reference.png（WPT reftest L3 像素完全相等）。
//
// 用法：node conformance/corpus/wpt/verify_l3.mjs [--chrome <路径>] [--out <临时目录>]
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, rmSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const conformanceDir = resolve(here, '..', '..');
const extractScript = join(conformanceDir, 'reference', 'extract.mjs');
const manifest = JSON.parse(readFileSync(join(here, 'wpt.json'), 'utf8'));

let chrome = '';
let outDir = join(conformanceDir, 'out', 'wpt-l3-check');
let keepOut = false;

const argv = process.argv.slice(2);
for (let i = 0; i < argv.length; i++) {
  if (argv[i] === '--chrome' && i + 1 < argv.length) chrome = argv[++i];
  else if (argv[i] === '--out' && i + 1 < argv.length) {
    outDir = resolve(argv[++i]);
    keepOut = true;
  }
}

const files = [];
for (const pair of manifest.pairs) {
  const t = join(here, pair.test);
  const r = join(here, pair.reference);
  if (!existsSync(t) || !existsSync(r)) {
    console.error(`✗ 缺少文件：${pair.suite}/${pair.id}`);
    process.exit(1);
  }
  files.push(t, r);
}

const args = [extractScript, '--out', outDir];
if (chrome) args.push('--chrome', chrome);
args.push(...files);

const res = spawnSync(process.execPath, args, { stdio: 'inherit' });
if (res.status !== 0) {
  process.exit(res.status ?? 1);
}

const variant = 'w360-h640-dpr2-f16-lhnormal';
let failed = 0;
for (const pair of manifest.pairs) {
  const testPng = join(outDir, 'wpt', pair.test.replace(/\.html$/, ''), `${variant}.png`);
  const refPng = join(outDir, 'wpt', pair.reference.replace(/\.html$/, ''), `${variant}.png`);
  const a = readFileSync(testPng);
  const b = readFileSync(refPng);
  if (a.equals(b)) {
    console.log(`✓ L3 像素全等：${pair.suite}/${pair.id}`);
  } else {
    failed++;
    console.error(`✗ L3 像素不一致：${pair.suite}/${pair.id}（${a.length} vs ${b.length} 字节）`);
  }
}

if (!keepOut) {
  rmSync(outDir, { recursive: true, force: true });
}
console.log(`WPT L3 校验：${manifest.pairs.length - failed}/${manifest.pairs.length} 对通过`);
process.exit(failed ? 1 : 0);
