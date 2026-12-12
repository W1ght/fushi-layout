// host.mjs / static_page.mjs 中不依赖 Chromium、flutter 与引擎的逻辑的单测（node --test，只用内置模块）。
import assert from 'node:assert/strict';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { test } from 'node:test';

import {
  assertSafeOut,
  bucket,
  buildDiag,
  buildSummary,
  classifyDiff,
  classifyEngineError,
  primaryOf,
  redact,
  errorKind,
  referenceProblems,
} from './host.mjs';
import { htmlDocumentMode, imageSize, markBlockImages, toStandardsMode } from './static_page.mjs';

/** 参考端 L1：html > body > (p「文字」, img)。 */
const REF = {
  path: '',
  children: [{ path: '0' }, { path: '1', children: [{ path: '1/0', texts: [{}] }, { path: '1/1' }] }],
};

test('classifyDiff：取文档顺序第一个不一致叶子的机制作主因，祖先差异不算源头', () => {
  const mism = [
    { kind: 'box_rect', path: '' },
    { kind: 'box_rect', path: '1' },
    { kind: 'cluster_rect', path: '1/0' },
    { kind: 'box_rect', path: '1/1' },
  ];
  const features = { '': [], 1: [], '1/0': ['inline', 'book-font'], '1/1': ['image'] };
  const r = classifyDiff(mism, features, REF);
  assert.equal(r.pass, false);
  assert.equal(r.mismatches, 4);
  assert.equal(r.primary, 'book-font');
  assert.deepEqual(r.mechanisms, ['image', 'book-font', 'inline']);
  assert.deepEqual(r.kinds, { box_rect: 3, cluster_rect: 1 });
});

test('classifyDiff：结构差异归 dom-structure；没有差异即通过', () => {
  assert.equal(classifyDiff([{ kind: 'missing_child', path: '1' }], {}, REF).primary, 'dom-structure');
  const ok = classifyDiff([], {}, REF);
  assert.equal(ok.pass, true);
  assert.equal(ok.primary, null);
});

test('primaryOf：按优先级取；竖排细分为 vertical/<次级机制>', () => {
  assert.equal(primaryOf(['inline', 'image']), 'image');
  assert.equal(primaryOf(['vertical', 'inline']), 'vertical/inline');
  assert.equal(primaryOf(['vertical']), 'vertical/block');
  assert.equal(primaryOf([]), null);
});

test('classifyEngineError：只看退出码与输入特征，不匹配报错文字', () => {
  assert.equal(classifyEngineError(101, true), 'engine-error:panic');
  assert.equal(classifyEngineError(2, true), 'engine-error:font-face');
  assert.equal(classifyEngineError(2, false), 'engine-error:other');
});

test('referenceProblems：字体回退、字体加载失败、外网请求都判为参考端无法判定', () => {
  assert.deepEqual(referenceProblems({ unlocked: [], fontErrors: [], blocked: [] }), []);
  assert.deepEqual(referenceProblems({ unlocked: ['Arial'], fontErrors: ['X'], blocked: ['https://a/'] }), [
    'unlocked-font',
    'font-load-error',
    'external-request',
  ]);
});

