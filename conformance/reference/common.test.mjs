// common.mjs 的单测（node --test，只用内置模块，不需要浏览器）。
import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { test } from 'node:test';

import {
  buildDump,
  matrixCliDefaults,
  matrixSetters,
  matrixVariant,
  outputBase,
  parseCli,
  validateMatrixCli,
} from './common.mjs';

test('parseCli + validateMatrixCli：承接全部 7 个矩阵维度', () => {
  const opt = matrixCliDefaults('/tmp/out');
  parseCli(
    [
      '--viewport',
      '390x844',
      '--dpr',
      '3',
      '--font-size',
      '20',
      '--line-height',
      '1.5',
      '--writing-mode',
      'vertical-rl',
      '--theme',
      'dark',
      '--ui-scale',
      '1.25',
      'a.html',
    ],
    opt,
    matrixSetters(opt),
  );
  validateMatrixCli(opt);
  assert.deepEqual(opt.inputs, [resolve('a.html')]);
  assert.deepEqual(matrixVariant(opt), { vw: 390, vh: 844, variant: 'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1.25' });
});

test('parseCli：未知参数、缺参数、原型链上的键都拒绝', () => {
  const opt = matrixCliDefaults('/tmp/out');
  assert.throws(() => parseCli(['--bogus'], opt, matrixSetters(opt)), /未知参数 --bogus/);
  assert.throws(() => parseCli(['--dpr'], opt, matrixSetters(opt)), /--dpr 缺参数/);
  assert.throws(() => parseCli(['--toString', 'x'], opt, matrixSetters(opt)), /未知参数/);
});

test('validateMatrixCli：非法视口 / DPR / 维度抛错，空输入默认跑冒烟语料', () => {
  const bad = (patch) => () => validateMatrixCli({ ...matrixCliDefaults('/o'), ...patch });
  assert.throws(bad({ viewport: '360' }), /--viewport/);
  assert.throws(bad({ viewport: '0x640' }), /--viewport/);
  assert.throws(bad({ dpr: 0 }), /--dpr/);
  assert.throws(bad({ theme: 'neon' }), /--theme/);
  const ok = matrixCliDefaults('/o');
  validateMatrixCli(ok);
  assert.equal(ok.inputs.length, 1);
  assert.match(ok.inputs[0], /corpus[\\/]smoke$/);
});

test('outputBase：越界路径拒绝', () => {
  const out = resolve('/tmp/out');
  assert.equal(outputBase(out, 'smoke/latin/basic.html', 'v'), resolve(out, 'smoke/latin/basic', 'v'));
  assert.throws(() => outputBase(out, '../../x.html', 'v'), /越界/);
  assert.throws(() => outputBase(out, 'a.html', '../../v'), /越界/);
});

test('buildDump：fl-tree/1 结构', () => {
  const d = buildDump({ engine: 'e', caseId: 'c.html', variant: 'v', vw: 1, vh: 2, dpr: 3 }, { path: '' });
  assert.deepEqual(d, {
    schema: 'fl-tree/1',
    meta: { engine: 'e', case_id: 'c.html', variant: 'v', viewport: { width: 1, height: 2 }, device_pixel_ratio: 3 },
    root: { path: '' },
  });
});
