// node --test conformance/hosts/fushi/classify.test.mjs
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { ancestorsOf, attribute, contentDiff, contentRoots, findCause } from './classify.mjs';
import { assertReferencesFound, hasNestedAnchorSplit, isRowGroupOnly, slimMismatch, unwrapPaths } from './engine.mjs';
import { safeToken, scCssToken, writeReport } from './report.mjs';
import { trackedLocation } from './run.mjs';
import { variantOf } from './snapshot.mjs';

const rect = (/** @type {number} */ x, /** @type {number} */ y, /** @type {number} */ w, /** @type {number} */ h) => ({ x, y, width: w, height: h });

test('嵌套链接重解析后紧跟外层链接，允许中间隔着行内元素', () => {
  const a = { tag: 'a' };
  const nested = { tag: 'a', children: [a] };
  const pair = { tag: 'p', children: [a, a] };
  assert.equal(hasNestedAnchorSplit({ tag: 'p', children: [nested] }, pair), true);
  const live = { tag: 'p', children: [{ tag: 'a', children: [{ tag: 'span', children: [a] }] }, a] };
  const snapshot = { tag: 'p', children: [{ tag: 'a', children: [{ tag: 'span' }] }, a, a] };
  assert.equal(hasNestedAnchorSplit(live, snapshot), true);
  assert.equal(hasNestedAnchorSplit(live, live), false);
  assert.equal(hasNestedAnchorSplit(live, pair), false);
  // em 等格式化元素可能被解析器重建，多出节点时不能按前序推断对应关系。
  const em = { tag: 'em', children: [a] };
  assert.equal(hasNestedAnchorSplit(
    { tag: 'p', children: [{ tag: 'a', children: [em] }] },
    { tag: 'p', children: [{ tag: 'a', children: [{ tag: 'em' }] }, em] },
  ), false);
});

test('标签替换、无关节点移动及 SVG 链接都不归因于嵌套链接拆分', () => {
  const a = { tag: 'a' };
  const nested = { tag: 'a', children: [a] };
  const live = { tag: 'p', children: [nested] };
  assert.equal(hasNestedAnchorSplit(live, { tag: 'p', children: [a, { tag: 'i' }] }), false);
  assert.equal(hasNestedAnchorSplit(
    { tag: 'p', children: [nested, { tag: 'i' }] },
    { tag: 'p', children: [a, { tag: 'a', children: [{ tag: 'i' }] }] },
  ), false);
  assert.equal(hasNestedAnchorSplit({ tag: 'svg', children: [nested] }, { tag: 'svg', children: [a, a] }), false);
});

test('宿主报告只汇总失真用例的链接拆分证据，旧结果计入未确认', (t) => {
  const work = mkdtempSync(join(tmpdir(), 'fl-anchor-'));
  t.after(() => rmSync(work, { recursive: true, force: true }));
  const reportOut = join(work, 'report.md');
  mkdirSync(join(work, 'export'));
  mkdirSync(join(work, 'features', 'popup'), { recursive: true });
  writeFileSync(join(work, 'export', 'dictionaries.local.json'), JSON.stringify({ dictionaries: [] }));
  const rows = [true, false, undefined, undefined, undefined].map((nestedAnchorSplit, i) => {
    const id = `private-synthetic-${i}`;
    const stable = { nestedAnchors: i === 3 ? 0 : 1 };
    writeFileSync(join(work, 'features', 'popup', `${id}.json`), JSON.stringify({ stable }));
    return {
      id, host: 'popup', snapshot: true, reference: true, pass: true,
      fidelity: i === 4 ? 'exact' : 'mismatch', fidelityKinds: { box_rect: 1 }, nestedAnchorSplit,
    };
  });
  writeFileSync(join(work, 'results.local.json'), JSON.stringify(rows));
  writeReport({ work, reportOut });
  const report = readFileSync(reportOut, 'utf8');
  assert.match(report, /其中 3\/4 个含嵌套.*，1 个观察到.*，另 2 个未确认/);
  assert.doesNotMatch(report, /private-synthetic/);
});

test('ancestorsOf 由近到远列出祖先，含根', () => {
  assert.deepEqual(ancestorsOf('1/0/3'), ['1/0', '1', '']);
  assert.deepEqual(ancestorsOf(''), []);
});

test('findCause 沿只有高度不同的祖先下钻，停在宽度不同的节点', () => {
  const ms = [
    { kind: 'box_rect', path: '', reference: rect(0, 0, 480, 900), actual: rect(0, 0, 480, 880) },
    { kind: 'box_rect', path: '1', reference: rect(0, 0, 480, 900), actual: rect(0, 0, 480, 880) },
    { kind: 'box_rect', path: '1/2', reference: rect(8, 40, 300, 60), actual: rect(8, 40, 280, 40) },
    { kind: 'cluster_rect', path: '1/2/0', node_index: 0, reference: [], actual: [] },
    { kind: 'box_rect', path: '1/3', reference: rect(8, 100, 300, 20), actual: rect(8, 80, 300, 20) },
  ];
  assert.deepEqual(findCause(ms), { path: '1/2', aspect: 'width' });
});

