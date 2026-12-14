import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const generator = fileURLToPath(new URL('./gen_vertical_orientation.mjs', import.meta.url));

test('生成器只接受约定文件名或标准输入，不回显外部数据', () => {
  for (const arg of ['../VerticalOrientation.txt', generator, '-']) {
    const result = spawnSync(process.execPath, [generator, arg], { encoding: 'utf8', input: 'untrusted-data' });
    assert.equal(result.status, arg === '-' ? 1 : 2);
    assert.equal(result.stdout, '');
    assert.ok(!result.stderr.includes('untrusted-data'));
  }
});