test('buildDiag：去掉引擎加载不了的 @font-face，样式表副本按组合区分；无问题返回 null', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-diag-'));
  try {
    writeFileSync(join(dir, 'book.css'), '@font-face{font-family:R;src:url("https://x.invalid/r.woff2")} p{color:red}');
    const page = join(dir, 'ch.fl-a.html');
    writeFileSync(
      page,
      '<html><head><link rel="stylesheet" href="book.css"><style>@font-face{font-family:M;src:url("missing.ttf")}</style></head><body></body></html>',
    );
    const d = buildDiag(page, 'desktop-vertical');
    assert.ok(d);
    assert.deepEqual(d.problems, { missing: 1, remote: 1 });
    const html = readFileSync(d.file, 'utf8');
    assert.match(html, /href="book\.fl-diag\.desktop-vertical\.css"/);
    assert.doesNotMatch(html, /missing\.ttf/);
    assert.equal(readFileSync(join(dir, 'book.fl-diag.desktop-vertical.css'), 'utf8'), ' p{color:red}');
    const clean = join(dir, 'clean.html');
    writeFileSync(clean, '<html><head><style>p{}</style></head></html>');
    assert.equal(buildDiag(clean, 'x'), null);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('redact 与 bucket：去掉路径 / URL，计数只给量级', () => {
  const s = redact('读不到 C:\\books\\a.html，又见 /home/u/书.epub 与 file:///tmp/x.html 和 https://fushi.local/f.woff2');
  assert.doesNotMatch(s, /books|home|tmp|fushi\.local|a\.html|书/);
  assert.deepEqual([0, 7, 42, 512, 48155].map(bucket), ['0', '1-9', '10-99', '100-999', '1000+']);
});

test('buildSummary：匿名章节编号、计数分桶、参考端无法判定不计入通过率、主对照无保真字段', () => {
  const manifest = {
    codehibiki: { commit: 'abc', dirty: false },
    chromium: 'chromium/1',
    samples: 2,
    profiles: [
      { id: 'd-h', group: 'primary' },
      { id: 'd-p', group: 'paged-reference' },
    ],
    books: [
      {
        id: 'b01',
        language: 'ja-JP',
        chapterCount: 123,
        embeddedFontFamilies: 5,
        chapters: [
          { index: 17, sourceMode: 'quirks', served: { 'd-h': { writingMode: 'h' }, 'd-p': { writingMode: 'v' } } },
          { index: 40, sourceMode: 'no-quirks', served: { 'd-h': { writingMode: 'h' }, 'd-p': { writingMode: 'v' } } },
        ],
      },
    ],
  };
  const strict = { pass: false, primary: 'image', mechanisms: ['image'], mismatches: 48155, kinds: { cluster_rect: 48000 } };
  /** @type {Record<string, any>} */
  const data = {
    'b01/17/d-h': { info: { ok: true, reference: 'ok', referenceProblems: [] }, base: { strict } },
    'b01/17/d-p': { info: { ok: true, reference: 'ok', referenceProblems: [] }, base: { strict, fidelityMismatches: 0, fidelityKinds: {} } },
    'b01/40/d-h': { info: { ok: true, reference: 'undetermined', referenceProblems: ['unlocked-font'] }, base: {} },
    'b01/40/d-p': { info: { ok: false, error: '打不开 /home/u/b.html' }, base: {} },
  };
  const s = buildSummary(manifest, (b, c, p) => data[`${b}/${c}/${p}`]);
  const text = JSON.stringify(s);
  assert.doesNotMatch(text, /48155|48000|chapterCount|"17"|:17|home/);
  assert.deepEqual(
    s.rows.map((/** @type {any} */ r) => r.chapter),
    ['c1', 'c1', 'c2', 'c2'],
  );
  assert.equal(s.rows[0].strict.mismatches, '1000+');
  assert.equal(s.rows[0].fidelity, null);
  assert.equal(s.rows[1].fidelity.ok, true);
  assert.equal(s.books[0].embeddedFontFamilies, '4+');
  assert.equal(s.byProfile['d-h'].referenceUndetermined, 1);
  assert.equal(s.byProfile['d-h'].fidelityOk, null);
  assert.equal(s.byProfile['d-p'].fidelityOk, 1);
  assert.equal(s.byGroup.primary.judged, 1);
  assert.deepEqual(s.byGroup.primary.primaryChapters, { image: 1 });
});

test('assertSafeOut：仓库外与 conformance/out/ 之下放行；仓库里其余位置（含语料目录）拒绝', () => {
  const repo = resolve(import.meta.dirname, '..', '..', '..');
  assert.doesNotThrow(() => assertSafeOut(join(tmpdir(), 'fl-reader-out'), repo));
  assert.doesNotThrow(() => assertSafeOut(join(repo, 'conformance', 'out', 'reader'), repo));
  assert.throws(() => assertSafeOut(join(repo, 'conformance', 'corpus', 'x'), repo), /conformance\/out/);
  assert.throws(() => assertSafeOut(join(repo, 'crates', 'x'), repo), /gitignore/);
  assert.throws(() => assertSafeOut(repo, repo), /gitignore/);
  assert.throws(() => assertSafeOut(join(repo, 'conformance', 'out'), repo), /gitignore/);
});

test('htmlDocumentMode：按 HTML 规范的 doctype 判定表', () => {
  assert.equal(htmlDocumentMode('<?xml version="1.0"?>\n<html></html>'), 'quirks');
  assert.equal(htmlDocumentMode('<!DOCTYPE html><html></html>'), 'no-quirks');
  assert.equal(
    htmlDocumentMode(
      '<?xml version="1.0"?>\n<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd">',
    ),
    'limited-quirks',
  );
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd">'),
    'no-quirks',
  );
  assert.equal(htmlDocumentMode('<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">'), 'quirks');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN" "http://www.w3.org/TR/html4/loose.dtd">'),
    'limited-quirks',
  );
  assert.equal(htmlDocumentMode('<!-- c --><!DOCTYPE svg><svg/>'), 'quirks');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.1//EN" "http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd">'),
    'quirks',
  );
});

