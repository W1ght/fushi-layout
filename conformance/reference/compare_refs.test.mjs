// compare_refs.mjs 的端到端单测：真实调用 fl-conformance（未设置 FL_BIN 时用 cargo 构建一次）。
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';

import {
  compareReferenceDirs,
  exitCodeOf,
  findRuling,
  formatDivergenceTemplate,
  loadRulings,
  resolveFlBin,
} from './compare_refs.mjs';
import { resolveCargo } from './common.mjs';

test('构建工具拒绝相对路径，优先使用明确指定的绝对路径', () => {
  assert.throws(() => resolveCargo({ CARGO: 'cargo' }), /绝对路径/);
  assert.throws(() => resolveCargo({ CARGO_HOME: './bin' }), /绝对路径/);
  const cargo = join(tmpdir(), 'toolchain', 'cargo');
  assert.equal(resolveCargo({ CARGO: cargo, PATH: '.' }), cargo);
});

const VARIANT = 'w360-h640-dpr2-f16-lhnormal-hor-light-s1';

/** @type {string} */
let flBin = '';
/** @type {string} */
let root = '';

before(() => {
  flBin = resolveFlBin(process.env.FL_BIN);
  root = mkdtempSync(join(tmpdir(), 'fl-compare-refs-'));
});
after(() => {
  if (root) rmSync(root, { recursive: true, force: true });
});

/**
 * @param {string} engine
 * @param {string} caseId
 * @param {number} x
 * @returns {object}
 */
function makeDump(engine, caseId, x) {
  return {
    schema: 'fl-tree/1',
    meta: { engine, case_id: caseId, variant: VARIANT, viewport: { width: 360, height: 640 }, device_pixel_ratio: 2 },
    root: {
      path: '',
      tag: 'html',
      rect: { x: 0, y: 0, width: 360, height: 640 },
      children: [
        {
          path: '0',
          tag: 'body',
          rect: { x: 8, y: 8, width: 344, height: 24 },
          texts: [{ node_index: 0, clusters: [{ offset: 0, text: 'a', rects: [{ x, y: 8, width: 9, height: 22 }] }] }],
        },
      ],
    },
  };
}

/**
 * @param {string} dir
 * @param {string} caseId
 * @param {object | string} content
 */
function put(dir, caseId, content) {
  const stem = join(dir, caseId.replace(/\.html$/, ''));
  mkdirSync(stem, { recursive: true });
  writeFileSync(join(stem, `${VARIANT}.json`), typeof content === 'string' ? content : JSON.stringify(content));
}

const VALID = `
[[divergence]]
case       = "smoke/japanese/vertical.html"
variant    = '*'          # 单引号字符串 + 行尾注释
chromium   = "标点 # 号不是注释"
webkit     = "B"
spec       = "none"
ruling     = "chromium"
decided_by = "hajisensai"
date       = "2026-12-11"
`;

