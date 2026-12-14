import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { isBannedImport, readImports, coffUndefined, archiveUndefined, parseArgs } from './check_imports.mjs';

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

/** 拼一个最小的 COFF 目标文件：给定 [名字, 节号, 存储类] 的符号。 */
function coffObject(symbols, bigobj = false) {
  const size = bigobj ? 20 : 18;
  const header = bigobj ? 56 : 20;
  const strings = [];
  let strOff = 4;
  const syms = Buffer.alloc(symbols.length * size);
  symbols.forEach(([name, section, storage], i) => {
    const e = i * size;
    if (name.length <= 8) syms.write(name, e, 'latin1');
    else {
      syms.writeUInt32LE(0, e);
      syms.writeUInt32LE(strOff, e + 4);
      strings.push(Buffer.from(`${name}\0`, 'latin1'));
      strOff += name.length + 1;
    }
    if (bigobj) syms.writeInt32LE(section, e + 12);
    else syms.writeInt16LE(section, e + 12);
    syms[e + size - 2] = storage;
  });
  const strtab = Buffer.concat([Buffer.alloc(4), ...strings]);
  strtab.writeUInt32LE(strtab.length, 0);
  const h = Buffer.alloc(header);
  if (bigobj) {
    h.writeUInt16LE(0, 0);
    h.writeUInt16LE(0xffff, 2);
    h.writeUInt16LE(2, 4);
    h.writeUInt16LE(0x8664, 6);
    Buffer.from('c7a1bad1eebaa94baf20faf66aa4dcb8', 'hex').copy(h, 12);
    h.writeUInt32LE(header, 48);
    h.writeUInt32LE(symbols.length, 52);
  } else {
    h.writeUInt16LE(0x8664, 0);
    h.writeUInt32LE(header, 8);
    h.writeUInt32LE(symbols.length, 12);
  }
  return Buffer.concat([h, syms, strtab]);
}

/** 拼一个 `!<arch>` 静态库。 */
function archive(members) {
  const parts = [Buffer.from('!<arch>\n', 'latin1')];
  members.forEach(([name, data]) => {
    const hdr = Buffer.alloc(60, ' ');
    hdr.write(name, 0, 'latin1');
    hdr.write(String(data.length), 48, 'latin1');
    hdr.write('`\n', 58, 'latin1');
    parts.push(hdr, data);
    if (data.length & 1) parts.push(Buffer.from('\n'));
  });
  return Buffer.concat(parts);
}

test('COFF 目标文件与静态库：只取未定义的外部符号', () => {
  const obj = coffObject([['sin', 0, 2], ['defined', 1, 2], ['static', 0, 3], ['__imp_atan2f', 0, 2]]);
  assert.deepEqual(coffUndefined(obj), ['sin', '__imp_atan2f']);
  const big = coffObject([['powf', 0, 2], ['longer_symbol_name', 0, 2], ['x', 2, 2]], true);
  assert.deepEqual(coffUndefined(big), ['powf', 'longer_symbol_name']);
  // 短导入对象（版本 0）不是目标文件。
  const imp = Buffer.alloc(20);
  imp.writeUInt16LE(0xffff, 2);
  assert.equal(coffUndefined(imp), null);
  const lib = archive([['/', Buffer.alloc(4)], ['//', Buffer.from('a\0')], ['a.obj/', obj], ['b.obj/', big], ['c/', imp]]);
  const { objects, symbols } = archiveUndefined(lib);
  assert.equal(objects, 2);
  assert.deepEqual([...symbols].sort(), ['atan2f', 'longer_symbol_name', 'powf', 'sin']);
  assert.throws(() => archiveUndefined(Buffer.from('not an archive')));
});

test('参数：二进制与 --native-lib 静态库', () => {
  assert.deepEqual(parseArgs(['a.exe', '--native-lib', 'skia.lib', 'b.exe']), { files: ['a.exe', 'b.exe'], libs: ['skia.lib'] });
  assert.throws(() => parseArgs(['a.exe', '--native-lib']));
});
