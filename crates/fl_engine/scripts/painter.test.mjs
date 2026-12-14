import { test } from 'node:test';
import assert from 'node:assert/strict';
import { painterFeatures } from './painter.mjs';
test('默认构建无需额外依赖，Windows 显式选择原生绘制', () => {
  assert.deepEqual(painterFeatures(), []);
  assert.deepEqual(painterFeatures('windows-skia', 'win32'), ['--features', 'fl_engine/windows-skia']);
  assert.throws(() => painterFeatures('windows-skia', 'linux'));
  assert.throws(() => painterFeatures('unsupported'));
});