test('区分一致 / 已裁定 / 未裁定（含模板原样贴入）/ 缺 WebKit / 缺 Chromium', () => {
  const dir = join(root, 'main');
  const c = join(dir, 'chromium');
  const w = join(dir, 'webkit');
  put(c, 'smoke/latin/basic.html', makeDump('chromium/1', 'smoke/latin/basic.html', 8));
  put(w, 'smoke/latin/basic.html', makeDump('webkit/1', 'smoke/latin/basic.html', 8));
  put(c, 'smoke/japanese/vertical.html', makeDump('chromium/1', 'smoke/japanese/vertical.html', 8));
  put(w, 'smoke/japanese/vertical.html', makeDump('webkit/1', 'smoke/japanese/vertical.html', 12));
  put(c, 'smoke/arabic/basic.html', makeDump('chromium/1', 'smoke/arabic/basic.html', 8));
  put(w, 'smoke/arabic/basic.html', makeDump('webkit/1', 'smoke/arabic/basic.html', 11));
  put(c, 'smoke/thai/basic.html', makeDump('chromium/1', 'smoke/thai/basic.html', 8));
  put(w, 'smoke/hangul/basic.html', makeDump('webkit/1', 'smoke/hangul/basic.html', 8));

  // 先生成 arabic 的模板并原样贴进去：不能算已裁定。
  const template = formatDivergenceTemplate(
    { caseId: 'smoke/arabic/basic.html', variant: VARIANT, mismatchCount: 1, firstKind: 'cluster_rect' },
    '2026-12-11',
  );
  assert.match(template, /ruling\s*=\s*"TODO"/);
  assert.match(template, /decided_by = "TODO"/);
  const divPath = join(dir, 'divergences.toml');
  writeFileSync(divPath, `${VALID}\n${template}\n`);

  const report = compareReferenceDirs({ chromiumDir: c, webkitDir: w, divergencesPath: divPath, flBin });
  assert.equal(report.total, 5);
  assert.deepEqual(report.identical.map((x) => x.caseId), ['smoke/latin/basic.html']);
  assert.deepEqual(
    report.ruled.map((x) => [x.caseId, x.ruling]),
    [['smoke/japanese/vertical.html', 'chromium']],
  );
  assert.equal(report.unruled.length, 1);
  assert.equal(report.unruled[0].caseId, 'smoke/arabic/basic.html');
  assert.equal(report.unruled[0].firstKind, 'cluster_rect');
  assert.ok((report.unruled[0].incomplete ?? []).some((e) => e.includes('ruling=TODO')));
  assert.deepEqual(report.missingWebkit.map((x) => x.caseId), ['smoke/thai/basic.html']);
  assert.deepEqual(report.missingChromium.map((x) => x.caseId), ['smoke/hangul/basic.html']);
  assert.equal(report.toolErrors.length, 0);
  assert.equal(report.incompleteRulings.length, 1);
  assert.equal(exitCodeOf(report), 1);
});

test('fl-conformance diff 工具错误（退出码 2）单列，不会被当成分歧或已裁定', () => {
  const dir = join(root, 'tool');
  const c = join(dir, 'chromium');
  const w = join(dir, 'webkit');
  const id = 'smoke/japanese/vertical.html';
  put(c, id, makeDump('chromium/1', id, 8));
  put(w, id, { ...makeDump('webkit/1', id, 8), schema: 'fl-tree/999' });
  const divPath = join(dir, 'divergences.toml');
  writeFileSync(divPath, VALID); // 即使该用例有 variant="*" 的裁定，也不能吞掉工具错误
  const report = compareReferenceDirs({ chromiumDir: c, webkitDir: w, divergencesPath: divPath, flBin });
  assert.equal(report.ruled.length, 0);
  assert.equal(report.unruled.length, 0);
  assert.equal(report.toolErrors.length, 1);
  assert.match(report.toolErrors[0].detail, /退出码 2/);
  assert.equal(exitCodeOf(report), 2);
});

test('裁定表本身无法解析（缺字段 / TOML 语法错）即抛错，而不是当作没有裁定', () => {
  const dir = join(root, 'badtoml');
  mkdirSync(dir, { recursive: true });
  const p = join(dir, 'divergences.toml');
  writeFileSync(p, '[[divergence]]\ncase = "a"\n');
  assert.throws(() => loadRulings(flBin, p), /退出码 2/);
  writeFileSync(p, 'case = \n');
  assert.throws(() => loadRulings(flBin, p), /退出码 2/);
  assert.deepEqual(loadRulings(flBin, join(dir, 'nope.toml')), []);
});

test('findRuling：通配与精确匹配，完整裁定优先', () => {
  const rulings = [
    { case: 'a.html', variant: '*', ruling: 'spec', errors: [] },
    { case: 'a.html', variant: 'v1', ruling: 'TODO', errors: ['x'] },
    { case: 'b.html', variant: 'v1', ruling: 'webkit', errors: [] },
  ];
  assert.equal(findRuling(rulings, 'a.html', 'v1')?.ruling, 'spec');
  assert.equal(findRuling(rulings, 'a.html', 'v2')?.ruling, 'spec');
  assert.equal(findRuling(rulings, 'b.html', 'v1')?.ruling, 'webkit');
  assert.equal(findRuling(rulings, 'b.html', 'v2'), undefined);
});
