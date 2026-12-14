import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { isBannedImport, readImports } from './check_imports.mjs';

test('禁用导入：各平台 C 库的超越函数与 fma 变体', () => {
  for (const n of ['sin', 'cosf', 'tanl', 'atan2', 'expm1', 'log1pf', 'pow', 'hypotf', 'fma', 'fmaf', 'sincosf', 'cbrt']) {
    assert.ok(isBannedImport(n, 'elf'), n);
  }
  assert.ok(isBannedImport('sin@GLIBC_2.2.5', 'elf'));
  assert.ok(isBannedImport('__sin_finite', 'elf'));
  assert.ok(isBannedImport('_hypot', 'pe'));
  assert.ok(isBannedImport('_cos', 'macho'));
  assert.ok(isBannedImport('___sincos_stret', 'macho'));
  // IEEE 754 精确运算与无关符号放行。
  for (const n of ['sqrt', 'floor', 'ceil', 'round', 'trunc', 'rint', 'lrint', 'fmod', 'frexp', 'scalbn', 'copysign', 'fmin', 'fmax', 'modf', 'malloc', 'cosine_table', 'logger', 'powerof']) {
    assert.ok(!isBannedImport(n, 'elf'), n);
  }
  assert.ok(!isBannedImport('_sqrt', 'macho'));
});

test('读取本机 node 可执行文件的导入表（解析器自检）', () => {
  const { format, imports } = readImports(readFileSync(process.execPath));
  assert.equal(format, process.platform === 'win32' ? 'pe' : process.platform === 'darwin' ? 'macho' : 'elf');
  assert.ok(imports.length > 10, `只读到 ${imports.length} 个导入`);
  const names = imports.map((n) => n.replace(/^.*!/, '').replace(/@.*$/, '').replace(/^_/, ''));
  assert.ok(names.some((n) => /^(malloc|free|GetProcAddress|LoadLibraryExW|memcpy|pthread_create)$/.test(n)), names.slice(0, 20).join(','));
});
