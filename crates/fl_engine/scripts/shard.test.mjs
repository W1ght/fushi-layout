import test from 'node:test';
import assert from 'node:assert/strict';
import { parseShard, shardVariants } from './shard.mjs';

test('解析 i/n，拒绝越界、负数、前导零和缺项', () => {
  assert.deepEqual(parseShard('0/3'), { index: 0, count: 3 });
  assert.deepEqual(parseShard('2/3'), { index: 2, count: 3 });
  for (const bad of ['3/3', '1/0', '-1/3', '01/3', '1/03', '1', '/3', 'a/b', '1/3/4', '']) {
    assert.throws(() => parseShard(bad), /--shard/, bad);
  }
});

test('各片按矩阵原序、互不重叠，并起来恰为全集', () => {
  const variants = ['a', 'b', 'c', 'd', 'e'];
  for (const count of [1, 2, 3, 5, 7]) {
    const parts = Array.from({ length: count }, (_, index) => shardVariants(variants, { index, count }));
    const merged = parts.flat();
    assert.equal(merged.length, variants.length, `count=${count}`);
    assert.deepEqual([...merged].sort(), variants, `count=${count}`);
    for (const part of parts) assert.deepEqual(part, variants.filter(v => part.includes(v)), '片内保持原序');
  }
  assert.deepEqual(shardVariants(variants, { index: 1, count: 3 }), ['b', 'e']);
  assert.deepEqual(shardVariants(variants, null), variants);
});
