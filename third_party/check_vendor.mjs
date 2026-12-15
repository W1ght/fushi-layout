#!/usr/bin/env node
// 内置第三方 crate 的守卫（docs/conformance.md「跨平台确定性」）。只用 Node 内置模块与 git。
//
//   node third_party/check_vendor.mjs           校验：差异 = 登记的补丁、补丁里每个文件都写进了 PATCHES.md、
//                                               编译进引擎的源码里没有平台 libm 与架构相关调用
//   node third_party/check_vendor.mjs --write   改完内置源码后重新生成 third_party/patches/<目录>.patch
//
// 原包取自 $CARGO_HOME/registry/cache，没有时从 static.crates.io 下载，按 vendor.json 的 SHA-256 校验。
// 原包里的文本文件按仓库 .gitattributes（`* text=auto eol=lf`）把 CRLF 换成 LF，与检出的内置副本同一口径；
// vendor.json 的 `removed` 列出整目录删掉的上游文件（例如不参与构建的网站文档）。
// 禁用调用分四类：平台 libm 超越函数 / fma（含 UFCS、`Float::`、C 函数指针、`__builtin_*`）、架构相关 SIMD、
// 受 locale 影响的数字解析、按目标平台选代码（cfg / 构建脚本读目标三元组 / C 预处理平台宏）；最后一类的个别处
// 可登记到 platform_allow.json（写明理由，失效也报错）。
// 全量检查（不带目录参数）还做 Cargo.lock 守卫：每个 crates.io 依赖都要在 dependency_audit.json 登记，范围按
// `cargo metadata` 核对，进引擎二进制的从原包重新扫描、命中须与登记一致（需要 cargo）；`workspace` 里登记的
// 工作区移植 crate（如 crates/fl_blur）同样核对范围并重新扫描源码。
// 退出码：0 通过，1 有不一致或禁用调用，2 工具错误。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';

import { resolveExecutable } from '../conformance/reference/proc.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(join(here, 'vendor.json'), 'utf8'));

// ---- 禁用调用（只查会编译进产物的源码） ----

/** 单参数（只有 self）的超越函数：标准库方法调用形如 `x.sin()`。 */
const UNARY = ['sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'sin_cos', 'sinh', 'cosh', 'tanh', 'asinh', 'acosh',
  'atanh', 'exp', 'exp2', 'exp_m1', 'ln', 'ln_1p', 'log2', 'log10', 'cbrt', 'gamma', 'ln_gamma'];
/** 带参数的：`x.powf(y)`。`Vec2::atan2()` 这类无参自定义方法按参数个数区分开。 */
const BINARY = ['atan2', 'log', 'powf', 'powi', 'hypot'];
const RUST_FUNCS = [...UNARY, ...BINARY, 'mul_add'];
/** C 源码：libm 的超越函数（含 f / l 后缀）。QuickJS 的 Math 走 P10 的 fl_det_*。 */
const C_FUNCS = ['sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'atan2', 'sinh', 'cosh', 'tanh', 'asinh', 'acosh', 'atanh',
  'exp', 'exp2', 'expm1', 'log', 'log1p', 'log2', 'log10', 'pow', 'cbrt', 'hypot', 'fma', 'tgamma', 'lgamma', 'erf', 'erfc'];

/**
 * 命中的类别：
 * - `libm`：平台 libm 的超越函数 / fma；
 * - `arch`：架构相关的 SIMD 路径；
 * - `locale`：受 locale 与平台 libc 影响的数字解析；
 * - `platform`：按目标平台（架构 / 系统 / 工具链 / 指针宽度）选代码。只有这一类可以走
 *   third_party/platform_allow.json 的白名单（选 FFI 绑定、不影响数值结果的个别处）。
 * @typedef {'libm' | 'arch' | 'locale' | 'platform'} HitKind
 * @typedef {{ line: number, text: string, why: string, kind: HitKind }} Hit
 * @typedef {{ re: RegExp, why: string, kind: HitKind }} Rule
 */

