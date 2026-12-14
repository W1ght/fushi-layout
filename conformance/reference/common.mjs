// 参考端公共模块：Chromium（extract.mjs）与 WebKit（extract_webkit.mjs）提取器共用的
// 命令行参数、用例收集、case_id、fl-tree/1 提取脚本与输出写出。只用 Node 内置模块。
// 矩阵注入见 matrix_inject.mjs（唯一注入实现）。
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readdirSync, readFileSync, realpathSync, statSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { LAYER_ORDER_ATTR, MATRIX_DEFAULTS, formatVariantId, validateMatrixOptions } from './matrix_inject.mjs';

const here = dirname(fileURLToPath(import.meta.url));
export const corpusRoot = resolve(here, '..', 'corpus');

/** fl-tree 转储格式版本（与 crates/fl_tree 的 SCHEMA 一致）。 */
export const SCHEMA = 'fl-tree/1';

/** 允许的本地协议；其余（http/https/ws 等）一律拦截并判红。 */
export const ALLOWED_LOCAL_SCHEMES = /^(file:|data:|about:|blob:)/i;

/**
 * @typedef {{
 *   out: string,
 *   viewport: string,
 *   dpr: number,
 *   fontSize: number,
 *   lineHeight: string,
 *   writingMode: string,
 *   theme: string,
 *   uiScale: number,
 *   inputs: string[],
 * }} MatrixCliOptions
 */

/** @param {string} msg @returns {never} */
export function usage(msg) {
  console.error(msg);
  process.exit(2);
}

/**
 * 矩阵维度与输出目录的默认值。
 * @param {string} out 默认输出目录
 * @returns {MatrixCliOptions}
 */
export function matrixCliDefaults(out) {
  return {
    out,
    viewport: MATRIX_DEFAULTS.viewport,
    dpr: MATRIX_DEFAULTS.dpr,
    fontSize: MATRIX_DEFAULTS.fontSize,
    lineHeight: MATRIX_DEFAULTS.lineHeight,
    writingMode: MATRIX_DEFAULTS.writingMode,
    theme: MATRIX_DEFAULTS.theme,
    uiScale: MATRIX_DEFAULTS.uiScale,
    inputs: [],
  };
}

/**
 * 矩阵维度与 --out 的参数 setter（各提取器在此基础上加自己的参数）。
 * @param {MatrixCliOptions} opt
 * @returns {Record<string, (v: string) => void>}
 */
export function matrixSetters(opt) {
  return {
    '--out': (v) => {
      opt.out = resolve(v);
    },
    '--viewport': (v) => {
      opt.viewport = v;
    },
    '--dpr': (v) => {
      opt.dpr = Number(v);
    },
    '--font-size': (v) => {
      opt.fontSize = Number(v);
    },
    '--line-height': (v) => {
      opt.lineHeight = v;
    },
    '--writing-mode': (v) => {
      opt.writingMode = v;
    },
    '--theme': (v) => {
      opt.theme = v;
    },
    '--ui-scale': (v) => {
      opt.uiScale = Number(v);
    },
  };
}

/**
 * 按 setter 表解析命令行；未知参数、缺参数抛错。非 -- 开头的参数作为输入路径。
 * @param {string[]} argv
 * @param {{ inputs: string[] }} opt
 * @param {Record<string, (v: string) => void>} setters
 * @returns {void}
 */
export function parseCli(argv, opt, setters) {
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (Object.hasOwn(setters, a)) {
      if (i + 1 >= argv.length) throw new Error(`${a} 缺参数`);
      setters[a](argv[++i]);
    } else if (a.startsWith('--')) {
      throw new Error(`未知参数 ${a}`);
    } else {
      opt.inputs.push(resolve(a));
    }
  }
}

/**
 * 校验矩阵维度（视口、DPR 与注入维度），非法时抛错；没有输入时默认跑冒烟语料。
 * @param {MatrixCliOptions} opt
 * @returns {void}
 */
export function validateMatrixCli(opt) {
  if (!/^\d+x\d+$/.test(opt.viewport)) throw new Error('--viewport 形如 360x640');
  const [vw, vh] = opt.viewport.split('x').map(Number);
  if (vw <= 0 || vh <= 0) throw new Error('--viewport 宽高必须是正整数');
  if (!Number.isFinite(opt.dpr) || opt.dpr <= 0) throw new Error('--dpr 必须是有限正数');
  // 字号、行高、横竖排、主题、UI 缩放：与注入共用一份校验。
  validateMatrixOptions(opt);
  if (opt.inputs.length === 0) opt.inputs.push(join(corpusRoot, 'smoke'));
}

