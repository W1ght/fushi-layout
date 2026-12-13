import assert from 'node:assert/strict';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { test } from 'node:test';
import { compareCase, outputPaths } from './conformance_output.mjs';

test('未指定输出目录时保留旧路径，包括自定义的格子结果文件', () => {
  const root = join('conformance', 'out');
  assert.deepEqual(outputPaths(root, {}), {
    reference: join(root, 'reference'),
    engineDir: join(root, 'engine'),
    regressionDir: join(root, 'engine-regression'),
    results: join(root, 'engine-results.json'),
    report: join(root, 'engine-batch-report.json'),
  });
  const results = join('custom', 'ratchet.json');
  assert.equal(outputPaths(root, { results }).report, join('custom', 'engine-batch-report.json'));
});

test('两套参考输出互不覆盖，显式参考路径和结果文件仍然优先', () => {
  const win = outputPaths('out', { outputDir: 'windows' });
  const linux = outputPaths('out', { outputDir: 'linux' });
  for (const path of Object.values(win)) assert.equal(dirname(path), 'windows');
  for (const path of Object.values(linux)) assert.equal(dirname(path), 'linux');
  const custom = outputPaths('out', { outputDir: 'linux', reference: 'ref', results: 'cells.json' });
  assert.deepEqual(custom, { ...linux, reference: 'ref', results: 'cells.json' });
});

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'fl-run-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const ref = join(dir, 'reference.json');
  writeFileSync(ref, 'ref');
  return { ref, act: join(dir, 'w360.json'), detail: join(dir, 'w360.diff') };
}

test('渲染失败时旧转储和失败过程写出的转储都不参与 batch', (t) => {
  const { ref, act, detail } = fixture(t);
  for (const status of [1, 0]) {
    writeFileSync(act, 'ref');
    const pass = compareCase(ref, act, () => {
      assert.ok(!existsSync(act));
      if (status === 1) writeFileSync(act, 'partial');
      return { status, stderr: 'render error' };
    }, () => assert.fail('无有效输出不应调用 diff'));
    assert.equal(pass, false);
    assert.ok(!existsSync(act));
    assert.match(readFileSync(detail, 'utf8'), /render error/);
    assert.equal(readFileSync(ref, 'utf8'), 'ref');
  }
});

test('重跑通过后只移除该变体的旧差异', (t) => {
  const { ref, act, detail } = fixture(t);
  const other = join(dirname(act), 'w390.diff');
  writeFileSync(other, 'other');
  const render = () => {
    writeFileSync(act, 'current');
    return { status: 0, stderr: '' };
  };
  assert.equal(compareCase(ref, act, render, () => ({ status: 1, stdout: 'delta', stderr: '' })), false);
  assert.equal(readFileSync(detail, 'utf8'), 'delta');
  assert.equal(compareCase(ref, act, render, () => ({ status: 0, stdout: '', stderr: '' })), true);
  assert.ok(!existsSync(detail));
  assert.equal(readFileSync(other, 'utf8'), 'other');
  assert.equal(readFileSync(act, 'utf8'), 'current');
});

test('拒绝用被测转储覆盖参考文件', (t) => {
  const { ref } = fixture(t);
  assert.throws(() => compareCase(ref, ref, assert.fail, assert.fail), /同一个文件/);
  assert.equal(readFileSync(ref, 'utf8'), 'ref');
});
