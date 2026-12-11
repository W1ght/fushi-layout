// wpt.toml 的最小解析器（只用 Node 内置模块，不依赖外部 TOML 库）。
// 只取 [[cases]] 条目里的单行 `键 = 值`：字符串去引号，数组与布尔保留原文。
// 完整的结构校验在 crates/fl_conformance/tests/wpt_tests.rs。
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const wptDir = dirname(fileURLToPath(import.meta.url));
export const defaultManifest = join(wptDir, 'wpt.toml');

/** @param {string} raw @returns {string} */
function unquote(raw) {
  const m = raw.match(/^"((?:\\.|[^"\\])*)"/);
  if (!m) return raw;
  return m[1].replace(/\\"/g, '"').replace(/\\\\/g, '\\');
}

/** @param {string} line @returns {[string, string] | null} */
function parseKeyValue(line) {
  const eq = line.indexOf('=');
  if (eq === -1) return null;
  return [line.slice(0, eq).trim(), unquote(line.slice(eq + 1).trim())];
}

/**
 * 解析 [[cases]] 条目。
 * @param {string} tomlText
 * @returns {Record<string, string>[]}
 */
export function parseCases(tomlText) {
  /** @type {Record<string, string>[]} */
  const cases = [];
  /** @type {Record<string, string> | null} */
  let current = null;
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith('#')) continue;
    if (line.startsWith('[')) {
      current = line === '[[cases]]' ? {} : null;
      if (current) cases.push(current);
      continue;
    }
    const kv = current && parseKeyValue(line);
    if (kv) current[kv[0]] = kv[1];
  }
  return cases;
}

/**
 * 解析单行字符串数组原文（如 `["a", "b"]`）；缺省或空串返回空数组。
 * @param {string | undefined} raw
 * @returns {string[]}
 */
export function parseStringArray(raw) {
  if (raw === undefined || raw.trim() === '') return [];
  const body = raw.trim().match(/^\[(.*)\]$/);
  if (!body) throw new Error(`不是单行字符串数组：${raw}`);
  return [...body[1].matchAll(/"((?:\\.|[^"\\])*)"/g)].map((m) => m[1]);
}

/** @param {string} path @returns {Record<string, string>[]} */
export function loadCases(path = defaultManifest) {
  return parseCases(readFileSync(path, 'utf8'));
}

/** @param {string} tomlText @returns {string | undefined} [upstream].commit */
export function parseUpstreamCommit(tomlText) {
  let inUpstream = false;
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (line.startsWith('[')) inUpstream = line === '[upstream]';
    const kv = inUpstream ? parseKeyValue(line) : null;
    if (kv && kv[0] === 'commit') return kv[1];
  }
  return undefined;
}