test('toStandardsMode：去 XML 声明、原 doctype 统一换成 <!DOCTYPE html>', () => {
  assert.equal(toStandardsMode('\uFEFF<?xml version="1.0"?>\n<html><body/></html>'), '<!DOCTYPE html>\n<html><body/></html>');
  assert.equal(
    toStandardsMode('<?xml version="1.0"?>\n<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "x.dtd">\n<html></html>'),
    '<!DOCTYPE html>\n<html></html>',
  );
  assert.equal(htmlDocumentMode(toStandardsMode('<html></html>')), 'no-quirks');
});

/**
 * 最小 PNG 头（只到 IHDR 宽高）。
 * @param {number} w
 * @param {number} h
 * @returns {Buffer}
 */
function pngHead(w, h) {
  const b = Buffer.alloc(24);
  b.writeUInt32BE(0x89504e47, 0);
  b.writeUInt32BE(0x0d0a1a0a, 4);
  b.writeUInt32BE(w, 16);
  b.writeUInt32BE(h, 20);
  return b;
}

test('imageSize：PNG / GIF / JPEG 文件头', () => {
  assert.deepEqual(imageSize(pngHead(2048, 941)), { width: 2048, height: 941 });
  const gif = Buffer.from('GIF89a\x10\x00\x20\x00', 'latin1');
  assert.deepEqual(imageSize(gif), { width: 16, height: 32 });
  const jpg = Buffer.from([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x04, 0, 0, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x01, 0x2c, 0x01, 0x90, 0, 0, 0]);
  assert.deepEqual(imageSize(jpg), { width: 400, height: 300 });
  assert.equal(imageSize(Buffer.from('nope')), null);
});

test('markBlockImages：大图加 block-img（不包 wrapper），小图与 gaiji 不动，svg 改 preserveAspectRatio', () => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-reader-img-'));
  try {
    writeFileSync(join(dir, 'big.png'), pngHead(600, 400));
    writeFileSync(join(dir, 'small.png'), pngHead(32, 32));
    const html = [
      '<p><img src="big.png" alt=""/></p>',
      '<img class="x" src="big.png">',
      '<img class="gaiji" src="big.png">',
      '<img src="small.png">',
      '<svg viewBox="0 0 1000 1400" preserveAspectRatio="none"><image width="100" height="100" href="big.png"/></svg>',
    ].join('');
    const r = markBlockImages(html, dir);
    assert.equal(r.images, 3);
    assert.equal(
      r.html,
      [
        '<p><img class="block-img" src="big.png" alt=""/></p>',
        '<img class="x block-img" src="big.png">',
        '<img class="gaiji" src="big.png">',
        '<img src="small.png">',
        '<svg class="block-img" viewBox="0 0 1000 1400" preserveAspectRatio="xMidYMid meet"><image width="100" height="100" href="big.png"/></svg>',
      ].join(''),
    );
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('errorKind：只给错误类别，不带路径或文件名', () => {
  const enoent = Object.assign(new Error("ENOENT: no such file, open 'C:\\Users\\me\\My Books\\Some Title Vol 1\\OEBPS\\c1.xhtml'"), { code: 'ENOENT' });
  assert.equal(errorKind(enoent), 'ENOENT');
  assert.equal(errorKind(new Error('Runtime.evaluate timed out after 30000ms')), 'timeout');
  assert.equal(errorKind(new TypeError('/home/u/My Books/Title X.epub 无法读取')), 'TypeError');
  assert.equal(errorKind('\\\\server\\share\\Book Name.epub 失败'), 'error');
});

test('doctype 边缘写法：内部子集判 quirks 且能整体剥掉；PUBLIC 后缺空白标识符照样生效', () => {
  const subset = '<?xml version="1.0"?>\n<!DOCTYPE html [<!ENTITY nbsp "&#160;">]>\n<html><body>x</body></html>';
  assert.equal(htmlDocumentMode(subset), 'quirks');
  assert.equal(toStandardsMode(subset), '<!DOCTYPE html>\n<html><body>x</body></html>');
  assert.equal(
    htmlDocumentMode('<!DOCTYPE html PUBLIC"-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><html></html>'),
    'limited-quirks',
  );
});