test('findCause：结构差异优先，文本差异停在自身', () => {
  assert.deepEqual(findCause([{ kind: 'extra_child', path: '1/0', index: 2 }]), { path: '1/0', aspect: 'structure' });
  assert.deepEqual(findCause([{ kind: 'cluster_rect', path: '1/0/1', node_index: 0 }]), { path: '1/0/1', aspect: 'text' });
  assert.equal(findCause([{ kind: 'meta', field: 'case_id' }]), null);
});

test('attribute：自身机制优先，否则取最近祖先上的子树机制，再按差异形态兜底', () => {
  const byPath = new Map([
    ['1', ['overflow-clip']],
    ['1/0', ['table']],
    ['1/0/0', ['border-box']],
    ['2', ['pseudo-content', 'flex']],
  ]);
  assert.equal(attribute({ path: '1/0/0', aspect: 'width' }, byPath), 'border-box');
  assert.equal(attribute({ path: '1/0/0/4', aspect: 'text' }, byPath), 'table');
  assert.equal(attribute({ path: '2', aspect: 'height' }, byPath), 'flex');
  assert.equal(attribute({ path: '3', aspect: 'text' }, byPath), 'text-layout');
  assert.equal(attribute({ path: '3', aspect: 'structure' }, byPath), 'dom-structure');
});

test('unwrapPaths 摘掉补出的 tbody 并重编路径', () => {
  const tree = {
    path: '',
    tag: 'html',
    children: [
      {
        path: '0',
        tag: 'table',
        children: [{ path: '0/0', tag: 'tbody', children: [{ path: '0/0/0', tag: 'tr' }, { path: '0/0/1', tag: 'tr', children: [{ path: '0/0/1/0', tag: 'td' }] }] }],
      },
    ],
  };
  /** @type {string[]} */
  const hoisted = [];
  const out = unwrapPaths(tree, new Set(['0/0']), hoisted);
  assert.deepEqual(out.children[0].children.map((c) => [c.path, c.tag]), [['0/0', 'tr'], ['0/1', 'tr']]);
  assert.deepEqual(hoisted, ['0/0', '0/1']);
  assert.equal(out.children[0].children[1].children[0].path, '0/1/0');
});

test('slimMismatch 丢掉两端取值，只留结构字段', () => {
  const s = slimMismatch({ kind: 'clusters', path: '1/2', node_index: 3, reference: ['词'], actual: ['词', '头'] });
  assert.deepEqual(s, { kind: 'clusters', path: '1/2', node_index: 3 });
  assert.deepEqual(slimMismatch({ kind: 'meta', field: 'case_id', reference: 'a', actual: 'b' }), { kind: 'meta', field: 'case_id' });
});

test('safeToken 只放行安全记号', () => {
  assert.equal(safeToken('display:table-cell'), 'display:table-cell');
  assert.equal(safeToken('styles.css:font-size'), 'styles.css:font-size');
  assert.equal(safeToken('词头'), 'redacted');
  assert.equal(safeToken('a"b'), 'redacted');
});

test('contentRoots 取最外层的词典元素，跳过 display: none（词典 <style>）', () => {
  const f = [
    { path: '1', dict: null },
    { path: '1/0', dict: 'd01', display: 'none' },
    { path: '1/1', dict: 'd01', display: 'block' },
    { path: '1/1/0', dict: 'd01', display: 'inline' },
  ];
  assert.deepEqual(contentRoots(f), ['1/1']);
});

test('contentDiff 平移到内容根原点再比，宽度不同记阻断层', () => {
  const tree = (/** @type {number} */ dy, /** @type {number} */ w, /** @type {number} */ innerX) => ({
    path: '', tag: 'html', rect: rect(0, 0, 480, 500),
    children: [{ path: '0', tag: 'div', rect: rect(0, dy, w, 100), children: [{ path: '0/0', tag: 'span', rect: rect(innerX, dy + 4, 50, 20) }] }],
  });
  const same = contentDiff(tree(10, 300, 0), tree(30, 300, 0), ['0']);
  assert.equal(same.pass, true);
  assert.equal(same.comparable, 1);
  const inner = contentDiff(tree(10, 300, 0), tree(30, 300, 2), ['0']);
  assert.equal(inner.pass, false);
  assert.deepEqual(inner.cause, { path: '0/0', aspect: 'position' });
  const wide = contentDiff(tree(10, 300, 0), tree(10, 280, 0), ['0']);
  assert.equal(wide.comparable, 0);
  assert.deepEqual(wide.blockers, ['0']);
});

