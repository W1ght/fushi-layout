// fontlock.mjs 的单元测试：node --test conformance/hosts/reader/fontlock.test.mjs
import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';

import {
  embeddedFamilies,
  lockCss,
  lockHtml,
  lockStack,
  standardsModeHtml,
  stripEngineUnloadableFontFaces,
} from './fontlock.mjs';

const JA = lockStack('ja');

test('锁定栈按语言选择', () => {
  assert.deepEqual(lockStack('ja-JP'), ['FL Noto Sans JP', 'FL Noto Serif']);
  assert.deepEqual(lockStack('zh-Hant'), ['FL Noto Sans HK', 'FL Noto Serif']);
  assert.deepEqual(lockStack('zh'), ['FL Noto Sans SC', 'FL Noto Serif']);
  assert.deepEqual(lockStack('en'), ['FL Noto Serif', 'FL Noto Sans JP']);
  assert.deepEqual(lockStack(null), ['FL Noto Serif', 'FL Noto Sans JP']);
});

test('只把指向书内文件的 @font-face 算作书自带字体', () => {
  const css = `
    @font-face { font-family: "Book Mincho"; src: url(../fonts/a.otf); }
    @font-face { font-family: 'Remote'; src: url("https://fushi.local/f.woff2") format("woff2"); }
    @font-face { font-family: serif-ja; src: local("Noto Serif CJK JP"); }`;
  assert.deepEqual([...embeddedFamilies(css)], ['book mincho']);
});

test('font-family：保留书自带字体，去掉平台字体与通用族，补锁定栈，保留 !important', () => {
  const embedded = new Set(['book mincho']);
  const out = lockCss('p{font-family:"Book Mincho", "Yu Mincho", serif !important;color:red}', embedded, JA);
  assert.equal(out, 'p{font-family:"Book Mincho", "FL Noto Sans JP", "FL Noto Serif" !important;color:red}');
});

test('font 简写只改族名部分；@font-face 描述符不动；inherit 不动', () => {
  const css = '@font-face{font-family:"X";src:url(a.ttf)} h1{font: bold 1.2em/1.5 sans-serif} b{font-family: inherit}';
  const out = lockCss(css, new Set(['x']), JA);
  assert.equal(
    out,
    '@font-face{font-family:"X";src:url(a.ttf)} h1{font: bold 1.2em/1.5 "FL Noto Sans JP", "FL Noto Serif"} b{font-family: inherit}',
  );
});

test('HTML：改 <style> 与 style 属性，锁定 @font-face 追加进 fushi-reader-style，编码声明改 utf-8', () => {
  const html =
    '<?xml version="1.0" encoding="Shift_JIS"?><html><head><meta charset="shift_jis"/>' +
    '<style id="fushi-reader-style">body{font-family:serif}</style></head>' +
    '<body><p style="font-family: monospace">x</p></body></html>';
  const out = lockHtml(html, new Set(), JA, '@font-face{font-family:"FL Noto Serif"}');
  assert.match(out, /encoding="UTF-8"/);
  assert.match(out, /<meta charset="utf-8"\/>/);
  assert.match(out, /body\{font-family:"FL Noto Sans JP", "FL Noto Serif"\}\n@font-face\{font-family:"FL Noto Serif"\}\n<\/style>/);
  assert.match(out, /<p style="font-family: 'FL Noto Sans JP', 'FL Noto Serif'">/);
});

test('引擎可加载性：远程 / 缺文件 / 非 TrueType 判问题，只有 local() 的跳过', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-lock-'));
  writeFileSync(join(dir, 'a.ttf'), Buffer.from([0, 1, 0, 0, 0, 0]));
  writeFileSync(join(dir, 'b.woff2'), Buffer.from('wOF2xxxx'));
  const css = [
    '@font-face{font-family:A;src:url(a.ttf)}',
    '@font-face{font-family:B;src:url(b.woff2) format("woff2")}',
    '@font-face{font-family:C;src:url("https://fushi.local/x.woff2")}',
    '@font-face{font-family:D;src:url(missing.otf)}',
    '@font-face{font-family:E;src:local("Noto Serif CJK JP")}',
  ].join('\n');
  const r = stripEngineUnloadableFontFaces(css, dir);
  assert.deepEqual(r.problems, { format: 1, remote: 1, missing: 1 });
  assert.equal(r.css, '@font-face{font-family:A;src:url(a.ttf)}\n\n\n\n@font-face{font-family:E;src:local("Noto Serif CJK JP")}');
});

test('standardsModeHtml：去 XML 声明、缺 doctype 时补上，已有 doctype 不重复', () => {
  assert.equal(
    standardsModeHtml('<?xml version="1.0" encoding="UTF-8"?>\n<html><body/></html>'),
    '<!DOCTYPE html>\n<html><body/></html>',
  );
  assert.equal(standardsModeHtml('<!DOCTYPE html>\n<html></html>'), '<!DOCTYPE html>\n<html></html>');
  assert.equal(
    standardsModeHtml('\uFEFF<?xml version="1.0"?><!DOCTYPE html PUBLIC "x" "y"><html></html>'),
    '<!DOCTYPE html PUBLIC "x" "y"><html></html>',
  );
});