/** @type {Rule[]} */
const RUST_BANNED = [
  { kind: 'libm', re: new RegExp(String.raw`\.\s*(?:${UNARY.join('|')})\s*\(\s*\)`), why: '标准库超越函数走平台 libm，改用 det_math（libm crate）' },
  { kind: 'libm', re: new RegExp(String.raw`\.\s*(?:${BINARY.join('|')})\s*\(\s*[^)\s]`), why: '标准库超越函数 / powi 走平台 libm，改用 det_math（libm crate）' },
  // `f64::sin`、`f64::sin(x)`、`<f64>::sin(x)`，以及不带括号当函数指针用的 `.map(f64::sin)`。
  { kind: 'libm', re: new RegExp(String.raw`\b(?:f32|f64)\s*>?\s*::\s*(?:${RUST_FUNCS.join('|')})\b`), why: '标准库超越函数 / mul_add（含 `<f64>::sin` 这类 UFCS 写法）走平台 libm' },
  // `Float::sin(x)`、`num_traits::Float::sin(x)`、`<f64 as Float>::sin(x)`、`Real::exp(x)`。
  { kind: 'libm', re: new RegExp(String.raw`\b(?:Float|Real)\s*>?\s*::\s*(?:${RUST_FUNCS.join('|')})\b`), why: 'num_traits 的 Float / Real 在 std 特性下转发到标准库，走平台 libm' },
  { kind: 'libm', re: new RegExp(String.raw`\bintrinsics\s*::\s*(?:${[...C_FUNCS, 'powi', 'powf'].join('|')})f(?:16|32|64|128)\b`), why: '编译器内建的超越函数 intrinsic 落到平台 libm' },
  { kind: 'arch', re: /\b(?:core|std)\s*::\s*arch\b|\btarget_feature\b|is_[a-z0-9_]+_feature_detected!/, why: '架构相关 SIMD 路径，各架构结果可能不同' },
  { kind: 'platform', re: /\benv\s*::\s*consts\s*::\s*(?:OS|ARCH|FAMILY)\b/, why: '运行时按平台分支' },
];
/** cfg 谓词里表示目标平台的键（`target_feature` 归 `arch` 一类，不在这里）。 */
const RUST_PLATFORM_CFG = /\b(?:target_(?:arch|os|env|family|vendor|pointer_width|endian|has_atomic|abi)|windows|unix)\b/;
/** 构建脚本按目标平台改编译选项 / 生成 cfg：`CARGO_CFG_TARGET_ARCH`、`env::var("TARGET")`。 */
const RUST_BUILD_TARGET = /\bCARGO_CFG_(?:TARGET_\w+|WINDOWS|UNIX)\b|\b(?:\w*env!|var|var_os)\s*\(\s*"(?:TARGET|HOST)"/;
const RUST_PLATFORM_WHY = '按目标平台选代码（cfg / 构建脚本读目标三元组），各平台结果可能不同';

/** @type {Rule[]} */
const C_BANNED = [
  // 调用与不带括号的用法（函数指针、宏参数、`&sin`）都算；成员 `.sin` / `->sin` 与更长的标识符不算。
  { kind: 'libm', re: new RegExp(String.raw`(?<![\w.])(?<!->)(?:${C_FUNCS.join('|')})[fl]?\b`), why: '平台 libm 超越函数（调用或函数指针），改走 fl_det_*（PATCHES.md P10）' },
  { kind: 'libm', re: new RegExp(String.raw`\b__builtin_(?:${C_FUNCS.join('|')})[fl]?\b`), why: '编译器内建的超越函数在常量折叠之外落到平台 libm，改走 fl_det_*（PATCHES.md P10）' },
  { kind: 'locale', re: /(?<![\w.])(?<!->)(?:strtod|strtof|strtold|atof|setlocale|localeconv)\s*\(/, why: '受 locale 与平台 libc 影响的数字解析（PATCHES.md P11）' },
];
/** 预处理条件里表示目标平台 / 编译器 / 指令集 / 数据模型的宏。 */
const C_PLATFORM_MACRO = new RegExp(String.raw`\b(?:${[
  '_WIN32', '_WIN64', '__WIN32__', '__APPLE__', '__MACH__', '__linux__', '__linux', '__gnu_linux__', '__ANDROID__',
  '__unix__', '__unix', '__FreeBSD__', '__NetBSD__', '__OpenBSD__', '__DragonFly__', '__sun', '__HAIKU__', '__QNX__',
  '__CYGWIN__', '__MINGW32__', '__MINGW64__', '__EMSCRIPTEN__', '__wasi__', '__wasm__', '__wasm32__', '__wasm64__',
  '_MSC_VER', '__GNUC__', '__clang__', '__INTEL_COMPILER', '__TINYC__', '_M_\\w+', '__x86_64__', '__amd64__',
  '__i386__', '__i686__', '__aarch64__', '__arm__', '__arm64__', '__thumb__', '__riscv\\w*', '__powerpc\\w*',
  '__ppc\\w*', '__PPC\\w*', '__mips\\w*', '__s390x__', '__loongarch\\w*', '__SSE\\w*', '__AVX\\w*', '__FMA\\w*',
  '__ARM_\\w+', '__SIZEOF_\\w+', '__LP64__', '_LP64', '__ILP32__', '__BYTE_ORDER\\w*', '__ORDER_\\w+',
  '__FLT_EVAL_METHOD__', '__has_builtin', 'EMSCRIPTEN', '__GLIBC__', '__GNU__', '__GNUG__', 'INTPTR_MAX', 'UINTPTR_MAX', 'SIZE_MAX',
  'PTRDIFF_MAX', 'LONG_MAX', 'ULONG_MAX', '__WORDSIZE'].join('|')})\b`);
const C_PLATFORM_WHY = '预处理条件按目标平台 / 编译器 / 指令集选代码，各平台结果可能不同';

/**
 * 去掉注释与字符串 / 字符字面量（保留换行，行号不变）。
 * Rust：块注释可嵌套；`'"'`、`'\''`、`b'x'` 是字符字面量，`'a`、`'static`、`'_` 是生命周期 / 标签；
 * `r"…"`、`r#"…"#`、`br"…"`、`cr"…"` 是 raw string（内部没有转义）。
 * @param {string} text
 * @param {'rust' | 'c'} lang
 * @param {{ keepStrings?: boolean }} [opts] keepStrings：字符串原样保留（只去注释），给构建脚本查 `"TARGET"` 用
 * @returns {string}
 */
export function stripCode(text, lang, opts = {}) {
  let out = '';
  let i = 0;
  /** 跳过 [i, j)，只保留其中的换行；keep 为真时原样保留。 @param {number} j @param {boolean} keep @param {string} stub */
  const skip = (j, keep, stub) => {
    const s = text.slice(i, Math.min(j, text.length));
    out += keep ? s : stub + s.replace(/[^\n]/g, '');
    i = j;
  };
  const isIdent = (/** @type {string | undefined} */ ch) => ch !== undefined && /[\p{L}\p{N}_]/u.test(ch);
  while (i < text.length) {
    const c = text[i];
    const n = text[i + 1];
    if (c === '/' && n === '/') {
      let j = i;
      while (j < text.length && text[j] !== '\n') j++;
      skip(j, false, '');
    } else if (c === '/' && n === '*') {
      let j = i + 2;
      let depth = 1;
      while (j < text.length && depth > 0) {
        if (lang === 'rust' && text[j] === '/' && text[j + 1] === '*') { depth++; j += 2; }
        else if (text[j] === '*' && text[j + 1] === '/') { depth--; j += 2; }
        else j++;
      }
      skip(j, false, ' ');
    } else if (lang === 'rust' && /[rbc]/.test(c) && !isIdent(text[i - 1]) && rawStringAt(text, i) > 0) {
      skip(rawStringAt(text, i), !!opts.keepStrings, '""');
    } else if (c === '"') {
      let j = i + 1;
      while (j < text.length && text[j] !== '"') j += text[j] === '\\' ? 2 : 1;
      skip(j + 1, !!opts.keepStrings, '""');
    } else if (c === "'") {
      const end = lang === 'c' ? cCharEnd(text, i) : rustCharEnd(text, i);
      if (end > 0) skip(end, false, "''");
      else {
        // 生命周期 / 标签：原样保留
        out += c;
        i++;
      }
    } else {
      out += c;
      i++;
    }
  }
  return out;
}

/** C 字符常量 `'…'` 的结束位置（不含换行的 `'` 视为不完整，原样保留）。 @param {string} text @param {number} i */
function cCharEnd(text, i) {
  let j = i + 1;
  while (j < text.length && text[j] !== "'" && text[j] !== '\n') j += text[j] === '\\' ? 2 : 1;
  return text[j] === "'" ? j + 1 : -1;
}

/**
 * Rust 字符字面量 `'x'` / `'\n'` / `'\u{1F600}'` / `'"'` 的结束位置；生命周期 `'a` 返回 -1。
 * @param {string} text @param {number} i 指向 `'`
 */
function rustCharEnd(text, i) {
  if (text[i + 1] === '\\') {
    let j = i + 2;
    if (text[j] === 'u' && text[j + 1] === '{') j = text.indexOf('}', j) + 1;
    else if (text[j] === 'x') j += 3;
    else j += 1;
    return j > i && text[j] === "'" ? j + 1 : -1;
  }
  const cp = text.codePointAt(i + 1);
  if (cp === undefined || text[i + 1] === '\n') return -1;
  const w = cp > 0xffff ? 2 : 1;
  return text[i + 1 + w] === "'" ? i + 2 + w : -1;
}

/**
 * `r"…"`、`r#"…"#`、`br##"…"##`、`cr"…"` 的结束位置；不是 raw string 返回 -1（`r#ident` 原始标识符也不是）。
 * @param {string} text @param {number} i
 */
function rawStringAt(text, i) {
  let j = i;
  if (text[j] === 'b' || text[j] === 'c') j++;
  if (text[j] !== 'r') return -1;
  j++;
  let hashes = 0;
  while (text[j] === '#') { hashes++; j++; }
  if (text[j] !== '"') return -1;
  const close = '"' + '#'.repeat(hashes);
  const end = text.indexOf(close, j + 1);
  return end < 0 ? text.length : end + close.length;
}

/**
 * 去掉 C 源码里 `#if 0 … #endif` 的块（含嵌套条件），保留换行。
 * @param {string} text
 */
export function stripIfZero(text) {
  const lines = text.split('\n');
  let depth = 0;
  return lines.map((line) => {
    const t = line.trim();
    if (depth > 0) {
      if (/^#\s*if/.test(t)) depth++;
      else if (/^#\s*endif/.test(t)) depth--;
      else if (depth === 1 && /^#\s*(else|elif)/.test(t)) depth = 0;
      return '';
    }
    if (/^#\s*if\s+0\b/.test(t)) {
      depth = 1;
      return '';
    }
    return line;
  }).join('\n');
}

/** 位置 → 行号（从 1 起）。 @param {string} s @param {number} index */
const lineAt = (s, index) => s.slice(0, index).split('\n').length;

/**
 * @param {string} text
 * @param {'rust' | 'c'} lang
 * @returns {Hit[]}
 */
export function bannedCalls(text, lang) {
  const code = lang === 'c' ? stripCode(stripIfZero(text), 'c') : stripCfgTest(stripCode(text, 'rust'));
  const rules = lang === 'c' ? C_BANNED : RUST_BANNED;
  const src = text.split('\n');
  /** @param {number} line @param {string} why @param {HitKind} kind @returns {Hit} */
  const hit = (line, why, kind) => ({ line, text: src[line - 1].trim(), why, kind });
  /** @type {Hit[]} */
  const hits = code.split('\n').flatMap((line, i) => rules.filter((r) => r.re.test(line)).map((r) => hit(i + 1, r.why, r.kind)));
  if (lang === 'rust') {
    for (const line of floatMulAddLines(code)) {
      hits.push(hit(line, 'f32 / f64 的 mul_add 在无 FMA 指令的目标上调平台 fma，改用 libm::fma', 'libm'));
    }
    for (const line of rustPlatformCfgLines(code)) hits.push(hit(line, RUST_PLATFORM_WHY, 'platform'));
    // 构建脚本读目标三元组要看字符串内容：只去注释、不去字符串。
    stripCode(text, 'rust', { keepStrings: true }).split('\n').forEach((line, i) => {
      if (RUST_BUILD_TARGET.test(line)) hits.push(hit(i + 1, RUST_PLATFORM_WHY, 'platform'));
    });
  } else {
    for (const line of cPlatformDirectiveLines(code)) hits.push(hit(line, C_PLATFORM_WHY, 'platform'));
  }
  // 同一行同一类只报一次。
  const seen = new Set();
  return hits.sort((a, b) => a.line - b.line).filter((h) => {
    const key = `${h.line}\0${h.kind}\0${h.why}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/**
 * `#[cfg(…)]`、`#![cfg(…)]`、`#[cfg_attr(…)]`、`cfg!(…)` 的谓词里出现目标平台键的起始行（谓词可以跨行）。
 * @param {string} code 已去掉注释与字符串的 Rust 源码
 * @returns {number[]}
 */
function rustPlatformCfgLines(code) {
  /** @type {number[]} */
  const lines = [];
  for (const m of code.matchAll(/#!?\s*\[\s*cfg(?:_attr)?\s*\(|\bcfg!\s*\(/g)) {
    const start = m.index + m[0].length;
    let depth = 1;
    let i = start;
    for (; i < code.length && depth > 0; i++) {
      if (code[i] === '(') depth++;
      else if (code[i] === ')') depth--;
    }
    if (RUST_PLATFORM_CFG.test(code.slice(start, i - 1))) lines.push(lineAt(code, m.index));
  }
  return lines;
}

/**
 * `#if` / `#ifdef` / `#ifndef` / `#elif` 条件里出现平台宏的起始行（续行 `\` 合并到起始行）。
 * @param {string} code 已去掉注释、字符串与 `#if 0` 块的 C 源码
 * @returns {number[]}
 */
function cPlatformDirectiveLines(code) {
  /** @type {number[]} */
  const lines = [];
  const src = code.split('\n');
  for (let i = 0; i < src.length; i++) {
    if (!/^\s*#\s*(?:if|ifdef|ifndef|elif|elifdef|elifndef)\b/.test(src[i])) continue;
    let cond = src[i];
    let j = i;
    while (/\\\s*$/.test(src[j]) && j + 1 < src.length) cond += ' ' + src[++j];
    if (C_PLATFORM_MACRO.test(cond)) lines.push(i + 1);
    i = j;
  }
  return lines;
}

/**
 * 找出 `x.mul_add(a, b)`（两个参数，即 f32 / f64 的标准库方法）所在行；
 * 自定义类型的三参数 `backend.mul_add(a, b, c)` 不算。调用可以跨行。
 * @param {string} code 已去掉注释与字符串的 Rust 源码
 * @returns {number[]}
 */
function floatMulAddLines(code) {
  const lines = [];
  for (const m of code.matchAll(/\.mul_add\(/g)) {
    const start = m.index + m[0].length;
    let depth = 1;
    let i = start;
    for (; i < code.length && depth > 0; i++) {
      if ('([{'.includes(code[i])) depth++;
      else if (')]}'.includes(code[i])) depth--;
    }
    // 允许尾随逗号：`x.mul_add(a, b,)`
    const args = code.slice(start, i - 1).trim().replace(/,$/, '');
    const n = args === '' ? 0 : countTopCommas(args) + 1;
    if (n === 2) lines.push(code.slice(0, m.index).split('\n').length);
  }
  return lines;
}

/** @param {string} s @returns {number} 顶层逗号个数 */
function countTopCommas(s) {
  let depth = 0;
  let n = 0;
  for (const c of s) {
    if ('([{'.includes(c)) depth++;
    else if (')]}'.includes(c)) depth--;
    else if (c === ',' && depth === 0) n++;
  }
  return n;
}

/**
 * 把 `#[cfg(test)]` 标注的条目（测试模块、测试函数）换成空白、保留换行：
 * 测试代码不编译进产物，其中拿标准库函数作对照不算禁用调用。
 * @param {string} code 已去掉注释与字符串的 Rust 源码
 */
export function stripCfgTest(code) {
  let out = '';
  let i = 0;
  const re = /#\[cfg\(test\)\]/g;
  for (let m = re.exec(code); m; m = re.exec(code)) {
    if (m.index < i) continue;
    out += code.slice(i, m.index);
    let j = m.index + m[0].length;
    let depth = 0;
    for (; j < code.length; j++) {
      const c = code[j];
      if ('([{'.includes(c)) depth++;
      else if (')]}'.includes(c)) {
        depth--;
        if (depth === 0 && c === '}') { j++; break; }
      } else if (c === ';' && depth === 0) { j++; break; }
    }
    out += code.slice(m.index, j).replace(/[^\n]/g, ' ');
    i = j;
    re.lastIndex = j;
  }
  return out + code.slice(i);
}

// ---- 原包 ----

/** @param {string} msg @returns {never} */
function fail(msg) {
  throw new Error(msg);
}

/** @param {Buffer} buf */
const sha256 = (buf) => createHash('sha256').update(buf).digest('hex');

/** @param {{ name: string, version: string, sha256: string }} c @returns {Promise<Buffer>} */
async function crateBytes(c) {
  const file = `${c.name}-${c.version}.crate`;
  const cache = join(process.env.CARGO_HOME || join(homedir(), '.cargo'), 'registry', 'cache');
  /** @type {Buffer | null} */
  let buf = null;
  if (existsSync(cache)) {
    for (const index of readdirSync(cache).sort()) {
      const p = join(cache, index, file);
      if (existsSync(p)) {
        buf = readFileSync(p);
        break;
      }
    }
  }
  if (!buf) {
    const url = `https://static.crates.io/crates/${c.name}/${file}`;
    const res = await fetch(url);
    if (!res.ok) fail(`下载 ${url} 失败：HTTP ${res.status}`);
    buf = Buffer.from(await res.arrayBuffer());
  }
  if (sha256(buf) !== c.sha256) fail(`${file} 的 SHA-256 与登记（vendor.json / Cargo.lock）不符`);
  return buf;
}

/**
 * 解出 .crate（gzip 的 tar），去掉顶层 `<name>-<version>/`，返回 相对路径 → 内容。
 * @param {Buffer} gz
 * @param {string} top
 * @returns {Map<string, Buffer>}
 */
export function untar(gz, top) {
  const tar = gunzipSync(gz);
  /** @type {Map<string, Buffer>} */
  const files = new Map();
  let off = 0;
  /** @type {string | null} */
  let longName = null;
  const str = (/** @type {number} */ a, /** @type {number} */ b) => {
    const s = tar.subarray(a, b);
    const z = s.indexOf(0);
    return s.subarray(0, z < 0 ? s.length : z).toString('utf8');
  };
  while (off + 512 <= tar.length) {
    if (tar.subarray(off, off + 512).every((b) => b === 0)) break;
    const size = parseInt(str(off + 124, off + 136).trim() || '0', 8);
    const type = String.fromCharCode(tar[off + 156] || 48);
    let name = str(off, off + 100);
    if (str(off + 257, off + 263).startsWith('ustar')) {
      const prefix = str(off + 345, off + 500);
      if (prefix) name = prefix + '/' + name;
    }
    const data = tar.subarray(off + 512, off + 512 + size);
    off += 512 + Math.ceil(size / 512) * 512;
    if (type === 'L') {
      longName = data.toString('utf8').replace(/\0+$/, '');
      continue;
    }
    if (type === 'x') {
      const m = /\d+ path=([^\n]*)\n/.exec(data.toString('utf8'));
      if (m) longName = m[1];
      continue;
    }
    if (type === 'g') continue;
    if (longName != null) {
      name = longName;
      longName = null;
    }
    if (type === '5') continue;
    if (type !== '0') fail(`${top}: 不支持的 tar 条目类型 ${type}（${name}）`);
    if (!name.startsWith(top + '/')) fail(`${top}: 条目不在顶层目录下：${name}`);
    files.set(name.slice(top.length + 1), Buffer.from(data));
  }
  return files;
}

/** git 的 text=auto：前 8000 字节没有 NUL 即文本；.gitattributes 显式标成 binary 的除外。 @param {string} path @param {Buffer} buf */
function isText(path, buf) {
  if (/\.(png|ttf)$/i.test(path)) return false;
  return !buf.subarray(0, 8000).includes(0);
}

/** @param {Buffer} buf */
const toLf = (buf) => Buffer.from(buf.toString('latin1').replaceAll('\r\n', '\n'), 'latin1');

/**
 * @param {string} dir
 * @returns {Map<string, Buffer>}
 */
function readTree(dir) {
  /** @type {Map<string, Buffer>} */
  const out = new Map();
  /** @param {string} d */
  const walk = (d) => {
    for (const name of readdirSync(d).sort()) {
      const p = join(d, name);
      if (statSync(p).isDirectory()) walk(p);
      else out.set(relative(dir, p).split(sep).join('/'), readFileSync(p));
    }
  };
  walk(dir);
  return out;
}

/** @param {string} dir @param {Map<string, Buffer>} files */
function writeTree(dir, files) {
  for (const [rel, buf] of files) {
    const p = join(dir, ...rel.split('/'));
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, buf);
  }
}

/** @param {string[]} args @param {string} cwd */
function git(args, cwd) {
  const r = spawnSync(resolveExecutable('git'), ['-c', 'core.autocrlf=false', '-c', 'core.safecrlf=false', '-c', 'core.quotePath=false',
    '-c', 'diff.noprefix=false', '-c', 'diff.mnemonicPrefix=false', '-c', 'diff.renames=false', ...args],
  { cwd, encoding: 'buffer', maxBuffer: 1 << 30 });
  if (r.error) fail(`git ${args[0]} 无法运行：${r.error.message}`);
  return r;
}

/**
 * 原包（删去登记的目录、换行归一）。
 * @param {{ name: string, version: string, sha256: string, removed?: string[] }} c
 */
async function upstreamTree(c) {
  const files = untar(await crateBytes(c), `${c.name}-${c.version}`);
  for (const rel of [...files.keys()]) {
    if ((c.removed ?? []).some((p) => rel === p || rel.startsWith(p.endsWith('/') ? p : p + '/'))) files.delete(rel);
    else if (isText(rel, /** @type {Buffer} */ (files.get(rel)))) files.set(rel, toLf(/** @type {Buffer} */ (files.get(rel))));
  }
  return files;
}

/** 内置副本（不含说明文件 PATCHES.md）。 @param {string} dir */
function vendoredTree(dir) {
  const files = readTree(dir);
  files.delete('PATCHES.md');
  return files;
}

/** 补丁里涉及的文件。 @param {string} patch */
export function patchedPaths(patch) {
  // `--no-prefix` 生成：`diff --git a/<路径> b/<路径>`（新增文件两侧都是 `b/<路径>`）。
  return [...patch.matchAll(/^diff --git \S+ [ab]\/(\S+)$/gm)].map((m) => m[1]);
}

/**
 * PATCHES.md 里反引号包住的片段（`` `src/lib.rs` ``、表格单元格里的 `` `quickjs/cutils.c` ``）。
 * 文件 / 目录登记按片段整串精确比对，`src/lib.rs` 不会因为文中有 `src/lib.rs.orig` 或 `xsrc/lib.rs` 而算作已登记。
 * @param {string} notes
 * @returns {Set<string>}
 */
export function backtickSpans(notes) {
  return new Set([...notes.matchAll(/`([^`\n]+)`/g)].map((m) => m[1].trim()));
}

/**
 * 版本号 / 提交 / SHA-256 作为独立的词出现（前后不能紧挨字母、数字、`.`、`-`）：
 * `0.11.3` 不会因为文中有 `0.11.30` 或 `10.11.3` 而算作已写明。
 * @param {string} notes
 * @param {string} key
 */
export function mentionsToken(notes, key) {
  const esc = key.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp(String.raw`(?<![\w.-])${esc}(?![\w-]|\.\w)`).test(notes);
}

// ---- 平台 cfg 白名单 ----

/**
 * @typedef {{ file: string, text: string, count: number, reason: string }} AllowEntry
 * @typedef {{ file: string, hit: Hit }} FileHit
 */

/**
 * 把 `platform` 类命中与白名单对账：白名单按「文件 + 去掉首尾空白的源码行 + 次数」精确匹配；
 * 没有登记的命中、次数不符的条目、不再命中的条目（失效）都报错。只对账 `files` 覆盖到的文件。
 * @param {FileHit[]} hits 全部命中（只看 kind === 'platform'）
 * @param {AllowEntry[]} allow
 * @param {(file: string) => boolean} inScope 本次检查覆盖的文件（只校验这些文件的白名单条目是否失效）
 * @returns {{ rest: FileHit[], problems: string[] }} rest：白名单之外仍需报告的命中
 */
export function applyPlatformAllow(hits, allow, inScope) {
  /** @type {string[]} */
  const problems = [];
  /** @type {Map<string, FileHit[]>} */
  const groups = new Map();
  /** @type {FileHit[]} */
  const rest = [];
  for (const h of hits) {
    if (h.hit.kind !== 'platform') {
      rest.push(h);
      continue;
    }
    const key = `${h.file}\0${h.hit.text}`;
    groups.set(key, [...(groups.get(key) ?? []), h]);
  }
  const seen = new Set();
  for (const e of allow) {
    if (!e.reason || !e.reason.trim()) problems.push(`platform_allow.json：${e.file} 的「${e.text}」没写理由`);
    const key = `${e.file}\0${e.text}`;
    if (seen.has(key)) problems.push(`platform_allow.json：${e.file} 的「${e.text}」重复登记`);
    seen.add(key);
    if (!inScope(e.file)) continue;
    const got = groups.get(key) ?? [];
    const want = e.count ?? 1;
    if (got.length === 0) problems.push(`platform_allow.json：${e.file} 的「${e.text}」已不再命中，白名单条目失效，请删除`);
    else if (got.length !== want) {
      problems.push(`platform_allow.json：${e.file} 的「${e.text}」登记 ${want} 处，实际 ${got.length} 处（第 ${got.map((h) => h.hit.line).join('、')} 行），请逐处复核后改次数`);
    }
  }
  for (const [key, group] of groups) if (!seen.has(key)) rest.push(...group);
  rest.sort((a, b) => (a.file < b.file ? -1 : a.file > b.file ? 1 : a.hit.line - b.hit.line));
  return { rest, problems };
}

// ---- 外部依赖（不在 third_party 的 crate）----

/**
 * @typedef {{ name: string, version: string, source: string | null, checksum: string | null }} LockPackage
 * @typedef {'engine' | 'build' | 'tooling' | 'optional'} DepScope
 * @typedef {Record<string, Partial<Record<HitKind, number>>>} HitSummary 文件 → 类别 → 命中行数
 * @typedef {{ name: string, version: string, checksum: string, scope: DepScope, verdict?: string, hits?: HitSummary, note?: string, forbidFeatures?: string[], forbidReason?: string }} AuditEntry
 */

/**
 * 解析 Cargo.lock 的 `[[package]]`。
 * @param {string} text
 * @returns {LockPackage[]}
 */
export function parseCargoLock(text) {
  return text.split(/^\[\[package\]\]\s*$/m).slice(1).map((block) => {
    const field = (/** @type {string} */ k) => new RegExp(String.raw`^${k} = "([^"]*)"`, 'm').exec(block)?.[1] ?? null;
    const name = field('name');
    const version = field('version');
    if (!name || !version) fail(`Cargo.lock 里有缺 name / version 的 [[package]]：\n${block.trim().slice(0, 200)}`);
    return { name, version, source: field('source'), checksum: field('checksum') };
  });
}

/**
 * 按 `cargo metadata`（不带 --filter-platform，即全部目标平台）的解析图，算出每个包与引擎二进制的关系：
 * - `engine`：从 `root` 沿 normal 依赖（任何目标平台）可达，且不经过 proc-macro——编进引擎二进制；
 * - `build`：只经 build-dependencies 或 proc-macro 可达——在宿主上编译期运行，不进二进制；
 * - `tooling`：只被 dev-dependencies 或其他工作区成员（测试 / 对照工具）用到。
 * 不在解析图里、却在 Cargo.lock 里的（未启用特性的可选依赖）由调用方记为 `optional`。
 * @param {any} meta `cargo metadata --format-version 1` 的输出
 * @param {string} root 引擎包名
 * @returns {Map<string, DepScope>} `name@version` → 范围
 */
export function classifyPackages(meta, root) {
  /** @type {Map<string, any>} */
  const pkgs = new Map(meta.packages.map((/** @type {any} */ p) => [p.id, p]));
  /** @type {Map<string, any>} */
  const nodes = new Map(meta.resolve.nodes.map((/** @type {any} */ n) => [n.id, n]));
  const key = (/** @type {string} */ id) => `${pkgs.get(id).name}@${pkgs.get(id).version}`;
  const isProcMacro = (/** @type {string} */ id) => pkgs.get(id).targets.some((/** @type {any} */ t) => t.kind.includes('proc-macro'));
  const rootId = meta.packages.find((/** @type {any} */ p) => p.name === root && meta.workspace_members.includes(p.id))?.id;
  if (!rootId) fail(`cargo metadata 里没有工作区成员 ${root}`);
  /**
   * 解析图里的边只在依赖真被启用时才算：`cargo metadata` 会把弱依赖特性（`euclid?/std`）引用的
   * 可选依赖也画成边，而 `cargo build` / `cargo tree` 并不编译它。可选依赖要求父包已启用的特性里
   * 有它的隐式特性（依赖名）、`dep:名字` 或不带 `?` 的 `名字/特性`。
   * @param {string} parent @param {any} d @param {string | null} kind
   */
  const active = (parent, d, kind) => {
    const pkg = pkgs.get(parent);
    const depName = pkgs.get(d.pkg).name;
    const decls = pkg.dependencies.filter((/** @type {any} */ x) => x.name === depName && (x.kind ?? null) === kind);
    if (!decls.length || decls.some((/** @type {any} */ x) => !x.optional)) return true;
    const on = new Set(nodes.get(parent)?.features ?? []);
    return decls.some((/** @type {any} */ x) => {
      const local = x.rename ?? x.name;
      return on.has(local) || [...on].some((f) => (pkg.features[f] ?? []).some((/** @type {string} */ v) => v === `dep:${local}` || v.startsWith(`${local}/`)));
    });
  };
  /** @param {string} parent @param {any} d @param {(string | null)[]} kinds */
  const hasKind = (parent, d, kinds) => d.dep_kinds.some((/** @type {any} */ k) => kinds.includes(k.kind) && active(parent, d, k.kind));
  // 引擎：normal 边，不进入 proc-macro。
  const engine = new Set([rootId]);
  /** @type {string[]} */
  const buildRoots = [];
  for (const queue = [rootId]; queue.length;) {
    const id = /** @type {string} */ (queue.pop());
    for (const d of nodes.get(id)?.deps ?? []) {
      if (hasKind(id, d, ['build'])) buildRoots.push(d.pkg);
      if (!hasKind(id, d, [null])) continue;
      if (isProcMacro(d.pkg)) buildRoots.push(d.pkg);
      else if (!engine.has(d.pkg)) {
        engine.add(d.pkg);
        queue.push(d.pkg);
      }
    }
  }
  // 编译期：从 build 依赖与 proc-macro 出发，沿 normal + build 边。
  const build = new Set();
  for (const queue = [...buildRoots]; queue.length;) {
    const id = /** @type {string} */ (queue.pop());
    if (engine.has(id) || build.has(id)) continue;
    build.add(id);
    for (const d of nodes.get(id)?.deps ?? []) if (hasKind(id, d, [null, 'build'])) queue.push(d.pkg);
  }
  /** @type {Map<string, DepScope>} */
  const out = new Map();
  for (const id of nodes.keys()) out.set(key(id), engine.has(id) ? 'engine' : build.has(id) ? 'build' : 'tooling');
  return out;
}

/**
 * 特性守卫：登记了 `forbidFeatures` 的外部 crate，在解析图里不得启用这些特性。用于「同一份源码按特性
 * 换实现」的情况——例如 ttf-parser / rustybuzz 开了 `std` 时 `f32::cos` 等走平台 libm，关掉时走
 * `core_maths`（纯 Rust 的 libm）。
 * @param {any} meta `cargo metadata --format-version 1` 的输出
 * @param {AuditEntry[]} audit
 * @returns {string[]}
 */
export function checkFeatures(meta, audit) {
  /** @type {string[]} */
  const problems = [];
  /** @type {Map<string, string[]>} */
  const enabled = new Map();
  const pkgs = new Map(meta.packages.map((/** @type {any} */ p) => [p.id, p]));
  for (const n of meta.resolve.nodes) {
    const p = pkgs.get(n.id);
    enabled.set(`${p.name}@${p.version}`, n.features ?? []);
  }
  for (const e of audit) {
    if (!e.forbidFeatures?.length) continue;
    const on = enabled.get(`${e.name}@${e.version}`);
    if (!on) {
      problems.push(`dependency_audit.json: ${e.name} ${e.version} 登记了 forbidFeatures，但不在解析图里`);
      continue;
    }
    for (const f of e.forbidFeatures) {
      if (on.includes(f)) problems.push(`${e.name} ${e.version} 启用了禁止的特性 \`${f}\`（dependency_audit.json：${e.forbidReason ?? '见 note'}）`);
    }
  }
  return problems;
}

/**
 * 外部 crate 里参与编译的源码：`.rs`（含 build.rs）与 `.c` / `.h`；不含 tests / benches / examples / fuzz 与 `src/bin`。
 * @param {string} rel
 * @returns {'rust' | 'c' | null}
 */
export function depSourceLang(rel) {
  if (/^(?:tests|benches|examples|fuzz|testdata|test-data)\//.test(rel) || /^src\/bin\//.test(rel)) return null;
  return rel.endsWith('.rs') ? 'rust' : /\.[ch]$/.test(rel) ? 'c' : null;
}

/**
 * 一个 crate 全部编译源码的命中汇总（文件 → 类别 → 行数）。
 * @param {Map<string, Buffer>} files
 * @returns {HitSummary}
 */
export function summarizeHits(files) {
  /** @type {HitSummary} */
  const out = {};
  for (const rel of [...files.keys()].sort()) {
    const lang = depSourceLang(rel);
    if (!lang) continue;
    for (const h of bannedCalls(/** @type {Buffer} */ (files.get(rel)).toString('utf8'), lang)) {
      const f = (out[rel] ??= {});
      f[h.kind] = (f[h.kind] ?? 0) + 1;
    }
  }
  return out;
}

/** 汇总的规范化字符串（键排序），用于比对登记值与实测值。 @param {HitSummary | undefined} s */
const canonHits = (s) => JSON.stringify(Object.keys(s ?? {}).sort().map((f) => [f, Object.entries(/** @type {HitSummary} */ (s)[f]).filter(([, n]) => n).sort()]));

/**
 * Cargo.lock 守卫：每个来自 crates.io 的包都要在 dependency_audit.json 登记（名字、版本、checksum、范围），
 * 内置 crate 的版本要与 vendor.json 一致；登记了却已不在 Cargo.lock 里的条目也报错。
 * @param {LockPackage[]} lock
 * @param {AuditEntry[]} audit
 * @param {{ name: string, version: string }[]} vendored
 * @param {Map<string, DepScope> | null} scopes classifyPackages 的结果（null：不核对范围）
 * @returns {string[]}
 */
export function checkLock(lock, audit, vendored, scopes) {
  /** @type {string[]} */
  const problems = [];
  /** @type {Map<string, AuditEntry>} */
  const byKey = new Map();
  for (const e of audit) {
    const k = `${e.name}@${e.version}`;
    if (byKey.has(k)) problems.push(`dependency_audit.json：${k} 重复登记`);
    byKey.set(k, e);
  }
  const used = new Set();
  for (const p of lock) {
    const k = `${p.name}@${p.version}`;
    if (!p.source) {
      const v = vendored.find((c) => c.name === p.name);
      if (v && v.version !== p.version) problems.push(`Cargo.lock：内置 crate ${p.name} 为 ${p.version}，vendor.json 登记的是 ${v.version}`);
      continue; // 工作区成员与 [patch] 换成的内置副本
    }
    if (!p.source.startsWith('registry+')) {
      problems.push(`Cargo.lock：${k} 来自 ${p.source}，只允许 crates.io 包（或 third_party 内置副本）`);
      continue;
    }
    if (vendored.some((c) => c.name === p.name)) {
      problems.push(`Cargo.lock：${k} 是 crates.io 原包，而 vendor.json 登记了内置副本——[patch.crates-io] 没有生效`);
      continue;
    }
    const e = byKey.get(k);
    if (!e) {
      const others = audit.filter((x) => x.name === p.name).map((x) => x.version);
      problems.push(`Cargo.lock：${k} 没有在 third_party/dependency_audit.json 登记${others.length ? `（登记的是 ${others.join('、')}，版本变了要重新审计）` : '（新依赖必须先审计登记）'}`);
      continue;
    }
    used.add(k);
    if (e.checksum !== p.checksum) problems.push(`Cargo.lock：${k} 的 checksum 与 dependency_audit.json 不符`);
    const want = scopes ? (scopes.get(k) ?? 'optional') : null;
    if (want && e.scope !== want) problems.push(`dependency_audit.json：${k} 登记为 ${e.scope}，按 cargo metadata 实际是 ${want}`);
    if (e.scope === 'engine' && e.verdict !== 'clean' && e.verdict !== 'allowed') {
      problems.push(`dependency_audit.json：${k} 进引擎二进制，结论是「${e.verdict ?? '未写'}」（只有 clean / allowed 通过）${e.note ? `：${e.note}` : ''}`);
    }
    if (e.scope === 'engine' && e.verdict === 'allowed' && !e.note) problems.push(`dependency_audit.json：${k} 有命中但没写为什么不影响确定性（note）`);
  }
  for (const k of byKey.keys()) if (!used.has(k)) problems.push(`dependency_audit.json：${k} 已不在 Cargo.lock 里，请删除这条登记`);
  return problems;
}

/**
 * 工作区里编进引擎二进制、移植了第三方算法的库 crate（dependency_audit.json 的 `workspace`，例如移植 Skia
 * 模糊核的 fl_blur）。与外部依赖同一套规则：要在 Cargo.lock 里（工作区成员没有 source）、范围与 cargo metadata
 * 算出的一致、编译源码重新扫描后的命中汇总与登记一致、进引擎的结论只有 clean / allowed 通过；
 * 登记了却已不在 Cargo.lock 里的条目也报错。
 * @typedef {{ name: string, path: string, scope: DepScope, verdict?: string, hits?: HitSummary, note?: string }} WorkspaceEntry
 * @param {LockPackage[]} lock
 * @param {WorkspaceEntry[]} entries
 * @param {Map<string, DepScope> | null} scopes classifyPackages 的结果（null：不核对范围）
 * @param {(path: string) => Map<string, Buffer>} readCrate 读出 crate 目录（相对仓库根）下的全部文件
 * @returns {string[]}
 */
export function checkWorkspace(lock, entries, scopes, readCrate) {
  /** @type {string[]} */
  const problems = [];
  const seen = new Set();
  for (const e of entries) {
    if (seen.has(e.name)) problems.push(`dependency_audit.json：工作区 crate ${e.name} 重复登记`);
    seen.add(e.name);
    const p = lock.find((x) => x.name === e.name && !x.source);
    if (!p) {
      problems.push(`dependency_audit.json：工作区 crate ${e.name} 已不在 Cargo.lock 里，请删除这条登记`);
      continue;
    }
    const want = scopes ? (scopes.get(`${p.name}@${p.version}`) ?? 'optional') : null;
    if (want && e.scope !== want) problems.push(`dependency_audit.json：工作区 crate ${e.name} 登记为 ${e.scope}，按 cargo metadata 实际是 ${want}`);
    if (e.scope === 'engine' && e.verdict !== 'clean' && e.verdict !== 'allowed') {
      problems.push(`dependency_audit.json：工作区 crate ${e.name} 进引擎二进制，结论是「${e.verdict ?? '未写'}」（只有 clean / allowed 通过）`);
    }
    if (e.verdict === 'allowed' && !e.note) problems.push(`dependency_audit.json：工作区 crate ${e.name} 有命中但没写为什么不影响确定性（note）`);
    const got = summarizeHits(readCrate(e.path));
    if (canonHits(got) !== canonHits(e.hits)) {
      problems.push(`dependency_audit.json：工作区 crate ${e.name}（${e.path}）的命中汇总与登记不一致，实测 ${JSON.stringify(got)}`);
    }
  }
  return problems;
}

/**
 * 重新扫描进引擎二进制的外部 crate（crates.io 原包，按 Cargo.lock 的 checksum 校验），命中汇总须与登记一致。
 * @param {AuditEntry[]} audit
 * @returns {Promise<string[]>}
 */
async function rescanDeps(audit) {
  /** @type {string[]} */
  const problems = [];
  for (const e of audit.filter((x) => x.scope === 'engine')) {
    const files = untar(await crateBytes({ name: e.name, version: e.version, sha256: e.checksum }), `${e.name}-${e.version}`);
    const got = summarizeHits(files);
    const n = Object.keys(got).length;
    if (e.verdict === 'clean' && n) problems.push(`dependency_audit.json：${e.name}@${e.version} 登记为 clean，实际有命中：${JSON.stringify(got)}`);
    else if (canonHits(got) !== canonHits(e.hits)) {
      problems.push(`dependency_audit.json：${e.name}@${e.version} 的命中与登记不一致，请复核后更新 hits 与 note\n    实际：${JSON.stringify(got)}`);
    }
  }
  return problems;
}

/** @returns {any} */
function cargoMetadata() {
  const r = spawnSync(resolveExecutable('cargo'), ['metadata', '--format-version', '1', '--locked'], { cwd: dirname(here), encoding: 'utf8', maxBuffer: 1 << 30 });
  if (r.error) fail(`cargo metadata 无法运行：${r.error.message}`);
  if (r.status !== 0) fail(`cargo metadata 失败：\n${r.stderr}`);
  return JSON.parse(r.stdout);
}

// ---- 命令 ----

/** @param {{ dir: string }} c */
const patchFile = (c) => join(here, 'patches', `${c.dir}.patch`);

/** @param {any} c @param {string} work */
async function writePatch(c, work) {
  const a = join(work, 'a');
  const b = join(work, 'b');
  writeTree(a, await upstreamTree(c));
  writeTree(b, vendoredTree(join(here, c.dir)));
  const r = git(['diff', '--no-index', '--binary', '--no-color', '--no-ext-diff', '--no-textconv', '--full-index', '--no-prefix', 'a', 'b'], work);
  if (r.status !== 0 && r.status !== 1) fail(`${c.dir}: git diff 失败\n${r.stderr}`);
  mkdirSync(join(here, 'patches'), { recursive: true });
  writeFileSync(patchFile(c), r.stdout);
  console.log(`${c.dir}: 写出 ${relative(process.cwd(), patchFile(c))}（${patchedPaths(r.stdout.toString('utf8')).length} 个文件）`);
}

/**
 * @param {any} c
 * @param {string} work
 * @returns {Promise<{ problems: string[], hits: FileHit[] }>} 问题列表与禁用调用命中（白名单在 main 里统一对账）
 */
async function checkCrate(c, work) {
  /** @type {string[]} */
  const problems = [];
  const dir = join(here, c.dir);
  const notes = existsSync(join(dir, 'PATCHES.md')) ? readFileSync(join(dir, 'PATCHES.md'), 'utf8') : '';
  if (!notes) problems.push(`${c.dir}: 缺 PATCHES.md`);
  for (const key of [c.version, c.vcs, c.sha256]) {
    if (notes && !mentionsToken(notes, key)) problems.push(`${c.dir}: PATCHES.md 没写上游版本 / 提交 / SHA-256：${key}`);
  }
  // 原包 + 登记的补丁 应与内置副本逐字节相同。
  const a = join(work, 'a');
  writeTree(a, await upstreamTree(c));
  git(['init', '-q'], a);
  const patch = existsSync(patchFile(c)) ? readFileSync(patchFile(c)) : Buffer.alloc(0);
  if (patch.length) {
    const r = git(['apply', '--binary', '--whitespace=nowarn', '-p1', '--unsafe-paths', patchFile(c)], a);
    if (r.status !== 0) problems.push(`${c.dir}: 登记的补丁无法打到原包上\n${r.stderr}`);
  }
  rmSync(join(a, '.git'), { recursive: true, force: true });
  const expected = readTree(a);
  const actual = vendoredTree(dir);
  for (const [rel, buf] of actual) {
    const exp = expected.get(rel);
    if (!exp) problems.push(`${c.dir}/${rel}: 原包与补丁里都没有这个文件`);
    else if (!exp.equals(buf)) problems.push(`${c.dir}/${rel}: 与「原包 + 登记补丁」不一致（改了源码要重新生成补丁并在 PATCHES.md 登记）`);
  }
  for (const rel of expected.keys()) if (!actual.has(rel)) problems.push(`${c.dir}/${rel}: 内置副本缺少这个文件`);
  // 补丁涉及的每个文件、删掉的每个目录都要在 PATCHES.md 里用反引号点名（整串精确匹配）。
  const spans = backtickSpans(notes);
  for (const rel of [...patchedPaths(patch.toString('utf8')), ...(c.removed ?? [])]) {
    if (notes && !spans.has(rel)) problems.push(`${c.dir}: 补丁改了 ${rel}，但 PATCHES.md 没有用反引号登记这个路径`);
  }
  // 禁用调用。
  /** @type {FileHit[]} */
  const hits = [];
  for (const rel of c.compiled ?? []) {
    let matched = false;
    for (const [file, buf] of actual) {
      if (!(file === rel || file.startsWith(rel + '/'))) continue;
      matched = true;
      const lang = file.endsWith('.rs') ? 'rust' : /\.[ch]$/.test(file) ? 'c' : null;
      if (!lang) continue;
      for (const hit of bannedCalls(buf.toString('utf8'), lang)) hits.push({ file: `${c.dir}/${file}`, hit });
    }
    if (!matched) problems.push(`${c.dir}: vendor.json 的 compiled 里登记了 ${rel}，但内置副本里没有`);
  }
  return { problems, hits };
}

async function main() {
  const write = process.argv.includes('--write');
  const only = process.argv.slice(2).filter((a) => !a.startsWith('--'));
  const crates = manifest.crates.filter((/** @type {any} */ c) => !only.length || only.includes(c.dir));
  if (only.length && crates.length !== only.length) fail(`vendor.json 里没有：${only.join(' ')}`);
  // 与 third_party/ 下实际目录一一对应，防止新增内置 crate 绕过守卫。
  const dirs = readdirSync(here).filter((n) => statSync(join(here, n)).isDirectory() && n !== 'patches').sort();
  const listed = manifest.crates.map((/** @type {any} */ c) => c.dir).sort();
  if (dirs.join() !== listed.join()) fail(`third_party/ 下的目录 [${dirs}] 与 vendor.json [${listed}] 不一致`);
  /** @type {string[]} */
  const problems = [];
  /** @type {FileHit[]} */
  const hits = [];
  for (const c of crates) {
    const work = mkdtempSync(join(tmpdir(), 'fl-vendor-'));
    try {
      if (write) await writePatch(c, work);
      else {
        const r = await checkCrate(c, work);
        problems.push(...r.problems);
        hits.push(...r.hits);
      }
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  }
  if (write) return 0;
  // 平台 cfg 白名单。
  const allow = JSON.parse(readFileSync(join(here, 'platform_allow.json'), 'utf8'));
  const checkedDirs = new Set(crates.map((/** @type {any} */ c) => c.dir));
  const { rest, problems: allowProblems } = applyPlatformAllow(hits, allow.allow, (f) => checkedDirs.has(f.split('/')[0]));
  problems.push(...allowProblems);
  for (const { file, hit } of rest) problems.push(`${file}:${hit.line}: ${hit.why}\n    ${hit.text}`);
  // 外部依赖：Cargo.lock 守卫与重新扫描（只在全量检查时做）。
  let depSummary = '';
  if (!only.length) {
    const audit = JSON.parse(readFileSync(join(here, 'dependency_audit.json'), 'utf8'));
    const lock = parseCargoLock(readFileSync(join(dirname(here), 'Cargo.lock'), 'utf8'));
    const meta = cargoMetadata();
    const scopes = classifyPackages(meta, audit.root);
    problems.push(...checkLock(lock, audit.crates, manifest.crates, scopes));
    problems.push(...checkWorkspace(lock, audit.workspace ?? [], scopes, (p) => readTree(join(dirname(here), p))));
    problems.push(...checkFeatures(meta, audit.crates));
    problems.push(...await rescanDeps(audit.crates));
    const engine = audit.crates.filter((/** @type {AuditEntry} */ e) => e.scope === 'engine').length;
    depSummary = `；Cargo.lock 的 ${audit.crates.length} 个外部 crate 均已登记（进引擎 ${engine} 个，已重新扫描），工作区移植 crate ${(audit.workspace ?? []).length} 个已重新扫描`;
  }
  for (const p of problems) console.log(p);
  console.log(problems.length ? `${problems.length} 处问题` : `${crates.length} 个内置 crate 与「原包 + 登记补丁」一致，编译源码里没有禁用调用${depSummary}`);
  return problems.length ? 1 : 0;
}

if (resolve(process.argv[1] ?? '') === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = await main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 2;
  }
}