test('contentDiff 按段比对（fl-tree/2）：段数不同单独成类，段数相同逐段比', () => {
  const tree = (/** @type {any} */ fragments) => ({
    path: '', tag: 'html', rect: rect(0, 0, 480, 500),
    children: [{ path: '0', tag: 'div', rect: rect(0, 0, 300, 100), children: [{ path: '0/0', tag: 'span', rect: rect(0, 0, 300, 40), fragments }] }],
  });
  const two = [rect(200, 0, 100, 20), rect(0, 20, 60, 20)];
  assert.equal(contentDiff(tree(two), tree(two), ['0']).pass, true);
  // 一段写出与省略等价。
  assert.equal(contentDiff(tree(undefined), tree([rect(0, 0, 300, 40)]), ['0']).pass, true);
  const count = contentDiff(tree(two), tree(undefined), ['0']);
  assert.equal(count.pass, false);
  assert.deepEqual(count.cause, { path: '0/0', aspect: 'position' });
  const moved = contentDiff(tree(two), tree([two[0], rect(0, 20, 64, 20)]), ['0']);
  assert.equal(moved.pass, false);
  assert.deepEqual(moved.cause, { path: '0/0', aspect: 'position' });
});

test('scCssToken 白名单：丢弃 --* 自定义属性名与自定义计数样式名', () => {
  assert.equal(scCssToken('inline:font-size'), 'inline:font-size');
  assert.equal(scCssToken('styles.css:-webkit-text-stroke'), 'styles.css:-webkit-text-stroke');
  assert.equal(scCssToken('styles.css:--entry-color'), null);
  assert.equal(scCssToken('inline:--x'), null);
  assert.equal(scCssToken('list-style-type:decimal'), 'list-style-type:decimal');
  assert.equal(scCssToken('list-style-type:<string>'), 'list-style-type:<string>');
  assert.equal(scCssToken('list-style-type:my-dict-markers'), null);
  assert.equal(scCssToken('display:table-cell'), 'display:table-cell');
  assert.equal(scCssToken('vertical-align:<length>'), 'vertical-align:<length>');
  assert.equal(scCssToken('pseudo::before'), 'pseudo::before');
  assert.equal(scCssToken('unknown:font-size'), null);
  assert.equal(scCssToken('display:词'), null);
});

test('isRowGroupOnly：只放过补 tbody 那层的边框级几何差', () => {
  const rect = (/** @type {number} */ x, /** @type {number} */ h) => ({ x, y: 0, width: 100, height: h });
  // 表格 1/2：原有 thead 在 1/2/0；补出的 tbody 摘掉后，它的两行上提为 1/2/1、1/2/2。
  const fixes = ['1/2/1', '1/2/2'];
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/2/1', reference: rect(0, 20), actual: rect(0, 20.5) }], fixes), true);
  // 同表里原有的 thead 不在补出的那一层。
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/2/0', reference: rect(0, 20), actual: rect(0, 20.5) }], fixes), false);
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/2/0/0', reference: rect(0, 20), actual: rect(0, 20.5) }], fixes), false);
  assert.equal(
    isRowGroupOnly([{ kind: 'cluster_rect', path: '1/2/2/0', reference: [rect(1, 10)], actual: [rect(1.5, 10)] }], fixes),
    true,
  );
  // 9×14px 级的差异不算。
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/2/1', reference: rect(0, 20), actual: rect(9, 34) }], fixes), false);
  // 表格自身或表格外的差异不算。
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/2', reference: rect(0, 20), actual: rect(0, 21) }], fixes), false);
  assert.equal(isRowGroupOnly([{ kind: 'box_rect', path: '1/3', reference: rect(0, 20), actual: rect(0, 21) }], fixes), false);
  // 结构差异不算。
  assert.equal(isRowGroupOnly([{ kind: 'children', path: '1/2/1' }], fixes), false);
  assert.equal(isRowGroupOnly([], fixes), false);
});

test('assertReferencesFound：有快照却静默缺参考答案时报红', () => {
  assert.doesNotThrow(() => assertReferencesFound([{ snapshot: true, reference: true }, { snapshot: true, reference: false, referenceError: 'font-fallback' }]));
  assert.throws(() => assertReferencesFound([{ snapshot: true, reference: false, referenceError: 'missing' }]), /variant/);
});

test('variantOf 与参考端同口径（8 段）', () => {
  assert.equal(variantOf('480x480'), 'w480-h480-dpr1-f16-lhnormal-hor-light-s1');
});

test('trackedLocation：仓库内只放行 gitignore 忽略的位置，仓库外照旧放行', () => {
  const repo = resolve(dirname(fileURLToPath(import.meta.url)), '..', '..', '..');
  // 拒绝：大小写变体（Windows 上就是 conformance/corpus）、仓库根下新建目录、相似前缀、已跟踪目录、仓库根。
  for (const p of ['Conformance/Corpus/x', 'conformance/CORPUS/dict/x', 'conformance/corpus/x', 'fushi-out', 'conformance/local-dictX/fushi', 'docs', '']) {
    assert.notEqual(trackedLocation(join(repo, p)), null, p);
  }
  // 放行：gitignore 的 local-dict（含尚不存在的子目录）与仓库外。
  assert.equal(trackedLocation(join(repo, 'conformance', 'local-dict', 'fushi', 'not-yet', 'r.md')), null);
  assert.equal(trackedLocation(join(tmpdir(), 'fl-host-out')), null);
});
