// matrix_inject.mjs 的纯函数单测（node --test，不需要浏览器）。
import assert from 'node:assert/strict';
import test from 'node:test';

import {
  LAYER_ORDER_ATTR,
  MATRIX_DEFAULTS,
  buildMatrixCss,
  buildMatrixInjectScript,
  formatVariantId,
  validateMatrixOptions,
} from './matrix_inject.mjs';

const BASE = { vw: 360, vh: 640, ...MATRIX_DEFAULTS };

test('variant id 始终含全部 7 个维度，默认值也写出来', () => {
  assert.equal(formatVariantId(BASE), 'w360-h640-dpr2-f16-lhnormal-hor-light-s1');
  assert.equal(
    formatVariantId({
      vw: 390,
      vh: 844,
      dpr: 3,
      fontSize: 20,
      lineHeight: '1.5',
      writingMode: 'vertical-rl',
      theme: 'dark',
      uiScale: 1,
    }),
    'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1',
  );
  assert.equal(
    formatVariantId({
      vw: 1920,
      vh: 1080,
      dpr: 1,
      fontSize: 14,
      lineHeight: '2.0',
      writingMode: 'horizontal-tb',
      theme: 'sepia',
      uiScale: 1.25,
    }),
    'w1920-h1080-dpr1-f14-lh2.0-hor-sepia-s1.25',
  );
});

test('CSS 构造按 ui_scale 缩放字号、只对 data-fl-flow="neutral" 注入横竖排、默认也注入主题', () => {
  const css = buildMatrixCss({
    fontSize: 16,
    lineHeight: '1.5',
    writingMode: 'vertical-rl',
    theme: 'sepia',
    uiScale: 1.25,
  });
  assert.match(css, /^@layer __fl_matrix_base \{/);
  assert.match(css, /font-size: 20px; line-height: 1\.5;/);
  assert.match(css, /:where\(html\[data-fl-flow="neutral"\]\) \{ writing-mode: vertical-rl; \}/);
  assert.match(css, /--fl-bg: #f4ecd8; --fl-fg: #3b2f1e;/);
  assert.match(css, /data-fl-theme="fixed"/);

  const light = buildMatrixCss(MATRIX_DEFAULTS);
  assert.match(light, /color-scheme: light; --fl-bg: #ffffff;/);
  assert.match(light, /writing-mode: horizontal-tb/);
});

test('注入脚本同时挂 adoptedStyleSheets 与层顺序标记 <style>', () => {
  const script = buildMatrixInjectScript(MATRIX_DEFAULTS);
  assert.match(script, /document\.adoptedStyleSheets/);
  assert.ok(script.includes(JSON.stringify('@layer __fl_matrix_base;')));
  assert.ok(script.includes(JSON.stringify(LAYER_ORDER_ATTR)));
  // 生成的是可直接求值的表达式。
  assert.doesNotThrow(() => new Function(script));
});

test('非法维度值被拒绝', () => {
  const ok = { ...MATRIX_DEFAULTS };
  assert.doesNotThrow(() => validateMatrixOptions(ok));
  assert.throws(() => validateMatrixOptions({ ...ok, theme: 'neon' }), /--theme/);
  assert.throws(() => validateMatrixOptions({ ...ok, theme: 'toString' }), /--theme/);
  assert.throws(() => validateMatrixOptions({ ...ok, writingMode: 'sideways-rl' }), /--writing-mode/);
  assert.throws(() => validateMatrixOptions({ ...ok, uiScale: 0 }), /--ui-scale/);
  assert.throws(() => validateMatrixOptions({ ...ok, uiScale: Number.NaN }), /--ui-scale/);
  assert.throws(() => validateMatrixOptions({ ...ok, fontSize: -1 }), /--font-size/);
  assert.throws(() => validateMatrixOptions({ ...ok, lineHeight: '0' }), /--line-height/);
  assert.throws(() => validateMatrixOptions({ ...ok, lineHeight: '1.5; color: red' }), /--line-height/);
});
