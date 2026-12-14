import test from 'node:test';
import assert from 'node:assert/strict';
import { deflateSync, crc32 } from 'node:zlib';
import { failureBounds, matrixArgs, selectCases, summarize, validateLayout } from './collect_evidence.mjs';

const v = {
  id: 'w390-h844-dpr3-f20-lh1.5-vrl-dark-s1.25', viewport: '390x844',
  viewport_width: 390, viewport_height: 844, device_pixel_ratio: 3,
  font_size_px: 20, line_height: '1.5', writing_mode: 'vertical-rl', theme: 'dark', ui_scale: 1.25,
};

test('两端都使用七维原始参数，拒绝与编号不符的缩放、方向、视口', () => {
  assert.deepEqual(matrixArgs(v), [
    '--viewport', '390x844', '--dpr', '3', '--font-size', '20', '--line-height', '1.5',
    '--writing-mode', 'vertical-rl', '--theme', 'dark', '--ui-scale', '1.25',
  ]);
  assert.throws(() => matrixArgs({ ...v, ui_scale: 1 }));
  assert.throws(() => matrixArgs({ ...v, writing_mode: 'horizontal-tb' }));
  assert.throws(() => matrixArgs({ ...v, viewport: '360x640' }));
});

test('布局树必须匹配用例、变体、像素比和物理视口参数', () => {
  const meta = { case_id: 'a.html', variant: v.id, viewport: { width: 390, height: 844 }, device_pixel_ratio: 3 };
  validateLayout(meta, 'a.html', v);
  assert.throws(() => validateLayout(meta, 'b.html', v));
  assert.throws(() => validateLayout({ ...meta, variant: 'other' }, 'a.html', v));
  assert.throws(() => validateLayout({ ...meta, device_pixel_ratio: 2 }, 'a.html', v));
  assert.throws(() => validateLayout({ ...meta, viewport: { width: 390, height: 840 } }, 'a.html', v));
});

test('清单必须唯一匹配、双方路径不同、不能越界或跳过已知差异', () => {
  const c = { id: 'wpt/s/a', test: 's/a.html', reference: 's/ref/a.html', match_type: 'match',
    reference_known_failure: '["' + v.id + '"]' };
  assert.deepEqual(selectCases([c], [c.id]), [c]);
  assert.throws(() => selectCases([], [c.id]));
  assert.throws(() => selectCases([c, c], [c.id]));
  assert.throws(() => selectCases([c], [c.id, c.id]));
  for (const reference of [c.test, '../a.html', '/s/a.html', 's/../../a.html', 's\\a.html']) {
    assert.throws(() => selectCases([{ ...c, reference }], [c.id]));
  }
  assert.throws(() => selectCases([{ ...c, match_type: 'mismatch' }], [c.id]));
});

test('相同视口只合并同一用例，失败范围不计通过值，也不混入另一端的差异', () => {
  const row = (id, viewport, variant, a, b) => ({
    id, viewport, variant, test: { mismatches: 0 }, reference: { mismatches: 1 },
    engine: { failedPixels: a }, chrome: { failedPixels: b },
  });
  const groups = summarize([
    row('x', '360x640', 'a', 2, 0), row('x', '360x640', 'b', 0, 9),
    row('x', '360x640', 'c', 6, 7), row('x', '360x640', 'd', 0, 0),
    row('y', '360x640', 'a', 0, 0), row('x', '390x844', 'e', 5, 0),
  ]);
  assert.equal(groups.length, 3);
  assert.deepEqual(groups[0], {
    id: 'x', viewport: '360x640', total: 4, testL1Failures: 0, referenceL1Failures: 4,
    engineFailures: 2, chromeFailures: 2, bothFail: 1, engineRange: [2, 6], chromeRange: [7, 9],
    engineOnly: ['a'], chromeOnly: ['b'],
  });
  assert.equal(groups[1].engineRange, null);
  assert.deepEqual(groups[2].engineRange, [5, 5]);
});

function chunk(name, bytes) {
  const block = Buffer.alloc(12 + bytes.length);
  block.writeUInt32BE(bytes.length);
  block.write(name, 4);
  bytes.copy(block, 8);
  block.writeUInt32BE(crc32(block.subarray(4, -4)), block.length - 4);
  return block;
}

function rgba(rows) {
  const header = Buffer.alloc(13);
  header.writeUInt32BE((rows[0].length - 1) / 4);
  header.writeUInt32BE(rows.length, 4);
  header[8] = 8;
  header[9] = 6;
  const raw = deflateSync(Buffer.from(rows.flat()));
  return Buffer.concat([Buffer.from('89504e470d0a1a0a', 'hex'), chunk('IHDR', header),
    chunk('IDAT', raw.subarray(0, 4)), chunk('IDAT', raw.subarray(4)), chunk('IEND', Buffer.alloc(0))]);
}

test('通过的差异图无范围，失败图按实际像素计算外接矩形并回查 CLI 计数', () => {
  const blank = [0, 0, 0, 255], fail = [255, 0, 85, 255], zero = [0, 0, 0, 0];
  const png = rgba([
    [0, ...blank, ...blank, ...blank],
    [1, ...blank, 255, 0, 85, 0, ...zero],
    [2, ...zero, ...zero, ...zero],
  ]);
  const report = { width: 3, height: 3, failed_pixels: 4 };
  assert.deepEqual(failureBounds(png, report), { x: 1, y: 1, width: 2, height: 2 });
  assert.throws(() => failureBounds(png, { ...report, failed_pixels: 0 }));
  assert.throws(() => failureBounds(png, { ...report, width: 2 }));
  assert.throws(() => failureBounds(png.subarray(0, -1), report));
  assert.throws(() => failureBounds(rgba([[5, ...fail]]), { width: 1, height: 1, failed_pixels: 1 }));
  assert.equal(failureBounds(rgba([[0, ...blank]]), { width: 1, height: 1, failed_pixels: 0 }), null);
  assert.deepEqual(failureBounds(rgba([[3, ...fail], [4, ...zero]]),
    { width: 1, height: 2, failed_pixels: 2 }), { x: 0, y: 0, width: 1, height: 2 });
});
