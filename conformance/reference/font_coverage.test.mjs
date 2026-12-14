// font_coverage.mjs 的单测（node --test，不需要浏览器与字体文件：用合成的最小 sfnt）。
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

import { findFontProblems, loadLockedCoverage, parseCmap, parseLockedFaces, parseUnicodeRange, splitFontFamilies } from './font_coverage.mjs';

/**
 * 只含 cmap 表的最小 sfnt。
 * @param {number} platform
 * @param {number} encoding
 * @param {Uint8Array} subtable
 * @returns {Uint8Array}
 */
function sfnt(platform, encoding, subtable) {
  const cmap = new Uint8Array(12 + subtable.length);
  const c = new DataView(cmap.buffer);
  c.setUint16(2, 1);
  c.setUint16(4, platform);
  c.setUint16(6, encoding);
  c.setUint32(8, 12);
  cmap.set(subtable, 12);
  const out = new Uint8Array(28 + cmap.length);
  const d = new DataView(out.buffer);
  d.setUint32(0, 0x00010000);
  d.setUint16(4, 1);
  out.set([0x63, 0x6d, 0x61, 0x70], 12); // 'cmap'
  d.setUint32(20, 28);
  d.setUint32(24, cmap.length);
  out.set(cmap, 28);
  return out;
}

/** format 4：[start, end, delta] 段（自动补 0xFFFF 终止段），idRangeOffset 全 0。 */
function format4(segments) {
  const segs = [...segments, [0xffff, 0xffff, 1]];
  const n = segs.length;
  const buf = new Uint8Array(16 + n * 8);
  const d = new DataView(buf.buffer);
  d.setUint16(0, 4);
  d.setUint16(2, buf.length);
  d.setUint16(6, n * 2);
  segs.forEach(([start, end, delta], i) => {
    d.setUint16(14 + i * 2, end);
    d.setUint16(16 + n * 2 + i * 2, start);
    d.setInt16(16 + n * 4 + i * 2, delta);
  });
  return buf;
}

/** format 12：[start, end, startGlyph] 组。 */
function format12(groups) {
  const buf = new Uint8Array(16 + groups.length * 12);
  const d = new DataView(buf.buffer);
  d.setUint16(0, 12);
  d.setUint32(4, buf.length);
  d.setUint32(12, groups.length);
  groups.forEach(([s, e, g], i) => {
    d.setUint32(16 + i * 12, s);
    d.setUint32(20 + i * 12, e);
    d.setUint32(24 + i * 12, g);
  });
  return buf;
}

test('parseCmap：format 4 与 format 12，映射到 glyph 0 的不算覆盖', () => {
  const f4 = parseCmap(sfnt(3, 1, format4([[0x20, 0x20, -0x1f], [0x41, 0x43, -0x40], [0x50, 0x50, -0x50]])));
  assert.deepEqual([...f4].sort((a, b) => a - b), [0x20, 0x41, 0x42, 0x43]);
  const f12 = parseCmap(sfnt(3, 10, format12([[0x4e00, 0x4e02, 5], [0x1f600, 0x1f600, 0]])));
  assert.deepEqual([...f12].sort((a, b) => a - b), [0x4e00, 0x4e01, 0x4e02]);
});

test('parseUnicodeRange / parseLockedFaces / splitFontFamilies', () => {
  assert.deepEqual(parseUnicodeRange('U+0000-00FF, U+4??, u+20AC'), [
    [0, 0xff],
    [0x400, 0x4ff],
    [0x20ac, 0x20ac],
  ]);
  const faces = parseLockedFaces(
    '/* x */ @font-face { font-family: "FL A"; src: url("files/A.ttf"); unicode-range: U+41-5A; }\n@font-face { font-family: \'FL B\'; src: url(files/B.ttf); }',
    '/base',
  );
  assert.equal(faces.length, 2);
  assert.equal(faces[0].family, 'FL A');
  assert.deepEqual(faces[0].ranges, [[0x41, 0x5a]]);
  assert.equal(faces[1].ranges, null);
  assert.match(faces[1].file, /B\.ttf$/);
  assert.deepEqual(splitFontFamilies('"FL A", \'FL, B\', serif'), ['FL A', 'FL, B', 'serif']);
});

/** 覆盖表：FL Latin 覆盖 ASCII 字母与空格，FL CJK 覆盖 中 / 文 与 ASCII 小写。 */
const cov = new Map([
  [
    'fl latin',
    [{ cmap: new Set([0x20, ...Array.from({ length: 58 }, (_, i) => 0x41 + i), 0x301]), ranges: null }],
  ],
  ['fl cjk', [{ cmap: new Set([0x4e2d, 0x6587, 0x61, 0x62]), ranges: null }]],
]);
const loaded = [
  { family: 'FL Latin', status: 'loaded' },
  { family: '"FL CJK"', status: 'loaded' },
];

