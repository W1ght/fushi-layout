import { test } from 'node:test';
import assert from 'node:assert/strict';
import { chooseSpdx, spdxAlternatives } from './spdx.mjs';

test('SPDX：AND 优先于 OR，括号与旧式 / 写法', () => {
  assert.deepEqual(spdxAlternatives('MIT'), [['MIT']]);
  assert.deepEqual(spdxAlternatives('MIT OR Apache-2.0'), [['MIT'], ['Apache-2.0']]);
  assert.deepEqual(spdxAlternatives('MIT/Apache-2.0'), [['MIT'], ['Apache-2.0']]);
  assert.deepEqual(spdxAlternatives('(MIT OR Apache-2.0) AND Unicode-3.0'), [['MIT', 'Unicode-3.0'], ['Apache-2.0', 'Unicode-3.0']]);
  assert.deepEqual(spdxAlternatives('MIT OR Apache-2.0 AND BSD-3-Clause'), [['MIT'], ['Apache-2.0', 'BSD-3-Clause']]);
  assert.deepEqual(spdxAlternatives('Apache-2.0 WITH LLVM-exception OR MIT'), [['Apache-2.0 WITH LLVM-exception'], ['MIT']]);
  assert.throws(() => spdxAlternatives('(MIT OR'), /不完整|括号/);
  assert.throws(() => spdxAlternatives('MIT Apache-2.0'), /多余/);
});

test('SPDX：AND 的每一项都要有文本才可选，优先含 MIT 的方案', () => {
  const have = (/** @type {string[]} */ ids) => (/** @type {string} */ id) => ids.includes(id);
  assert.deepEqual(chooseSpdx('MIT OR Apache-2.0', have(['MIT', 'Apache-2.0'])), ['MIT']);
  assert.deepEqual(chooseSpdx('Apache-2.0 OR MIT', have(['MIT', 'Apache-2.0'])), ['MIT']);
  // 只有 MIT 文本时，「MIT AND Unicode-3.0」不能只按 MIT 处理。
  assert.equal(chooseSpdx('MIT AND Unicode-3.0', have(['MIT'])), null);
  assert.deepEqual(chooseSpdx('(MIT OR Apache-2.0) AND BSD-3-Clause', have(['MIT', 'BSD-3-Clause'])), ['MIT', 'BSD-3-Clause']);
  assert.deepEqual(chooseSpdx('BSD-3-Clause', have(['MIT', 'BSD-3-Clause'])), ['BSD-3-Clause']);
});
