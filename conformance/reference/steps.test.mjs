// steps.mjs 的纯函数单测（node --test，不需要浏览器）。
import assert from 'node:assert/strict';
import test from 'node:test';

import { buildStepExecJs, parseStepBlocks, stepVariantId, validateSteps } from './steps.mjs';

test('解析 fl-steps 块（按文档顺序拼接）并生成带步号的 variant id', () => {
  const steps = parseStepBlocks([
    `[
      { "click": "#t1" },
      { "set_value": "#q", "value": "lantern" }
    ]`,
    '   ',
    `[{ "toggle_details": "details.note" }]`,
  ]);
  assert.deepEqual(steps, [
    { action: 'click', selector: '#t1' },
    { action: 'set_value', selector: '#q', value: 'lantern' },
    { action: 'toggle_details', selector: 'details.note' },
  ]);
  const v = 'w360-h640-dpr2-f16-lhnormal-hor-light-s1';
  assert.equal(stepVariantId(v, 0), v);
  assert.equal(stepVariantId(v, 1), `${v}-step1`);
  assert.throws(() => stepVariantId(v, -1));
  assert.match(buildStepExecJs(steps[0]), /el\.click\(\)/);
});

test('toggle_details 只改 open 并等待原生 toggle 事件，不手动派发；非 <details> 报错', () => {
  const js = buildStepExecJs({ action: 'toggle_details', selector: '#d' });
  assert.doesNotMatch(js, /dispatchEvent/);
  assert.match(js, /addEventListener\('toggle'/);
  assert.match(js, /instanceof HTMLDetailsElement/);
  assert.doesNotThrow(() => new Function(js));
});

test('set_value 只作用于表单控件', () => {
  const js = buildStepExecJs({ action: 'set_value', selector: '#q', value: 'a"b' });
  assert.match(js, /instanceof HTMLInputElement/);
  assert.ok(js.includes(JSON.stringify('a"b')));
  assert.doesNotThrow(() => new Function(js));
});

test('非法步骤声明被拒绝', () => {
  assert.throws(() => validateSteps('not-an-array'));
  assert.throws(() => validateSteps([{ click: '' }]));
  assert.throws(() => validateSteps([{ click: '#a', focus: '#b' }]));
  assert.throws(() => validateSteps([{ sleep: 1000 }]));
  assert.throws(() => validateSteps([{ set_value: '#q' }]));
  assert.throws(() => validateSteps([{ click: '#a', value: 'x' }]));
  assert.throws(() => parseStepBlocks(['{bad json']), /无法解析/);
});
