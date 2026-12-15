import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { compareDirs, compareManifests, firstDifference, manifestOf, renderRequest } from './determinism.mjs';

test('首处差异给出偏移、行号和两边的行', () => {
  assert.equal(firstDifference(Buffer.from('a\nb\n'), Buffer.from('a\nb\n')), null);
  assert.deepEqual(firstDifference(Buffer.from('x\n"w": 1.5\n'), Buffer.from('x\n"w": 1.25\n')),
    { offset: 9, line: 2, a: '"w": 1.5', b: '"w": 1.25' });
  // 一边是另一边的前缀也算不同。
  assert.equal(firstDifference(Buffer.from('ab'), Buffer.from('abc'))?.offset, 2);
});

test('目录比较列出缺失、多余与内容差异', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'fl-det-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const put = (/** @type {string} */ dir, /** @type {string} */ file, /** @type {string} */ text) => {
    mkdirSync(join(root, dir, 'v'), { recursive: true });
    writeFileSync(join(root, dir, 'v', file), text);
  };
  for (const d of ['a', 'b', 'c']) put(d, 'same.json', '{}\n');
  put('a', 'diff.json', '1\n');
  put('b', 'diff.json', '1\n');
  put('c', 'diff.json', '2\n');
  put('a', 'only-a.json', '');
  put('c', 'only-c.json', '');
  const dirs = ['a', 'b', 'c'].map((d) => join(root, d));
  const { files, problems } = compareDirs(dirs);
  assert.equal(files, 3);
  assert.equal(problems.length, 4);
  assert.ok(problems.some((p) => p.includes('缺少 v/only-a.json') && p.startsWith(dirs[1])));
  assert.ok(problems.some((p) => p.startsWith('v/diff.json 不一致') && p.includes(dirs[2])));
  assert.ok(problems.some((p) => p.includes('多出 v/only-c.json')));
  assert.deepEqual(compareDirs(dirs.slice(0, 1).concat(dirs.slice(0, 1))).problems, []);
});

test('渲染请求：默认后端组不传 --glyph-metrics，产物路径按后端、组合、语料分层', () => {
  const variant = { id: 'w360', args: ['--viewport', '360x640'] };
  const base = { suite: 'corpus', root: '/r', id: 'dict/mdx/a.html', scripts: true, variant, outDir: '/o' };
  const plain = renderRequest({ ...base, step: 0, backend: null });
  assert.equal(plain.stem, 'default/w360/corpus/dict/mdx/a');
  assert.ok(!plain.argv.includes('--glyph-metrics'));
  assert.ok(plain.argv.includes('--scripts') && !plain.argv.includes('--step'));
  const dw = renderRequest({ ...base, step: 2, backend: 'directwrite' });
  assert.equal(dw.stem, 'directwrite/w360-step2/corpus/dict/mdx/a');
  assert.deepEqual(dw.argv.slice(dw.argv.indexOf('--step'), dw.argv.indexOf('--step') + 2), ['--step', '2']);
  assert.equal(dw.argv[dw.argv.indexOf('--glyph-metrics') + 1], 'directwrite');
  for (const flag of ['--out', '--frame-out', '--png-out']) assert.ok(dw.argv.includes(flag));
  assert.ok(!dw.argv.includes('--display-list-out'));
});

test('相对仓库根的路径一律用 / 拼接，绝对路径保持原样', () => {
  const variant = { id: 'w360', args: [] };
  const rel = renderRequest({ suite: 'regression', root: 'crates/fl_engine/tests/corpus', id: 'a/b.html', scripts: false,
    step: 0, variant, backend: null, outDir: 'determinism-out' });
  assert.equal(rel.argv[0], 'crates/fl_engine/tests/corpus/a/b.html');
  assert.equal(rel.argv[rel.argv.indexOf('--png-out') + 1], 'determinism-out/default/w360/regression/a/b.png');
  const abs = renderRequest({ suite: 'corpus', root: 'C:\\r\\', id: 'x.html', scripts: false, step: 0, variant,
    backend: null, outDir: '/o' });
  assert.equal(abs.argv[0], 'C:\\r\\x.html');
  assert.equal(abs.argv[abs.argv.indexOf('--out') + 1], '/o/default/w360/corpus/x.l1.json');
});

test('摘要：按文件给出 SHA-256，比较时列出缺失、多余与哈希不同', (t) => {
  const root = mkdtempSync(join(tmpdir(), 'fl-det-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, 'a', 'v'), { recursive: true });
  writeFileSync(join(root, 'a', 'v', 'x.json'), 'abc');
  const a = manifestOf(join(root, 'a'));
  assert.deepEqual(a, { 'v/x.json': 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad' });
  mkdirSync(join(root, 'empty'));
  assert.throws(() => manifestOf(join(root, 'empty')), /没有任何文件/);
  const same = compareManifests([{ name: 'a', files: a }, { name: 'b', files: { ...a } }]);
  assert.deepEqual(same, { files: 1, problems: [], differing: [] });
  const r = compareManifests([
    { name: 'a', files: { 'p.json': '1', 'q.json': '2' } },
    { name: 'b', files: { 'p.json': '1', 'q.json': '3' } },
    { name: 'c', files: { 'p.json': '1', 'r.json': '4' } },
  ]);
  assert.equal(r.files, 2);
  assert.deepEqual(r.differing, ['q.json', 'r.json']);
  assert.ok(r.problems.includes('q.json 哈希不同（a 对 b）'));
  assert.ok(r.problems.includes('c 缺少 q.json'));
  assert.ok(r.problems.includes('c 多出 r.json'));
  assert.throws(() => compareManifests([{ name: 'a', files: {} }]), /至少需要两份/);
});
