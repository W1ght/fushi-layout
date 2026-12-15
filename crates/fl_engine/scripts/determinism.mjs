// 跨平台确定性检查的纯函数部分：枚举语料、生成引擎批量请求、比较多份输出目录。
// 命令行入口见 determinism_dump.mjs，背景见 docs/conformance.md「跨平台确定性」。
import { createHash } from 'node:crypto';
import { existsSync, readdirSync, readFileSync, statSync } from 'node:fs';
import { join, relative, sep } from 'node:path';

/**
 * 每个用例 × 组合输出的三种产物：L1 转储、fl-display 帧，以及可移植 CPU 绘制端（tiny-skia）画出的 PNG。
 * 帧里的 SVG 图片按矢量原样转交，滤镜与光栅化只在 CPU 绘制里发生，所以 PNG 也要逐字节相同。
 * 已废弃的旧版显示列表（`--display-list-out`）不再比较，见 docs/display.md「旧版显示列表的废弃」。
 */
export const ARTIFACTS = Object.freeze([
  { flag: '--out', ext: '.l1.json' },
  { flag: '--frame-out', ext: '.frame.json' },
  { flag: '--png-out', ext: '.png' },
]);

/**
 * 拼接引擎参数里的路径。相对路径一律用 `/`，让同一份请求能在任何平台（含经 adb 转发到 Android 设备）上
 * 按仓库根解析；绝对路径保持原样。
 * @param {string} dir
 * @param {string} rel POSIX 相对路径
 */
export function joinPath(dir, rel) {
  return /[\\/]$/.test(dir) ? dir + rel : `${dir}/${rel}`;
}

/** 引擎输出参数（产物路径）的旗标。 */
export const OUTPUT_FLAGS = Object.freeze(ARTIFACTS.map((a) => a.flag));

/**
 * 按 UTF-16 码元排序（与 locale 无关，各平台顺序相同）。
 * @param {string} a
 * @param {string} b
 */
export function byCodeUnit(a, b) {
  if (a < b) return -1;
  return a > b ? 1 : 0;
}

/**
 * 列出 root 下全部 .html，返回相对 root 的 POSIX 路径，按字典序。
 * @param {string} root
 * @returns {string[]}
 */
export function listHtml(root) {
  /** @type {string[]} */
  const out = [];
  /** @param {string} dir */
  const walk = (dir) => {
    for (const name of readdirSync(dir).sort(byCodeUnit)) {
      const p = join(dir, name);
      if (statSync(p).isDirectory()) walk(p);
      else if (name.endsWith('.html')) out.push(relative(root, p).split(sep).join('/'));
    }
  };
  if (existsSync(root)) walk(root);
  return out;
}

/**
 * 一个渲染请求：引擎 argv 与产物路径前缀（相对输出目录、POSIX 分隔）。
 * @typedef {{ argv: string[], stem: string }} Request
 */

/**
 * @param {{ suite: string, root: string, id: string, scripts: boolean, step: number,
 *   variant: { id: string, args: string[] }, backend: string | null, outDir: string }} p
 * @returns {Request}
 */
export function renderRequest({ suite, root, id, scripts, step, variant, backend, outDir }) {
  const label = backend ?? 'default';
  const variantId = step ? `${variant.id}-step${step}` : variant.id;
  const stem = [label, variantId, suite, id.slice(0, -'.html'.length)].join('/');
  const argv = [joinPath(root, id), '--case-id', id, ...variant.args, '--matrix-injection', 'layer'];
  if (scripts) argv.push('--scripts');
  if (step) argv.push('--step', String(step));
  // 默认后端组不传参数，检验的正是「不指定时」的结果与平台无关。
  if (backend) argv.push('--glyph-metrics', backend);
  for (const { flag, ext } of ARTIFACTS) argv.push(flag, joinPath(outDir, stem + ext));
  return { argv, stem };
}

/**
 * 列出目录下全部文件（相对路径、POSIX 分隔、字典序）。
 * @param {string} dir
 * @returns {string[]}
 */
export function listFiles(dir) {
  /** @type {string[]} */
  const out = [];
  /** @param {string} d */
  const walk = (d) => {
    for (const name of readdirSync(d).sort(byCodeUnit)) {
      const p = join(d, name);
      if (statSync(p).isDirectory()) walk(p);
      else out.push(relative(dir, p).split(sep).join('/'));
    }
  };
  walk(dir);
  return out.sort(byCodeUnit);
}