/**
 * 视口宽高与 variant id。
 * @param {MatrixCliOptions} opt
 * @returns {{ vw: number, vh: number, variant: string }}
 */
export function matrixVariant(opt) {
  const [vw, vh] = opt.viewport.split('x').map(Number);
  return { vw, vh, variant: formatVariantId({ ...opt, vw, vh }) };
}

/** @param {string[]} inputs @returns {string[]} */
export function collectCases(inputs) {
  /** @type {string[]} */
  const out = [];
  /** @param {string} p */
  const walk = (p) => {
    if (!existsSync(p)) throw new Error(`找不到输入路径：${p}`);
    if (statSync(p).isDirectory()) {
      for (const name of readdirSync(p).sort()) walk(join(p, name));
    } else if (p.endsWith('.html')) {
      out.push(p);
    }
  };
  inputs.forEach(walk);
  return out;
}

/**
 * 为用例生成安全的相对 case_id（位于 corpusRoot 之外的外部用例收进 external/，防止写出越界）。
 * 语料内用例取相对 corpus/ 的路径；外部用例取「文件名 + 文件内容 sha256 前 8 位」，
 * 只依赖文件内容，不依赖绝对路径，跨机器、跨检出位置稳定。
 * @param {string} file
 * @param {string} [root] 语料根目录（默认 conformance/corpus）
 * @returns {string}
 */
export function resolveCaseId(file, root = corpusRoot) {
  const rel = relative(root, file);
  const insideCorpus = rel !== '' && !rel.startsWith('..') && !isAbsolute(rel);
  if (insideCorpus) {
    return rel.split(sep).join('/');
  }
  const hash = createHash('sha256').update(readFileSync(file)).digest('hex').slice(0, 8);
  const stem = basename(file, '.html').replace(/[^A-Za-z0-9._-]/g, '_') || 'case';
  return `external/${stem}-${hash}.html`;
}

/**
 * 按选项解析 case_id：显式给了 --case-root 时，用例必须位于其下（否则判失败，由调用方记为该用例失败）；
 * 未给时沿用 resolveCaseId 的默认规则（语料外用例收进 external/）。
 * @param {string} file
 * @param {{ caseRoot: string, caseRootExplicit: boolean }} opt
 * @returns {string}
 */
export function caseIdFor(file, opt) {
  if (!opt.caseRootExplicit) return resolveCaseId(file, opt.caseRoot);
  const rel = relative(opt.caseRoot, file);
  if (rel === '' || rel.startsWith('..') || isAbsolute(rel)) {
    throw new Error('用例不在 --case-root 之下');
  }
  return rel.split(sep).join('/');
}

// 在页面里执行：遍历 DOM，导出 fl-tree/1 的 BoxNode（JSON 字符串）。规则须与 crates/fl_tree 的文档一致。
// 锁定 'und' 根区域设置，确保 UAX #29 字素簇切分不受宿主机系统语言影响。
// 矩阵注入的层顺序标记 <style>（见 matrix_inject.mjs）不属于用例：跳过且不计入元素下标。
export const EXTRACT_JS = String.raw`(() => {
  const INJECTED_ATTR = ${JSON.stringify(LAYER_ORDER_ATTR)};
  const SKIP_TEXT = new Set(['head', 'script', 'style', 'title', 'template', 'noscript']);
  const seg = new Intl.Segmenter('und', { granularity: 'grapheme' });
  const rect = (b) => ({ x: b.x, y: b.y, width: b.width, height: b.height });
  const walk = (el, path, skipText) => {
    const tag = el.tagName.toLowerCase();
    const skip = skipText || SKIP_TEXT.has(tag);
    const node = { path, tag, rect: rect(el.getBoundingClientRect()), texts: [], children: [] };
    let elementIndex = 0;
    el.childNodes.forEach((c, nodeIndex) => {
      if (c.nodeType === Node.TEXT_NODE) {
        if (skip || c.data.length === 0) return;
        const clusters = [];
        for (const s of seg.segment(c.data)) {
          const range = document.createRange();
          range.setStart(c, s.index);
          range.setEnd(c, s.index + s.segment.length);
          clusters.push({ offset: s.index, text: s.segment, rects: [...range.getClientRects()].map(rect) });
        }
        node.texts.push({ node_index: nodeIndex, clusters });
      } else if (c.nodeType === Node.ELEMENT_NODE) {
        if (c.hasAttribute(INJECTED_ATTR)) return;
        node.children.push(walk(c, path === '' ? String(elementIndex) : path + '/' + elementIndex, skip));
        elementIndex++;
      }
    });
    if (node.texts.length === 0) delete node.texts;
    if (node.children.length === 0) delete node.children;
    return node;
  };
  return JSON.stringify(walk(document.documentElement, '', false));
})()`;