test('findFontProblems：按 font-family 顺序找首个覆盖族', () => {
  const ok = findFontProblems(
    {
      usages: [
        { families: '"FL Latin", "FL CJK"', text: 'Ab 中文\n', where: 'p' },
        { families: '"FL CJK", "FL Latin"', text: 'ab中', where: 'q' },
        { families: '"FL Latin"', text: 'é‍️ ', where: 'r' },
        { families: '"FL Latin"', text: '\u00AD\u034F\u115F\u1160\u17B4\u17B5\u3164\uFE00\uFE0F', where: 's' },
      ],
      faces: loaded,
      unknown: [],
    },
    cov,
  );
  assert.deepEqual(ok, []);
});

test('findFontProblems：系统回退、非锁定族在前、簇内字符不全、族未加载、未知生成内容都判失败', () => {
  const problems = findFontProblems(
    {
      usages: [
        { families: '"FL Latin"', text: '中 ☃', where: 'a' },
        { families: 'Arial, "FL Latin"', text: 'x', where: 'b' },
        { families: '"FL Latin", serif', text: 'é', where: 'c' },
        { families: '"FL CJK"', text: 'á', where: 'd' },
      ],
      faces: [{ family: 'FL Latin', status: 'loaded' }],
      unknown: ['li::marker list-style-type: hiragana'],
    },
    cov,
  );
  const all = problems.join('\n');
  assert.match(all, /a："中" 不在任何锁定字体里/);
  assert.match(all, /a："☃" 不在任何锁定字体里/);
  assert.match(all, /b："x" 先遇到非锁定字体「Arial」/);
  assert.match(all, /c："é" 先遇到非锁定字体「serif」/);
  assert.match(all, /d："a\u0301" 的 U\+0301 不在「FL CJK」里/u);
  assert.match(all, /锁定字体「fl cjk」没有以 @font-face 加载/);
  assert.match(all, /无法判定的生成内容：li::marker/);
});


test('附加字体守卫拒绝非法范围、未登记字族、样式表错位或文件哈希不匹配', (t) => {
  for (const invalid of ['U+1234567', 'U+110000', 'U+2?????', 'U+00-?F', 'U+20-10', 'U+1?2', 'U+41,']) {
    assert.throws(() => parseUnicodeRange(invalid), /非法 unicode-range/);
  }
  const dir = mkdtempSync(join(tmpdir(), 'fl-font-guard-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const css = join(dir, 'fonts.css');
  const extra = join(dir, 'supplemental.css');
  const file = 'extra.ttf';
  const font = sfnt(3, 10, format12([[0xe001, 0xe001, 5], [0x20000, 0x20000, 6]]));
  const title = 'FL Extra';
  const entry = { file, family: title, sha256: createHash('sha256').update(font).digest('hex'), stylesheet: 'supplemental.css' };
  const rule = '@font-face { font-family: "FL Extra"; src: url("files/extra.ttf"); unicode-range: U+20000-2A6DF; }';
  mkdirSync(join(dir, 'files'));
  writeFileSync(join(dir, 'files', file), font);
  writeFileSync(join(dir, 'fonts.json'), JSON.stringify({ files: [entry] }));
  writeFileSync(css, rule);
  writeFileSync(extra, '');
  assert.throws(() => loadLockedCoverage(css), /字体声明与 fonts.json 不符/);
  writeFileSync(css, '');
  assert.throws(() => loadLockedCoverage(css), /缺少锁定字体声明/);
  writeFileSync(extra, rule.replace(title, 'Other'));
  assert.throws(() => loadLockedCoverage(css), /字体声明与 fonts.json 不符/);
  writeFileSync(extra, rule);
  const coverage = loadLockedCoverage(css);
  const report = { usages: [{ families: title, text: '𠀀', where: 'p' }], faces: [{ family: title, status: 'loaded' }], unknown: [] };
  assert.deepEqual(findFontProblems(report, coverage), []);
  report.usages[0].text = String.fromCodePoint(0xe001);
  assert.match(findFontProblems(report, coverage).join(), /不在任何锁定字体里/);
  writeFileSync(join(dir, 'files', file), new Uint8Array(2));
  assert.throws(() => loadLockedCoverage(css), /哈希不符/);
});
