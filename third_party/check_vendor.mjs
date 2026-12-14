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
// 退出码：0 通过，1 有不一致或禁用调用，2 工具错误。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { homedir, tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';

const here = dirname(fileURLToPath(import.meta.url));
const manifest = JSON.parse(readFileSync(join(here, 'vendor.json'), 'utf8'));

// ---- 禁用调用（只查会编译进产物的源码） ----

/** 单参数（只有 self）的超越函数：标准库方法调用形如 `x.sin()`。 */
const UNARY = ['sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'sin_cos', 'sinh', 'cosh', 'tanh', 'asinh', 'acosh',
  'atanh', 'exp', 'exp2', 'exp_m1', 'ln', 'ln_1p', 'log2', 'log10', 'cbrt', 'gamma', 'ln_gamma'];
/** 带参数的：`x.powf(y)`。`Vec2::atan2()` 这类无参自定义方法按参数个数区分开。 */
const BINARY = ['atan2', 'log', 'powf', 'powi', 'hypot'];
const RUST_BANNED = [
  { re: new RegExp(String.raw`\.(?:${UNARY.join('|')})\(\s*\)`), why: '标准库超越函数走平台 libm，改用 det_math（libm crate）' },
  { re: new RegExp(String.raw`\.(?:${BINARY.join('|')})\(\s*[^)\s]`), why: '标准库超越函数 / powi 走平台 libm，改用 det_math（libm crate）' },
  { re: new RegExp(String.raw`\b(?:f32|f64)::(?:${[...UNARY, ...BINARY, 'mul_add'].join('|')})\b`), why: '标准库超越函数 / mul_add 走平台 libm' },
  { re: /\b(?:core|std)::arch\b|\btarget_feature\b|is_[a-z0-9_]+_feature_detected!/, why: '架构相关 SIMD 路径，各架构结果可能不同' },
];
/** C 源码：libm 的超越函数（含 f / l 后缀）。QuickJS 的 Math 走 P10 的 fl_det_*。 */
const C_FUNCS = ['sin', 'cos', 'tan', 'asin', 'acos', 'atan', 'atan2', 'sinh', 'cosh', 'tanh', 'asinh', 'acosh', 'atanh',
  'exp', 'exp2', 'expm1', 'log', 'log1p', 'log2', 'log10', 'pow', 'cbrt', 'hypot', 'fma', 'tgamma', 'lgamma', 'erf', 'erfc'];
const C_BANNED = [
  { re: new RegExp(String.raw`(?<![\w.>])(?:${C_FUNCS.join('|')})[fl]?\s*\(`), why: '平台 libm 超越函数，改走 fl_det_*（PATCHES.md P10）' },
  { re: /(?<![\w.>])(?:strtod|strtof|strtold|atof|setlocale|localeconv)\s*\(/, why: '受 locale 与平台 libc 影响的数字解析（PATCHES.md P11）' },
];

/**
 * 去掉注释与字符串字面量（保留换行，行号不变）。
 * @param {string} text
 * @param {'rust' | 'c'} lang
 */
export function stripCode(text, lang) {
  let out = '';
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    const n = text[i + 1];
    if (c === '/' && n === '/') {
      while (i < text.length && text[i] !== '\n') i++;
    } else if (c === '/' && n === '*') {
      i += 2;
      while (i < text.length && !(text[i] === '*' && text[i + 1] === '/')) out += text[i++] === '\n' ? '\n' : '';
      i += 2;
    } else if (c === '"') {
      i++;
      while (i < text.length && text[i] !== '"') {
        if (text[i] === '\\') i++;
        if (text[i] === '\n') out += '\n';
        i++;
      }
      i++;
      out += '""';
    } else if (lang === 'c' && c === "'") {
      i++;
      while (i < text.length && text[i] !== "'") i += text[i] === '\\' ? 2 : 1;
      i++;
      out += "''";
    } else {
      out += c;
      i++;
    }
  }
  return out;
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

/**
 * @param {string} text
 * @param {'rust' | 'c'} lang
 * @returns {{ line: number, text: string, why: string }[]}
 */
export function bannedCalls(text, lang) {
  const code = lang === 'c' ? stripCode(stripIfZero(text), 'c') : stripCfgTest(stripCode(text, 'rust'));
  const rules = lang === 'c' ? C_BANNED : RUST_BANNED;
  const src = text.split('\n');
  const hits = code.split('\n').flatMap((line, i) => rules.filter((r) => r.re.test(line))
    .map((r) => ({ line: i + 1, text: src[i].trim(), why: r.why })));
  if (lang === 'rust') {
    for (const line of floatMulAddLines(code)) {
      hits.push({ line, text: src[line - 1].trim(), why: 'f32 / f64 的 mul_add 在无 FMA 指令的目标上调平台 fma，改用 libm::fma' });
    }
    hits.sort((a, b) => a.line - b.line);
  }
  return hits;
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
  if (sha256(buf) !== c.sha256) fail(`${file} 的 SHA-256 与 vendor.json 不符`);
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
  const r = spawnSync('git', ['-c', 'core.autocrlf=false', '-c', 'core.safecrlf=false', '-c', 'core.quotePath=false',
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
 * @returns {Promise<string[]>} 问题列表
 */
async function checkCrate(c, work) {
  /** @type {string[]} */
  const problems = [];
  const dir = join(here, c.dir);
  const notes = existsSync(join(dir, 'PATCHES.md')) ? readFileSync(join(dir, 'PATCHES.md'), 'utf8') : '';
  if (!notes) problems.push(`${c.dir}: 缺 PATCHES.md`);
  for (const key of [c.version, c.vcs, c.sha256]) {
    if (notes && !notes.includes(key)) problems.push(`${c.dir}: PATCHES.md 没写上游版本 / 提交 / SHA-256：${key}`);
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
  // 补丁涉及的每个文件、删掉的每个目录都要在 PATCHES.md 里点名。
  for (const rel of [...patchedPaths(patch.toString('utf8')), ...(c.removed ?? [])]) {
    if (notes && !notes.includes(rel)) problems.push(`${c.dir}: 补丁改了 ${rel}，但 PATCHES.md 没有登记`);
  }
  // 禁用调用。
  for (const rel of c.compiled ?? []) {
    for (const [file, buf] of actual) {
      if (!(file === rel || file.startsWith(rel + '/'))) continue;
      const lang = file.endsWith('.rs') ? 'rust' : /\.[ch]$/.test(file) ? 'c' : null;
      if (!lang) continue;
      for (const hit of bannedCalls(buf.toString('utf8'), lang)) {
        problems.push(`${c.dir}/${file}:${hit.line}: ${hit.why}\n    ${hit.text}`);
      }
    }
  }
  return problems;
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
  for (const c of crates) {
    const work = mkdtempSync(join(tmpdir(), 'fl-vendor-'));
    try {
      if (write) await writePatch(c, work);
      else problems.push(...await checkCrate(c, work));
    } finally {
      rmSync(work, { recursive: true, force: true });
    }
  }
  if (write) return 0;
  for (const p of problems) console.log(p);
  console.log(problems.length ? `${problems.length} 处问题` : `${crates.length} 个内置 crate 与「原包 + 登记补丁」一致，编译源码里没有禁用调用`);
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
