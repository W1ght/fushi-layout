#!/usr/bin/env node
// 导入表守卫（docs/conformance.md「跨平台确定性」）：引擎二进制不得从平台 C 库导入超越函数与 fma。
// 平台 libm（glibc / MSVC CRT / Apple libm / bionic）的末位结果各不相同；源码层面的守卫
// （clippy 的 disallowed-methods、third_party/check_vendor.mjs）查的是写法，这里查的是链接结果，
// 依赖的特性开关（例如 ttf-parser 的 std）或新依赖一旦把调用重新引到平台 libm，这里就判红。
//
//   node crates/fl_engine/scripts/check_imports.mjs <二进制> [...] [--native-lib <静态库.lib> ...]
//
// `--native-lib`：只用于 windows-skia 构建。Windows 原生绘制端链接的 Skia（C++ 静态库，skia-bindings
// 预编译）自己调用 CRT 的数学函数；这些调用只在 `--painter windows-skia`（RasterMode::Windows）下执行，
// 跨平台比较的产物不经过它（docs/conformance.md「跨平台确定性」）。给出这些静态库后，导入表里的禁用函数
// 若被其中某个目标文件作为未定义外部符号引用，就归属原生绘制端、单独列出、不计入失败；归属不到的仍判红。
// Rust 代码（含 windows-skia 特性下的代码）不得调用这些函数，由 windows-painter job 带特性跑的 clippy
// disallowed-methods 保证。
//
// 不依赖 nm / dumpbin：直接解析 ELF（.dynsym 里未定义的符号）、PE（导入目录）、Mach-O（LC_SYMTAB 里
// 未定义的外部符号）。退出码 0 通过，1 有禁用导入，2 工具错误。
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';

const MATH = [
  'sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'atan2', 'sinh', 'cosh', 'tanh', 'asinh', 'acosh', 'atanh',
  'exp', 'exp2', 'exp10', 'expm1', 'log', 'log2', 'log10', 'log1p', 'logb', 'pow', 'pown', 'powr', 'cbrt',
  'hypot', 'fma', 'sincos', 'sinpi', 'cospi', 'tanpi', 'erf', 'erfc', 'tgamma', 'lgamma', 'lgamma_r',
];
const BANNED = new RegExp(`^(?:${MATH.join('|')})(?:f|l)?$`);

/**
 * 导入符号名是否为禁用的平台数学函数。名字先去掉 ELF 的 `@版本`、Mach-O 的前导 `_`。
 * 也覆盖 glibc 的 `__sin_finite` 一类、MSVC 的 `_hypot` / `_hypotf`、Apple 的 `__sincos_stret`。
 * @param {string} raw
 * @param {'elf' | 'pe' | 'macho'} format
 * @returns {boolean}
 */
export function isBannedImport(raw, format) {
  // ELF 的版本后缀（`tanh@GLIBC_2.2.5`）不参与比较；用 indexOf 截断，不用回溯正则。
  const at = raw.indexOf('@');
  let name = at >= 0 ? raw.slice(0, at) : raw;
  if (format === 'macho') name = name.replace(/^_/, '');
  if (BANNED.test(name)) return true;
  const inner = name.replace(/^_+/, '').replace(/_finite$/, '').replace(/_stret$/, '');
  return inner !== name && BANNED.test(inner);
}

/** @param {Buffer} buf @param {number} off @param {boolean} is64 */
const word = (buf, off, is64) => (is64 ? Number(buf.readBigUInt64LE(off)) : buf.readUInt32LE(off));

/** @param {Buffer} buf @param {number} off */
function cstr(buf, off) {
  const end = buf.indexOf(0, off);
  return buf.toString('latin1', off, end < 0 ? buf.length : end);
}

/** ELF：.dynsym 中节索引为 SHN_UNDEF 的具名符号。 @param {Buffer} buf @returns {string[]} */
function elfImports(buf) {
  const is64 = buf[4] === 2;
  if (buf[5] !== 1) throw new Error('只支持小端 ELF');
  const shoff = word(buf, is64 ? 0x28 : 0x20, is64);
  const shentsize = buf.readUInt16LE(is64 ? 0x3a : 0x2e);
  const shnum = buf.readUInt16LE(is64 ? 0x3c : 0x30);
  const sections = Array.from({ length: shnum }, (_, i) => {
    const o = shoff + i * shentsize;
    return {
      type: buf.readUInt32LE(o + 4),
      offset: word(buf, o + (is64 ? 0x18 : 0x10), is64),
      size: word(buf, o + (is64 ? 0x20 : 0x14), is64),
      link: buf.readUInt32LE(o + (is64 ? 0x28 : 0x18)),
      entsize: word(buf, o + (is64 ? 0x38 : 0x24), is64),
    };
  });
  const dynsym = sections.find((s) => s.type === 11); // SHT_DYNSYM
  if (!dynsym) return [];
  const strtab = sections[dynsym.link];
  const out = [];
  for (let o = dynsym.offset; o + dynsym.entsize <= dynsym.offset + dynsym.size; o += dynsym.entsize) {
    const nameOff = buf.readUInt32LE(o);
    const shndx = buf.readUInt16LE(o + (is64 ? 6 : 14));
    if (shndx === 0 && nameOff) out.push(cstr(buf, strtab.offset + nameOff));
  }
  return out;
}

