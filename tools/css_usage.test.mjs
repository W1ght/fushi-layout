import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { scan, summarize } from './css_usage.mjs';

test('以受影响文档数排序，不放大同页重复的声明', () => {
  const r = summarize('srs', { measured: 3, failed: 1, totals: {
    'gap:property:cursor': [1, 10], 'gap:value:display': [2, 2], 'selector:child': [2, 7],
  } });
  assert.equal(r.gaps[0].key, 'gap:value:display');
  assert.equal(r.usage[0].occurrences, 7);
  assert.equal(r.failed, 1);
});

test('拒绝私有键、原始取值、损坏计数和未知内容类别', () => {
  for (const key of ['property:secret', 'at:private', 'selector:.private', 'value:content:secret', 'gap:at:secret', 'value:display:none:extra', '__proto__']) {
    assert.throws(() => summarize('reader', { measured: 1, failed: 0, totals: { [key]: [1, 1] } }));
  }
  for (const pair of [[2, 2], [1, 0], [-1, 2], [1, '2'], [1, 1.5]]) {
    assert.throws(() => summarize('reader', { measured: 1, failed: 0, totals: { 'property:width': pair } }));
  }
  assert.throws(() => summarize('private', { measured: 1, failed: 0, totals: {} }));
});

test('跨目录去重，坏编码、工具异常和未测文件单列，汇总不含任何路径或正文', t => {
  const dir = mkdtempSync(join(tmpdir(), 'fl-css-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  mkdirSync(join(dir, 'private'));
  for (const name of ['a.html', 'private/b.htm']) writeFileSync(join(dir, name), 'private');
  writeFileSync(join(dir, 'invalid.html'), Buffer.from([255]));
  writeFileSync(join(dir, 'failed.html'), 'secret');
  writeFileSync(join(dir, 'empty.html'), '');
  const r = scan(dir, 'popup', html => {
    if (html === 'secret') throw new Error('secret-path');
    return { 'property:margin': 7 };
  });
  assert.equal(r.measured, 1);
  assert.equal(r.failed, 3);
  assert.equal(r.duplicates, 1);
  assert.deepEqual(r.usage, [{ key: 'property:margin', documents: 1, occurrences: 7 }]);
  assert.doesNotMatch(JSON.stringify(r), /private|secret|\.html|fl-css-|[a-f0-9]{64}/);
});
