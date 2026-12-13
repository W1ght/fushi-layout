#!/usr/bin/env node
// 生成 src/greek_upper_data.rs：希腊字母 → 大写基字母 + 附标标志，供 `lang="el"` 大写
// （ICU `GreekUpper`，Chromium `text-transform: uppercase` 实际走的算法）查表。
//
// 用法（只用 Node 内置模块）：
//   node crates/fl_engine/scripts/gen_greek_upper.mjs > crates/fl_engine/src/greek_upper_data.rs
//
// 数据来源：Node 内置 ICU 的 `String.prototype.normalize('NFD')` 与 `toUpperCase()`。
// 规则对齐 ICU `ustrcase.cpp` 的 `GreekUpper::getLetterData` / `getDiacriticData`：
// 一个码位入表，当且仅当它是字母、规范分解后的基字符大写为 U+0391..U+03A9 中的一个，
// 且其余分解成分都是 `getDiacriticData` 认得的希腊附标。表外码位走普通大写映射。

const EXPECTED_UNICODE = '17.0';
if (process.versions.unicode !== EXPECTED_UNICODE) {
  console.error(`Node 内置 Unicode 为 ${process.versions.unicode}，期望 ${EXPECTED_UNICODE}（参考端 Chromium 的数据版本）`);
  process.exit(1);
}

/** 预组合附标 → 标志名（与 ICU `getDiacriticData` 一致，只是 U+0308 记为预组合的 DIALYTIKA）。 */
const PRECOMPOSED_MARKS = new Map([
  [0x0300, 'ACCENT'], [0x0301, 'ACCENT'], [0x0342, 'ACCENT'],
  [0x0302, 'ACCENT'], [0x0303, 'ACCENT'], [0x0311, 'ACCENT'],
  [0x0308, 'DIALYTIKA'],
  [0x0345, 'YPOGEGRAMMENI'],
  [0x0304, 'OTHER'], [0x0306, 'OTHER'], [0x0313, 'OTHER'], [0x0314, 'OTHER'], [0x0343, 'OTHER'],
]);
const VOWELS = new Set([0x0391, 0x0395, 0x0397, 0x0399, 0x039f, 0x03a5, 0x03a9]);

/** @returns {Iterable<number>} */
function* candidates() {
  for (let cp = 0x0370; cp <= 0x03ff; cp++) yield cp;
  for (let cp = 0x1f00; cp <= 0x1fff; cp++) yield cp;
  yield 0x2126;
}

const hex = (cp) => cp.toString(16).toUpperCase().padStart(4, '0');

/** @type {Array<{ cp: number, upper: number, flags: string[] }>} */
const rows = [];
for (const cp of candidates()) {
  const ch = String.fromCodePoint(cp);
  if (!/\p{L}/u.test(ch)) continue;
  const [base, ...marks] = [...ch.normalize('NFD')].map((c) => c.codePointAt(0));
  const upperChars = [...String.fromCodePoint(base).toUpperCase()];
  if (upperChars.length !== 1) continue;
  const upper = upperChars[0].codePointAt(0);
  if (upper < 0x0391 || upper > 0x03a9 || upper === 0x03a2) continue;
  const flags = new Set();
  if (VOWELS.has(upper)) flags.add('VOWEL');
  let known = true;
  for (const m of marks) {
    const f = PRECOMPOSED_MARKS.get(m);
    if (!f) { known = false; break; }
    if (f !== 'OTHER') flags.add(f);
  }
  if (!known) continue;
  rows.push({ cp, upper, flags: [...flags] });
}

const order = ['VOWEL', 'YPOGEGRAMMENI', 'ACCENT', 'DIALYTIKA'];
const out = [];
out.push('//! 希腊字母大写数据（ICU `GreekUpper::getLetterData` 的等价表，自动生成，勿手改）。');
out.push('//!');
out.push(`//! 来源：Unicode ${EXPECTED_UNICODE} 规范分解（Node 内置 ICU），生成器：`);
out.push('//! `crates/fl_engine/scripts/gen_greek_upper.mjs`。表外码位走普通大写映射。');
out.push('');
out.push('/// 元音字母（大写基字母为 Α Ε Η Ι Ο Υ Ω）。');
out.push('pub(crate) const VOWEL: u8 = 0x01;');
out.push('/// 带下加 iota（ypogegrammeni）或前加 iota（prosgegrammeni）。');
out.push('pub(crate) const YPOGEGRAMMENI: u8 = 0x02;');
out.push('/// 带调号（tonos / oxia / varia / perispomeni 等）。');
out.push('pub(crate) const ACCENT: u8 = 0x04;');
out.push('/// 预组合的分音符（dialytika）。');
out.push('pub(crate) const DIALYTIKA: u8 = 0x08;');
out.push('');
out.push('/// `(码位, 大写基字母, 标志)`，按码位升序，供二分查找。');
out.push(`pub(crate) const GREEK_LETTERS: [(char, char, u8); ${rows.length}] = [`);
for (const r of rows) {
  const f = order.filter((n) => r.flags.includes(n));
  out.push(`    ('\\u{${hex(r.cp)}}', '\\u{${hex(r.upper)}}', ${f.length ? f.join(' | ') : '0'}),`);
}
out.push('];');
process.stdout.write(out.join('\n') + '\n');