/**
 * 两段字节的首处差异：偏移、行号与两边该行（截断到 200 字符）。相同时返回 null。
 * @param {Buffer} a
 * @param {Buffer} b
 * @returns {{ offset: number, line: number, a: string, b: string } | null}
 */
export function firstDifference(a, b) {
  const n = Math.min(a.length, b.length);
  let i = 0;
  while (i < n && a[i] === b[i]) i++;
  if (i === n && a.length === b.length) return null;
  let line = 1;
  let start = 0;
  for (let k = 0; k < i; k++) {
    if (a[k] === 0x0a) {
      line++;
      start = k + 1;
    }
  }
  /** @param {Buffer} buf */
  const lineOf = (buf) => {
    let end = buf.indexOf(0x0a, start);
    if (end < 0) end = buf.length;
    return buf.subarray(start, end).toString('utf8').slice(0, 200);
  };
  return { offset: i, line, a: lineOf(a), b: lineOf(b) };
}

/**
 * 以第一份为基准逐份比较目录：缺文件、多文件与内容差异都算不一致。
 * @param {string[]} dirs
 * @returns {{ files: number, problems: string[] }}
 */
export function compareDirs(dirs) {
  if (dirs.length < 2) throw new Error('至少需要两份输出目录');
  const [base, ...others] = dirs;
  const baseFiles = listFiles(base);
  if (!baseFiles.length) throw new Error(`${base} 没有任何文件`);
  /** @type {string[]} */
  const problems = [];
  for (const other of others) {
    const files = new Set(listFiles(other));
    for (const f of baseFiles) {
      if (!files.has(f)) {
        problems.push(`${other} 缺少 ${f}`);
        continue;
      }
      files.delete(f);
      const diff = firstDifference(readFileSync(join(base, f)), readFileSync(join(other, f)));
      if (diff) {
        problems.push(`${f} 不一致（${base} 对 ${other}）：字节 ${diff.offset}、第 ${diff.line} 行\n` +
          `  ${base}: ${diff.a}\n  ${other}: ${diff.b}`);
      }
    }
    for (const f of files) problems.push(`${other} 多出 ${f}`);
  }
  return { files: baseFiles.length, problems };
}

/**
 * 一份输出目录的摘要：相对路径 → SHA-256。各平台先只交换摘要，一致就不必传全量产物。
 * @param {string} dir
 * @returns {Record<string, string>}
 */
export function manifestOf(dir) {
  const files = listFiles(dir);
  if (!files.length) throw new Error(`${dir} 没有任何文件`);
  /** @type {Record<string, string>} */
  const out = {};
  for (const f of files) out[f] = createHash('sha256').update(readFileSync(join(dir, f))).digest('hex');
  return out;
}

/**
 * 以第一份摘要为基准比较多份摘要，列出缺失、多余与哈希不同的文件。
 * @param {{ name: string, files: Record<string, string> }[]} manifests
 * @returns {{ files: number, problems: string[], differing: string[] }}
 */
export function compareManifests(manifests) {
  if (manifests.length < 2) throw new Error('至少需要两份摘要');
  const [base, ...others] = manifests;
  const baseFiles = Object.keys(base.files).sort(byCodeUnit);
  if (!baseFiles.length) throw new Error(`${base.name} 没有任何文件`);
  /** @type {string[]} */
  const problems = [];
  /** @type {Set<string>} */
  const differing = new Set();
  for (const other of others) {
    for (const f of baseFiles) {
      const h = other.files[f];
      if (h === undefined) {
        problems.push(`${other.name} 缺少 ${f}`);
        differing.add(f);
      } else if (h !== base.files[f]) {
        problems.push(`${f} 哈希不同（${base.name} 对 ${other.name}）`);
        differing.add(f);
      }
    }
    for (const f of Object.keys(other.files).sort(byCodeUnit)) {
      if (!(f in base.files)) {
        problems.push(`${other.name} 多出 ${f}`);
        differing.add(f);
      }
    }
  }
  return { files: baseFiles.length, problems, differing: [...differing].sort(byCodeUnit) };
}