/** PE：导入目录里按名字导入的函数，形如 `dll!name`。 @param {Buffer} buf @returns {string[]} */
function peImports(buf) {
  const pe = buf.readUInt32LE(0x3c);
  if (buf.readUInt32LE(pe) !== 0x4550) throw new Error('不是 PE 文件');
  const nsec = buf.readUInt16LE(pe + 6);
  const optSize = buf.readUInt16LE(pe + 20);
  const opt = pe + 24;
  const is64 = buf.readUInt16LE(opt) === 0x20b;
  const dirBase = opt + (is64 ? 112 : 96);
  const importRva = buf.readUInt32LE(dirBase + 8);
  if (!importRva) return [];
  const off = peRvaToOffset(buf, opt + optSize, nsec);
  const out = [];
  for (let d = off(importRva); ; d += 20) {
    const lookup = buf.readUInt32LE(d) || buf.readUInt32LE(d + 16);
    const nameRva = buf.readUInt32LE(d + 12);
    if (!lookup && !nameRva) break;
    const dll = cstr(buf, off(nameRva)).toLowerCase();
    for (const name of peThunkNames(buf, off, off(lookup), is64)) out.push(`${dll}!${name}`);
  }
  return out;
}

/**
 * PE 节表：把 RVA 换成文件偏移的函数。
 * @param {Buffer} buf @param {number} table 节表起点 @param {number} nsec 节数
 * @returns {(rva: number) => number}
 */
function peRvaToOffset(buf, table, nsec) {
  const secs = Array.from({ length: nsec }, (_, i) => {
    const o = table + i * 40;
    return { va: buf.readUInt32LE(o + 12), vsize: buf.readUInt32LE(o + 8), raw: buf.readUInt32LE(o + 20), rsize: buf.readUInt32LE(o + 16) };
  });
  return (rva) => {
    const s = secs.find((x) => rva >= x.va && rva < x.va + Math.max(x.vsize, x.rsize));
    if (!s) throw new Error(`RVA 0x${rva.toString(16)} 不在任何节里`);
    return rva - s.va + s.raw;
  };
}

/**
 * 一个 DLL 的导入名表（thunk 数组）里按名字导入的函数名；按序号导入的跳过。
 * @param {Buffer} buf @param {(rva: number) => number} off @param {number} start thunk 数组的文件偏移
 * @param {boolean} is64 @returns {string[]}
 */
function peThunkNames(buf, off, start, is64) {
  const width = is64 ? 8 : 4;
  const ordinalBit = is64 ? 63n : 31n;
  const names = [];
  for (let t = start; ; t += width) {
    const v = is64 ? buf.readBigUInt64LE(t) : BigInt(buf.readUInt32LE(t));
    if (v === 0n) break;
    if ((v >> ordinalBit) !== 1n) names.push(cstr(buf, off(Number(v & 0x7fffffffn)) + 2));
  }
  return names;
}

/** Mach-O（64 位）：LC_SYMTAB 中未定义的外部符号。 @param {Buffer} buf @returns {string[]} */
function machoImports(buf) {
  if (buf.readUInt32LE(0) !== 0xfeedfacf) throw new Error('只支持 64 位小端 Mach-O（不支持 fat 二进制）');
  const ncmds = buf.readUInt32LE(16);
  const out = [];
  for (let i = 0, o = 32; i < ncmds; i++) {
    const cmd = buf.readUInt32LE(o);
    const size = buf.readUInt32LE(o + 4);
    if (cmd === 0x2) { // LC_SYMTAB
      const symoff = buf.readUInt32LE(o + 8);
      const nsyms = buf.readUInt32LE(o + 12);
      const stroff = buf.readUInt32LE(o + 16);
      for (let s = 0; s < nsyms; s++) {
        const e = symoff + s * 16;
        const type = buf[e + 4];
        if ((type & 0xe0) === 0 && (type & 0x0e) === 0 && (type & 1)) out.push(cstr(buf, stroff + buf.readUInt32LE(e)));
      }
    }
    o += size;
  }
  return out;
}

const BIGOBJ_CLASS = Buffer.from('c7a1bad1eebaa94baf20faf66aa4dcb8', 'hex');

/**
 * COFF 目标文件（普通或 /bigobj）里的未定义外部符号；短导入对象与非 COFF 成员（如 LLVM 位码）返回 null。
 * @param {Buffer} obj @returns {string[] | null}
 */
