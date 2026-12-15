import assert from 'node:assert/strict';
import { mkdtempSync, writeFileSync, rmSync, mkdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { scan, summarize } from './dom_usage.mjs';

function record(calls) {
  return { features: ['canvas', 'canvas'], scripts: true, external: false,
    runtime: { calls, mediaDenied: 0, errors: Object.keys(calls).length } };
}

test('按受影响文档数优先，其次按次数；缺测和超限不计成功', () => {
  const summary = summarize([record({ getContext: 1, play: 5 }), record({ getContext: 1 }),
    { ...record({}), runtime: { failure: 'budget' } }, null], true);
  assert.equal(summary.documents, 4);
  assert.equal(summary.failed, 1);
  assert.equal(summary.features.canvas, 3);
  assert.equal(summary.runtime.measured, 2);
  assert.equal(summary.runtime.affected, 2);
  assert.equal(summary.runtime.errors, 2);
  const denied = summarize([{...record({}), runtime:{calls:{}, errors:0, mediaDenied:3}}], true);
  assert.equal(denied.runtime.mediaDenied, 1);
  assert.equal(denied.runtime.errors, 0);
  assert.equal(summary.runtime.failures.budget, 1);
  assert.deepEqual(summary.runtime.ranking, [
    { api: 'getContext', documents: 2, calls: 2 },
    { api: 'play', documents: 1, calls: 5 },
  ]);
  assert.equal(summarize([record({})], false).runtime, null);
  assert.throws(() => summarize([{ ...record({}), features: ['private'] }], true));
  assert.throws(() => summarize([record({ 'file:///secret': 1 })], true));
});

test('跨目录去重，不输出路径、哈希、正文或非 HTML 文件', t => {
  const root = mkdtempSync(join(tmpdir(), 'fl-usage-'));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  mkdirSync(join(root, 'private'));
  writeFileSync(join(root, 'private', 'a.html'), 'secret');
  writeFileSync(join(root, 'b.HTML'), 'secret');
  writeFileSync(join(root, 'c.txt'), 'ignore');
  const summary = scan(root, false, bytes => {
    assert.equal(bytes.toString(), 'secret');
    return record({});
  });
  assert.equal(summary.documents, 1);
  assert.equal(summary.duplicates, 1);
  assert.doesNotMatch(JSON.stringify(summary), /secret|private|fl-usage|[a-f0-9]{64}/);
});

test('只读当前模板，解出压缩和普通定义，跳过已删模板，不接受损坏数据', async t => {
  const { DatabaseSync } = await import('node:sqlite');
  const { zstdCompressSync } = await import('node:zlib');
  const { templateSides, readTemplates } = await import('./srs_templates.mjs');
  const dir = mkdtempSync(join(tmpdir(), 'fl-srs-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const key = Buffer.alloc(17, 3);
  const head = Buffer.concat([Buffer.from([2, 0]), Buffer.alloc(16), key, Buffer.from([0])]);
  const front = '日本語'.repeat(30);
  const data = Buffer.from(JSON.stringify({ front, back: 'B' }));
  const body = Buffer.concat([head, Buffer.from([128 | (data.length & 127), data.length >> 7]), data]);
  const len = Buffer.alloc(4);
  len.writeUInt32LE(body.length);
  const compressed = Buffer.concat([len, zstdCompressSync(body)]);
  const row = { kind: 2, fmt: 4, flags: 4, key, body };
  assert.deepEqual(templateSides(row).map(v => v.toString()), [front, 'B']);
  assert.throws(() => templateSides({ ...row, fmt: 5 }));
  assert.throws(() => templateSides({ ...row, body: body.subarray(0, -1) }));
  assert.throws(() => templateSides({ ...row, flags: 6, body: Buffer.alloc(4, 255) }));
  const db = new DatabaseSync(join(dir, 'srs4.db'));
  try {
    db.exec('CREATE TABLE ops(k INTEGER, kind INTEGER, fmt INTEGER, flags INTEGER, body BLOB);' +
      'CREATE TABLE reg_ix(k INTEGER, ekind INTEGER, state INTEGER, key BLOB)');
    const op = db.prepare('INSERT INTO ops VALUES(?,2,4,?,?)');
    const index = db.prepare('INSERT INTO reg_ix VALUES(?,?,?,?)');
    op.run(1, 6, compressed);
    index.run(1, 2, 2, key);
    const deleted = Buffer.from('{"deleted":true}');
    op.run(2, 4, Buffer.concat([head, Buffer.from([deleted.length]), deleted]));
    index.run(2, 2, 2, key);
    op.run(3, 4, Buffer.from('private'));
    index.run(3, 2, 1, key);
    index.run(3, 3, 2, key);
  } finally {
    db.close();
  }
  const report = await readTemplates(dir);
  assert.deepEqual(report.sides.map(v => v.toString()), [front, 'B']);
  assert.equal(report.deleted, 1);
});