/** 在页面里执行：等 document.fonts.ready，返回加载失败的字体族名。 */
export const FONT_ERRORS_JS = `document.fonts.ready.then(() => [...document.fonts].filter((f) => f.status === 'error').map((f) => f.family))`;

/**
 * 被拦截的外网请求非空即抛错。
 * @param {readonly string[]} blockedUrls
 * @param {string} stage 检查时机，写进错误信息
 * @returns {void}
 */
export function assertNoBlockedRequests(blockedUrls, stage) {
  if (blockedUrls.length > 0) {
    throw new Error(`禁止外网请求（${stage}）：[${[...new Set(blockedUrls)].join(', ')}]`);
  }
}

/**
 * 组装 fl-tree/1 转储。
 * @param {{ engine: string, caseId: string, variant: string, vw: number, vh: number, dpr: number }} meta
 * @param {unknown} root EXTRACT_JS 的结果（已 JSON.parse）
 * @returns {object}
 */
export function buildDump(meta, root) {
  return {
    schema: SCHEMA,
    meta: {
      engine: meta.engine,
      case_id: meta.caseId,
      variant: meta.variant,
      viewport: { width: meta.vw, height: meta.vh },
      device_pixel_ratio: meta.dpr,
    },
    root,
  };
}

/**
 * 输出路径（不含扩展名）：<out>/<case_id 去掉 .html>/<variant>，越界即抛错。
 * @param {string} outDir
 * @param {string} caseId
 * @param {string} variant
 * @returns {string}
 */
export function outputBase(outDir, caseId, variant) {
  const outBase = resolve(outDir, caseId.replace(/\.html$/, ''), variant);
  const relOut = relative(outDir, outBase);
  if (relOut === '' || relOut.startsWith('..') || isAbsolute(relOut)) {
    throw new Error(`输出路径越界：${outBase}`);
  }
  return outBase;
}

/**
 * 写出 L1 JSON 与 L2 PNG，返回不含扩展名的输出路径。
 * @param {string} outDir
 * @param {object & { meta: { case_id: string, variant: string } }} dump
 * @param {Buffer} png
 * @returns {string}
 */
export function writeReference(outDir, dump, png) {
  const outBase = outputBase(outDir, dump.meta.case_id, dump.meta.variant);
  mkdirSync(dirname(outBase), { recursive: true });
  writeFileSync(`${outBase}.json`, JSON.stringify(dump, null, 2) + '\n');
  writeFileSync(`${outBase}.png`, png);
  return outBase;
}

/**
 * 模块是否作为入口脚本运行（被测试 import 时只导出函数、不跑 main）。
 * 两边都取 realpath，Windows 上再忽略大小写，避免盘符 / 符号链接差异导致 main 被静默跳过。
 * @param {string} metaUrl 调用方的 import.meta.url
 * @returns {boolean}
 */
export function isEntryPoint(metaUrl) {
  if (!process.argv[1]) return false;
  /** @param {string} p @returns {string} */
  const norm = (p) => {
    const real = realpathSync(p);
    return process.platform === 'win32' ? real.toLowerCase() : real;
  };
  return norm(resolve(process.argv[1])) === norm(fileURLToPath(metaUrl));
}

// 构建工具从 Rust 安装目录解析，避免在当前工作目录或 PATH 中执行同名程序。
// 参考端与引擎对照脚本凡是要调起 cargo 的都经过这里，不按命令名交给 spawn 去找。
/** @param {NodeJS.ProcessEnv} env @returns {string} */
export function resolveCargo(env) {
  if (env.CARGO) {
    if (!isAbsolute(env.CARGO)) throw new Error('CARGO 必须是绝对路径');
    return env.CARGO;
  }
  const home = env.CARGO_HOME || join(homedir(), '.cargo');
  if (!isAbsolute(home)) throw new Error('CARGO_HOME 必须是绝对路径');
  const win = process.platform === 'win32';
  const candidates = [join(home, 'bin', win ? 'cargo.exe' : 'cargo')];
  if (!win) candidates.push('/usr/local/bin/cargo', '/usr/bin/cargo', '/opt/homebrew/bin/cargo');
  const cargo = candidates.find((path) => existsSync(path) && statSync(path).isFile());
  if (!cargo) throw new Error('找不到 Cargo，请把 CARGO 设为 cargo 可执行文件的绝对路径');
  return cargo;
}