export function coffUndefined(obj) {
  if (obj.length < 20) return null;
  let symtab, nsyms, size, secWidth;
  if (obj.readUInt16LE(0) === 0 && obj.readUInt16LE(2) === 0xffff) {
    if (obj.readUInt16LE(4) < 2 || !obj.subarray(12, 28).equals(BIGOBJ_CLASS)) return null; // 短导入对象
    symtab = obj.readUInt32LE(48);
    nsyms = obj.readUInt32LE(52);
    size = 20;
    secWidth = 4;
  } else {
    const machine = obj.readUInt16LE(0);
    if (![0x8664, 0x14c, 0xaa64].includes(machine)) return null;
    symtab = obj.readUInt32LE(8);
    nsyms = obj.readUInt32LE(12);
    size = 18;
    secWidth = 2;
  }
  const strtab = symtab + nsyms * size;
  const out = [];
  for (let i = 0; i < nsyms; i++) {
    const e = symtab + i * size;
    const section = secWidth === 4 ? obj.readInt32LE(e + 12) : obj.readInt16LE(e + 12);
    const storage = obj[e + 8 + 4 + secWidth + 2];
    const value = obj.readUInt32LE(e + 8);
    if (section === 0 && storage === 2 && value === 0) {
      out.push(obj.readUInt32LE(e) === 0 ? cstr(obj, strtab + obj.readUInt32LE(e + 4)) : cstr(obj.subarray(e, e + 8), 0));
    }
    i += obj[e + size - 1];
  }
  return out;
}

/**
 * COFF 静态库（`!<arch>` 归档）里所有目标文件的未定义外部符号，去掉 `__imp_` 前缀与 x86 的前导 `_`。
 * @param {Buffer} buf @returns {{ objects: number, symbols: Set<string> }}
 */
export function archiveUndefined(buf) {
  if (buf.toString('latin1', 0, 8) !== '!<arch>\n') throw new Error('不是 COFF 静态库（缺 !<arch> 头）');
  const symbols = new Set();
  let objects = 0;
  for (let o = 8; o + 60 <= buf.length; ) {
    const name = buf.toString('latin1', o, o + 16).trimEnd();
    const size = Number(buf.toString('latin1', o + 48, o + 58).trim());
    const data = buf.subarray(o + 60, o + 60 + size);
    if (!(name === '/' || name === '//' || name.startsWith('/<'))) {
      const und = coffUndefined(data);
      if (und) {
        objects++;
        for (const n of und) symbols.add(n.replace(/^__imp_/, ''));
      }
    }
    o += 60 + size + (size & 1);
  }
  return { objects, symbols };
}

/**
 * @param {Buffer} buf
 * @returns {{ format: 'elf' | 'pe' | 'macho', imports: string[] }}
 */
export function readImports(buf) {
  if (buf.readUInt32BE(0) === 0x7f454c46) return { format: 'elf', imports: elfImports(buf) };
  if (buf.readUInt16LE(0) === 0x5a4d) return { format: 'pe', imports: peImports(buf) };
  if (buf.readUInt32LE(0) === 0xfeedfacf) return { format: 'macho', imports: machoImports(buf) };
  throw new Error('无法识别的可执行文件格式（支持 ELF、PE、64 位 Mach-O）');
}

/**
 * 把参数分成二进制与 `--native-lib` 静态库。
 * @param {string[]} args @returns {{ files: string[], libs: string[] }}
 */
export function parseArgs(args) {
  const files = [];
  const libs = [];
  for (let i = 0; i < args.length; i++) {
    if (args[i] !== '--native-lib') files.push(args[i]);
    else if (i + 1 < args.length) libs.push(args[++i]);
    else throw new Error('--native-lib 后缺少静态库路径');
  }
  return { files, libs };
}

/**
 * 原生绘制端静态库引用的禁用函数（去掉 x86 前导 `_` 后的名字）。
 * @param {string[]} libs @returns {Set<string>}
 */
function nativeBanned(libs) {
  const out = new Set();
  for (const lib of libs) {
    const { objects, symbols } = archiveUndefined(readFileSync(lib));
    if (!objects || !symbols.size) throw new Error(`${lib}：没有读到任何 COFF 目标文件或未定义符号，解析可能有误`);
    const banned = [...symbols].filter((n) => isBannedImport(n, 'pe'));
    console.log(`${lib}：${objects} 个目标文件，引用平台数学函数 ${banned.length} 个`);
    for (const n of banned) out.add(n.replace(/^_/, ''));
  }
  return out;
}

/** @param {string[]} args */
function main(args) {
  const { files, libs } = parseArgs(args);
  if (!files.length) throw new Error('用法：check_imports.mjs <二进制> [...] [--native-lib <静态库.lib> ...]');
  const native = nativeBanned(libs);
  let bad = 0;
  for (const f of files) {
    const { format, imports } = readImports(readFileSync(f));
    if (!imports.length) throw new Error(`${f}：没有读到任何导入符号，解析可能有误`);
    const hits = imports.filter((n) => isBannedImport(n.replace(/^.*!/, ''), format));
    const owned = hits.filter((h) => native.has(h.replace(/^.*!/, '').replace(/^_/, '')));
    const rest = hits.filter((h) => !owned.includes(h));
    for (const h of owned) console.log(`${f}：${h} 由原生绘制端静态库引用（只在 --painter windows-skia 下执行）`);
    for (const h of rest) console.log(`${f}：导入了平台数学函数 ${h}`);
    console.log(`${f}（${format}）：${imports.length} 个导入，禁用 ${rest.length} 个，归属原生绘制端 ${owned.length} 个`);
    bad += rest.length;
  }
  return bad ? 1 : 0;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
