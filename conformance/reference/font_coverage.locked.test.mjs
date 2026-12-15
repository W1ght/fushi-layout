// 在 fetch_fonts.mjs 后运行，设置 CHROME 时同时验证 Chromium 的实际字体使用。
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { HOST_LOCK_CSS } from '../hosts/fushi/snapshot.mjs';
import { findFontProblems, loadLockedCoverage } from './font_coverage.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const fonts = resolve(here, '../fonts');
const sample = '😀 👍🏾 ☀️ ❤️ 👨‍👩‍👧 👩🏽‍💻 🇯🇵 ☑️ ❄️ ⚠️ 🔊 📖 ⛳ 🔍 𝔸 ∠ ⋂ ⧉ ⠁ ♃ ☊ ⚢ 🜀 𠀀 𪛟 𫜴 𫠞 𬺭 𮯠 𮹝';

test('锁定字体覆盖词典常见标记、emoji 和扩展 B 全段及 C–F/I', () => {
  const coverage = loadLockedCoverage(join(fonts, 'fonts.css'));
  const required = new Map([
    ['fl noto emoji', '😀👍🏾'],
    ['fl noto color emoji', '☀️❤️☑️❄️⚠️'],
    ['fl noto sans math', '𝐀⧉'],
    ['fl noto sans symbols 2', '⠁'],
    ['fl noto sans symbols', '♃☊⚢🜀'],
    ['fl plangothic p1', '𠀀𪛟𫜴𫠞𬺭𮯠𮹝'],
  ]);
  for (const [family, text] of required) {
    const report = {
      usages: [{ families: family, text, where: 'li' }],
      faces: [{ family, status: 'loaded' }],
      unknown: [],
    };
    assert.deepEqual(findFontProblems(report, coverage), []);
    assert.ok(findFontProblems({ ...report, faces: [] }, coverage).length);
  }
  const heart = {
    usages: [{ families: 'FL Noto Emoji', text: '❤️', where: 'li' }],
    faces: [{ family: 'FL Noto Emoji', status: 'loaded' }],
    unknown: [],
  };
  assert.match(findFontProblems(heart, coverage).join(), /不在任何锁定字体里/);
  const [extension] = coverage.get('fl plangothic p1');
  const ranges = [[0x20000, 0x2a6df], [0x2a700, 0x2b73f], [0x2b740, 0x2b81e],
    [0x2b820, 0x2cead], [0x2ceb0, 0x2ebe0], [0x2ebf0, 0x2ee5d]];
  assert.deepEqual(extension.ranges, ranges);
  for (const [lo, hi] of ranges) {
    for (let cp = lo; cp <= hi; ++cp) assert.ok(extension.cmap.has(cp), '缺字 U+' + cp.toString(16));
  }
});

test('Chromium 的宿主字体栈可显示词典标记与整簇表情，不借用系统字体', { skip: !process.env.CHROME }, (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-host-fonts-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const links = ['fonts.css', 'supplemental.css'].map((name) =>
    '<link rel="stylesheet" href="' + pathToFileURL(join(fonts, name)).href + '">',
  ).join('');
  const html = '<meta charset="utf-8">' + links + '<style>' + HOST_LOCK_CSS +
    ' ul {list-style-type:"⧉"}</style><ul><li>' + sample + '</li></ul>';
  const path = join(dir, 'sample.html');
  writeFileSync(path, html);
  const result = spawnSync(process.execPath, [
    join(here, 'extract.mjs'), '--chrome', process.env.CHROME, '--out', join(dir, 'out'), path,
  ], { encoding: 'utf8', timeout: 60000 });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr + result.stdout);
});

test('Chromium：行盒主字体不是锁定字体时判失败（没有文字的行、主族是系统字体的行）', { skip: !process.env.CHROME }, (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-primary-font-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const link = '<link rel="stylesheet" href="' + pathToFileURL(join(fonts, 'fonts.css')).href + '">';
  const block = '<span style="display:inline-block;width:6px;height:10px;vertical-align:top"></span>';
  const cases = [
    // 只有行内块的行：没有字形，支柱仍取自主字体（这里是浏览器默认的系统字体）。
    ['atomic-only', '<div>' + block + '</div>', /行盒主字体不是锁定字体 \[div（/],
    // 主族是系统字体、字形落到锁定后备族：字形检查看不出来，行高却取自系统字体。
    ['system-first', link + '<div style="font-family: Arial, \'FL Noto Serif\'">x</div>', /行盒主字体不是锁定字体 \[div（Arial）\]/],
    ['locked', link + '<div style="font-family: var(--fl-font-latin)">' + block + 'x</div>', null],
  ];
  for (const [name, body, expected] of cases) {
    const path = join(dir, name + '.html');
    writeFileSync(path, '<!DOCTYPE html><meta charset="utf-8"><style>body{margin:0;font-family:var(--fl-font-latin)}</style>' + body);
    const result = spawnSync(process.execPath, [
      join(here, 'extract.mjs'), '--chrome', process.env.CHROME, '--out', join(dir, 'out'), path,
    ], { encoding: 'utf8', timeout: 60000 });
    assert.ifError(result.error);
    if (expected) {
      assert.equal(result.status, 1, name);
      assert.match(result.stderr + result.stdout, expected, name);
    } else {
      assert.equal(result.status, 0, result.stderr + result.stdout);
    }
  }
});
