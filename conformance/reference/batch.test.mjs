// batch.mjs 参数解析与比对范围的单测（node --test，只用内置模块，不需要 Chromium）。
// 用法：node --test conformance/reference/batch.test.mjs
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

import { buildBatchArgs, buildExtractArgs, isInsideCorpus, parseArgs } from './batch.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const corpus = resolve(here, '..', 'corpus');
const batchScript = join(here, 'batch.mjs');

test('比对范围与提取范围一致：输入以 --scope 传给 batch', () => {
  const latin = join(corpus, 'smoke', 'latin');
  const opt = parseArgs(['--actual', join(tmpdir(), 'actual'), latin]);
  assert.deepEqual(opt.inputs, [latin]);
  const args = buildBatchArgs(opt, join(tmpdir(), 'r.json'), false);
  assert.equal(args[1], corpus, '语料根仍是整个 corpus/（case_id 相对它计算）');
  const scopes = args.flatMap((a, i) => (a === '--scope' ? [args[i + 1]] : []));
  assert.deepEqual(scopes, [latin]);
  assert.ok(!args.includes('--baseline'));
});

test('默认输入为 corpus/smoke，且同样限定比对范围', () => {
  const opt = parseArgs(['--actual', join(tmpdir(), 'actual')]);
  const args = buildBatchArgs(opt, join(tmpdir(), 'r.json'), true);
  const scopes = args.flatMap((a, i) => (a === '--scope' ? [args[i + 1]] : []));
  assert.deepEqual(scopes, [join(corpus, 'smoke')]);
  assert.ok(args.includes('--baseline'));
});

test('isInsideCorpus：语料根内为真，外部为假', () => {
  assert.ok(isInsideCorpus(corpus));
  assert.ok(isInsideCorpus(join(corpus, 'smoke', 'latin', 'basic.html')));
  assert.ok(!isInsideCorpus(here));
  assert.ok(!isInsideCorpus(tmpdir()));
});

test('指定 --actual 时语料外输入是用法错误（退出码 2，在提取前拒绝）', () => {
  const res = spawnSync(process.execPath, [batchScript, '--actual', tmpdir(), tmpdir()], {
    encoding: 'utf8',
  });
  assert.equal(res.status, 2, res.stderr);
  assert.match(res.stderr, /必须位于/);
});

test('并发度缺参或非法时在提取前退出', () => {
  for (const values of [[], ['0'], ['-1'], ['1.5'], ['1e2'], ['4x'], ['9007199254740993']]) {
    const res = spawnSync(process.execPath, [batchScript, '--concurrency', ...values], {
      encoding: 'utf8',
    });
    assert.equal(res.status, 2, res.stderr);
    assert.match(res.stderr, /--concurrency (缺参数|必须是正整数)/);
  }
});

test('提取与比对都按完整 7 维组合 id：extract.mjs 收到全部维度，batch 不做 4 维去重', () => {
  const opt = parseArgs(['--actual', join(tmpdir(), 'actual')]);
  const args = buildBatchArgs(opt, join(tmpdir(), 'r.json'), false);
  assert.ok(!args.includes('--active-dims'));
  const v = {
    id: 'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1',
    viewport: '390x844',
    device_pixel_ratio: 3,
    font_size_px: 20,
    line_height: '1.5',
    writing_mode: 'vertical-rl',
    theme: 'dark',
    ui_scale: 1,
    core: true,
  };
  const ex = buildExtractArgs(v, opt);
  const flag = (name) => ex[ex.indexOf(name) + 1];
  assert.equal(flag('--concurrency'), '1');
  assert.equal(flag('--viewport'), '390x844');
  assert.equal(flag('--dpr'), '3');
  assert.equal(flag('--font-size'), '20');
  assert.equal(flag('--line-height'), '1.5');
  assert.equal(flag('--writing-mode'), 'vertical-rl');
  assert.equal(flag('--theme'), 'dark');
  assert.equal(flag('--ui-scale'), '1');
  assert.deepEqual(ex.slice(-opt.inputs.length), opt.inputs);

  const parallel = parseArgs(['--concurrency', '4', ...opt.inputs]);
  const expected = [...ex];
  expected[expected.indexOf('--concurrency') + 1] = '4';
  assert.deepEqual(buildExtractArgs(v, parallel), expected);
  assert.ok(!args.includes('--concurrency'));
});
