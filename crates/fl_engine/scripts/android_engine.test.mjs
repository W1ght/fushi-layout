import { test } from 'node:test';
import assert from 'node:assert/strict';
import { outputDirs, shQuote } from './android_engine.mjs';

test('设备 shell 单引号转义', () => {
  assert.equal(shQuote("a b"), "'a b'");
  assert.equal(shQuote("it's"), "'it'\\''s'");
});

test('产物目录取自全部输出旗标，去重排序；绝对路径与反斜杠报错', () => {
  const dirs = outputDirs([
    ['x.html', '--out', 'o/default/v/a.l1.json', '--png-out', 'o/default/v/a.png', '--case-id', 'x.html'],
    ['y.html', '--frame-out', 'o/directwrite/v/sub/y.frame.json', '--display-list-out', 'o/default/v/a.dl.json'],
  ]);
  assert.deepEqual(dirs, ['o/default/v', 'o/directwrite/v/sub']);
  assert.throws(() => outputDirs([['--out', '/abs/a.json']]), /相对仓库根/);
  assert.throws(() => outputDirs([['--out', 'o\\a.json']]), /相对仓库根/);
});
