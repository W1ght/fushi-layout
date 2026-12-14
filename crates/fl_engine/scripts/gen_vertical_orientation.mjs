#!/usr/bin/env node
// 由 Unicode 字符数据库 VerticalOrientation.txt（UAX #50）生成 src/vertical_orientation.rs。
//
// 用法（只用 Node 内置模块）：
//   curl -sSfLO https://www.unicode.org/Public/17.0.0/ucd/VerticalOrientation.txt
//   node crates/fl_engine/scripts/gen_vertical_orientation.mjs VerticalOrientation.txt \
//        > crates/fl_engine/src/vertical_orientation.rs
//
// 版本固定为 Unicode 17.0.0（Chromium 160 内置 ICU 的数据版本），sha256 不符直接失败，
// 防止换了数据却没改版本说明。

import { lstatSync, readFileSync } from 'node:fs';
import { createHash } from 'node:crypto';

const EXPECTED_VERSION = '17.0.0';
const EXPECTED_SHA256 = 'dcef09c3fb24d356b042569c328ec341efc5b53447700d799f2fb4834c3cd3cd';

// 下载步骤固定文件名。其他位置的输入通过标准输入提供，命令行不解释为任意路径。
const input = 'VerticalOrientation.txt';
const mode = process.argv[2];
if (process.argv.length !== 3 || (mode !== input && mode !== '-')) {
  console.error('用法：gen_vertical_orientation.mjs VerticalOrientation.txt 或 -（标准输入）');
  process.exit(2);
}
if (mode === input && !lstatSync(input, { throwIfNoEntry: false })?.isFile()) {
  console.error('当前目录需要普通文件 VerticalOrientation.txt');
  process.exit(1);
}
const raw = readFileSync(mode === '-' ? 0 : input);
const sha = createHash('sha256').update(raw).digest('hex');
if (sha !== EXPECTED_SHA256) {
  console.error(`sha256 不符（期望 Unicode ${EXPECTED_VERSION} 的 ${EXPECTED_SHA256}）`);
  process.exit(1);
}
const text = raw.toString('utf8');
if (!text.startsWith(`# VerticalOrientation-${EXPECTED_VERSION}.txt`)) {
  console.error(`文件头不是 VerticalOrientation-${EXPECTED_VERSION}.txt`);
  process.exit(1);
}

/** @type {Array<[number, number, string]>} */
const ranges = [];
for (const line of text.split('\n')) {
  const body = line.split('#')[0].trim();
  if (!body) continue;
  const [cps, vo] = body.split(';').map((s) => s.trim());
  const [a, b] = cps.split('..');
  const start = parseInt(a, 16);
  const end = b === undefined ? start : parseInt(b, 16);
  // @missing 默认值为 R；表里只保留非 R 区间。
  if (vo === 'R') continue;
  ranges.push([start, end, vo]);
}
ranges.sort((x, y) => x[0] - y[0]);
/** @type {Array<[number, number, string]>} */
const merged = [];
for (const r of ranges) {
  const last = merged[merged.length - 1];
  if (last && last[2] === r[2] && last[1] + 1 === r[0]) last[1] = r[1];
  else merged.push([...r]);
}

const hex = (n) => `0x${n.toString(16).toUpperCase().padStart(4, '0')}`;
const variant = { U: 'Upright', Tu: 'TransformedUpright', Tr: 'TransformedRotated' };
const out = [];
out.push('//! UAX #50 `Vertical_Orientation` 属性表（自动生成，勿手改）。');
out.push('//!');
out.push(`//! 来源：Unicode ${EXPECTED_VERSION} \`VerticalOrientation.txt\`（sha256 \`${EXPECTED_SHA256}\`），`);
out.push('//! 生成器：`crates/fl_engine/scripts/gen_vertical_orientation.mjs`。表外码位取默认值 `R`。');
out.push('');
out.push('/// UAX #50 竖排方向值。');
out.push('#[derive(Debug, Clone, Copy, PartialEq, Eq)]');
out.push('pub enum VerticalOrientation {');
out.push('    /// `R`：侧转 90°。');
out.push('    Rotated,');
out.push('    /// `U`：直立。');
out.push('    Upright,');
out.push('    /// `Tu`：直立，若字体有竖排变体则用变体。');
out.push('    TransformedUpright,');
out.push('    /// `Tr`：若字体有竖排变体则用变体，否则侧转。');
out.push('    TransformedRotated,');
out.push('}');
out.push('');
out.push('/// 按码位二分查找 UAX #50 值。');
out.push('pub fn vertical_orientation(ch: char) -> VerticalOrientation {');
out.push('    let cp = ch as u32;');
out.push('    match VO_TABLE.binary_search_by(|&(start, end, _)| {');
out.push('        if end < cp {');
out.push('            core::cmp::Ordering::Less');
out.push('        } else if start > cp {');
out.push('            core::cmp::Ordering::Greater');
out.push('        } else {');
out.push('            core::cmp::Ordering::Equal');
out.push('        }');
out.push('    }) {');
out.push('        Ok(i) => VO_TABLE[i].2,');
out.push('        Err(_) => VerticalOrientation::Rotated,');
out.push('    }');
out.push('}');
out.push('');
out.push('use VerticalOrientation::{TransformedRotated as Tr, TransformedUpright as Tu, Upright as U};');
out.push('');
out.push(`static VO_TABLE: [(u32, u32, VerticalOrientation); ${merged.length}] = [`);
const short = { U: 'U', Tu: 'Tu', Tr: 'Tr' };
for (const [a, b, vo] of merged) out.push(`    (${hex(a)}, ${hex(b)}, ${short[vo]}),`);
out.push('];');
void variant;
process.stdout.write(out.join('\n') + '\n');
