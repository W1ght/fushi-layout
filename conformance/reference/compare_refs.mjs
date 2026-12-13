#!/usr/bin/env node
// Chromium vs WebKit 双参考端自动分歧检测（Issue #4）。
//
// 读取两份参考端转储目录与 conformance/divergences.toml：
// - 两端一致：通过；
// - 两端不一致且 divergences.toml 里有完整裁定（含 variant = "*" 通配）：沿用裁定；
// - 不一致且没有完整裁定：列出用例与首个差异摘要，并生成待填写的 [[divergence]] 模板；
// - 只有一端有转储：分别列为缺 WebKit / 缺 Chromium；
// - fl-conformance 自身出错（退出码 2、无法解析输出等）：列为工具错误，绝不当作分歧或已裁定。
//
// 「完整裁定」= 8 个字段（case / variant + chromium / webkit / spec / ruling / decided_by / date）齐全、
// 都不是 TODO 占位、ruling 属于 GOVERNANCE.md 的枚举（chromium / webkit / spec）。TOML 解析与校验
// 由 `fl-conformance divergences`（Rust toml crate，与覆盖守卫同一份校验）完成，这里不手写解析。
//
// 用法：
//   node conformance/reference/compare_refs.mjs [--chromium conformance/out/reference]
//        [--webkit conformance/out/reference-webkit] [--divergences conformance/divergences.toml]
//        [--fl-bin <fl-conformance 可执行文件>] [--json]
// 不给 --fl-bin 时先 `cargo build -p fl_conformance`，再用 target/debug/fl-conformance。
// 退出码：0 无未裁定分歧且两端齐全；1 有未裁定分歧或缺转储；2 用法错误或工具错误。
import { spawnSync } from 'node:child_process';
import { existsSync, readdirSync, statSync } from 'node:fs';
import { homedir } from 'node:os';
import { dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

import { isEntryPoint } from './common.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const conformanceDir = resolve(here, '..');
const repoRoot = resolve(conformanceDir, '..');

/** @typedef {{ case: string, variant: string, ruling: string, errors: string[] }} RulingStatus */
/** @typedef {{ caseId: string, variant: string }} DumpKey */
/** @typedef {DumpKey & { mismatchCount: number, firstKind: string, incomplete?: string[] }} Divergence */
/** @typedef {DumpKey & { detail: string }} ToolError */

/**
 * 查找 (caseId, variant) 的裁定条目（支持 variant = "*" 通配；精确匹配优先）。
 * @param {readonly RulingStatus[]} rulings
 * @param {string} caseId
 * @param {string} variant
 * @returns {RulingStatus | undefined}
 */
export function findRuling(rulings, caseId, variant) {
  const hits = rulings.filter((r) => r.case === caseId && (r.variant === '*' || r.variant === variant));
  return hits.find((r) => r.variant === variant && r.errors.length === 0) ?? hits.find((r) => r.errors.length === 0) ?? hits[0];
}

/**
 * 为尚未裁定的分歧生成 divergences.toml 模板。所有待填项都是 TODO：原样贴进去不算已裁定，
 * 覆盖守卫与本工具都会拒绝。
 * @param {Divergence} item
 * @param {string} dateStr
 * @returns {string}
 */
export function formatDivergenceTemplate(item, dateStr) {
  const q = (/** @type {string} */ s) => JSON.stringify(s);
  return [
    '[[divergence]]',
    `case       = ${q(item.caseId)}`,
    `variant    = ${q(item.variant)}`,
    `chromium   = ${q(`TODO：记录 Chromium 表现（${item.mismatchCount} 处差异，首项 ${item.firstKind}）`)}`,
    'webkit     = "TODO：记录 WebKit 表现"',
    'spec       = "TODO：规范依据 URL，没有写 none"',
    'ruling     = "TODO"  # chromium | webkit | spec',
    'decided_by = "TODO"',
    `date       = ${q(dateStr)}`,
  ].join('\n');
}

/** @param {string} dir @returns {string[]} */
function collectJsonRelPaths(dir) {
  if (!existsSync(dir)) return [];
  /** @type {string[]} */
  const out = [];
  /** @param {string} p */
  const walk = (p) => {
    if (statSync(p).isDirectory()) {
      for (const name of readdirSync(p).sort()) walk(join(p, name));
    } else if (p.endsWith('.json')) {
      out.push(relative(dir, p).split(sep).join('/'));
    }
  };
  walk(dir);
  return out;
}

/** @param {string} rel @returns {DumpKey} */
function keyOf(rel) {
  const parts = rel.split('/');
  const variant = (parts.pop() ?? '').replace(/\.json$/, '');
  return { caseId: `${parts.join('/')}.html`, variant };
}

// 构建工具从 Rust 安装目录解析，避免在当前工作目录或 PATH 中执行同名程序。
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
  if (!cargo) throw new Error('找不到 Cargo，请设置 CARGO 绝对路径或传入 --fl-bin');
  return cargo;
}

/**
 * 找到（必要时构建）fl-conformance 可执行文件。
 * @param {string | undefined} flBin
 * @returns {string}
 */
export function resolveFlBin(flBin) {
  if (flBin) return flBin;
  const build = spawnSync(resolveCargo(process.env), ['build', '-q', '-p', 'fl_conformance'], { cwd: repoRoot, encoding: 'utf8' });
  if (build.status !== 0) {
    throw new Error(`构建 fl-conformance 失败（退出码 ${build.status}）：${build.stderr ?? build.error?.message ?? ''}`);
  }
  const targetDir = process.env.CARGO_TARGET_DIR ? resolve(repoRoot, process.env.CARGO_TARGET_DIR) : join(repoRoot, 'target');
  return join(targetDir, 'debug', process.platform === 'win32' ? 'fl-conformance.exe' : 'fl-conformance');
}

/**
 * 运行 fl-conformance。
 * @param {string} bin
 * @param {string[]} args
 * @returns {{ status: number | null, stdout: string, stderr: string }}
 */
function runFl(bin, args) {
  const r = spawnSync(bin, args, { cwd: repoRoot, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 });
  return { status: r.status, stdout: r.stdout ?? '', stderr: (r.stderr ?? '') + (r.error ? String(r.error) : '') };
}

/**
 * 用 `fl-conformance divergences` 解析并校验裁定表。工具错误（退出码 2 等）直接抛出。
 * @param {string} bin
 * @param {string} path
 * @returns {RulingStatus[]}
 */
export function loadRulings(bin, path) {
  if (!existsSync(path)) return [];
  const r = runFl(bin, ['divergences', path]);
  if (r.status !== 0 && r.status !== 1) {
    throw new Error(`fl-conformance divergences 出错（退出码 ${r.status}）：${r.stderr.trim()}`);
  }
  try {
    return JSON.parse(r.stdout);
  } catch (e) {
    throw new Error(`fl-conformance divergences 输出无法解析：${e instanceof Error ? e.message : String(e)}`);
  }
}

/**
 * 比对两个参考端目录并返回结构化报告。裁定表本身读不了时抛错（工具错误）。
 * @param {{ chromiumDir: string, webkitDir: string, divergencesPath: string, flBin?: string }} cfg
 */
export function compareReferenceDirs(cfg) {
  const bin = resolveFlBin(cfg.flBin);
  const rulings = loadRulings(bin, cfg.divergencesPath);
  const chromium = new Set(collectJsonRelPaths(cfg.chromiumDir));
  const webkit = new Set(collectJsonRelPaths(cfg.webkitDir));
  const all = [...new Set([...chromium, ...webkit])].sort((a, b) => a.localeCompare(b, 'en'));

  /** @type {DumpKey[]} */
  const identical = [];
  /** @type {Array<Divergence & { ruling: string }>} */
  const ruled = [];
  /** @type {Divergence[]} */
  const unruled = [];
  /** @type {DumpKey[]} */
  const missingWebkit = [];
  /** @type {DumpKey[]} */
  const missingChromium = [];
  /** @type {ToolError[]} */
  const toolErrors = [];

  for (const rel of all) {
    const key = keyOf(rel);
    if (!webkit.has(rel)) {
      missingWebkit.push(key);
      continue;
    }
    if (!chromium.has(rel)) {
      missingChromium.push(key);
      continue;
    }
    const res = runFl(bin, ['diff', join(cfg.chromiumDir, rel), join(cfg.webkitDir, rel)]);
    if (res.status === 0) {
      identical.push(key);
      continue;
    }
    if (res.status !== 1) {
      toolErrors.push({ ...key, detail: `fl-conformance diff 退出码 ${res.status}：${res.stderr.trim()}` });
      continue;
    }
    /** @type {Array<{ kind?: string }>} */
    let mismatches;
    try {
      mismatches = JSON.parse(res.stdout);
      if (!Array.isArray(mismatches) || mismatches.length === 0) throw new Error('退出码 1 却没有差异项');
    } catch (e) {
      toolErrors.push({ ...key, detail: `fl-conformance diff 输出无法解析：${e instanceof Error ? e.message : String(e)}` });
      continue;
    }
    const item = { ...key, mismatchCount: mismatches.length, firstKind: mismatches[0]?.kind ?? 'unknown' };
    const hit = findRuling(rulings, key.caseId, key.variant);
    if (hit && hit.errors.length === 0) ruled.push({ ...item, ruling: hit.ruling });
    else unruled.push(hit ? { ...item, incomplete: hit.errors } : item);
  }

  return {
    total: all.length,
    identical,
    ruled,
    unruled,
    missingWebkit,
    missingChromium,
    toolErrors,
    incompleteRulings: rulings.filter((r) => r.errors.length > 0),
  };
}

/** @param {ReturnType<typeof compareReferenceDirs>} report @returns {0 | 1 | 2} */
export function exitCodeOf(report) {
  if (report.toolErrors.length > 0) return 2;
  if (report.unruled.length > 0 || report.missingWebkit.length > 0 || report.missingChromium.length > 0) return 1;
  return 0;
}

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
}

/**
 * @param {string[]} argv
 * @returns {{ chromiumDir: string, webkitDir: string, divergencesPath: string, flBin: string, json: boolean }}
 */
function parseArgs(argv) {
  const opt = {
    chromiumDir: join(conformanceDir, 'out', 'reference'),
    webkitDir: join(conformanceDir, 'out', 'reference-webkit'),
    divergencesPath: join(conformanceDir, 'divergences.toml'),
    flBin: '',
    json: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) usage(`${a} 缺参数`);
      return argv[++i];
    };
    if (a === '--chromium') opt.chromiumDir = resolve(next());
    else if (a === '--webkit') opt.webkitDir = resolve(next());
    else if (a === '--divergences') opt.divergencesPath = resolve(next());
    else if (a === '--fl-bin') opt.flBin = resolve(next());
    else if (a === '--json') opt.json = true;
    else usage(`未知参数：${a}`);
  }
  return opt;
}

/** @param {ReturnType<typeof compareReferenceDirs>} report @returns {void} */
function printReport(report) {
  console.log(
    `双参考端比对：共 ${report.total} 项，一致 ${report.identical.length}，已裁定分歧 ${report.ruled.length}，` +
      `未裁定分歧 ${report.unruled.length}，缺 WebKit ${report.missingWebkit.length}，缺 Chromium ${report.missingChromium.length}，` +
      `工具错误 ${report.toolErrors.length}`,
  );
  for (const r of report.incompleteRulings) {
    console.error(`裁定不完整，不会沿用：${r.case} @ ${r.variant}：${r.errors.join('；')}`);
  }
  if (report.unruled.length > 0) {
    const today = new Date().toISOString().slice(0, 10);
    console.error('\n以下分歧尚未在 conformance/divergences.toml 完整裁定；按 GOVERNANCE.md 填好全部 TODO 后再提交：\n');
    for (const item of report.unruled) console.error(formatDivergenceTemplate(item, today) + '\n');
  }
  for (const [label, list] of /** @type {const} */ ([
    ['缺 WebKit 对应转储', report.missingWebkit],
    ['缺 Chromium 对应转储', report.missingChromium],
  ])) {
    if (list.length === 0) continue;
    console.error(`${label}：`);
    for (const m of list) console.error(`  - ${m.caseId} @ ${m.variant}`);
  }
  for (const t of report.toolErrors) console.error(`工具错误：${t.caseId} @ ${t.variant}：${t.detail}`);
}

if (isEntryPoint(import.meta.url)) {
  const opt = parseArgs(process.argv.slice(2));
  let report;
  try {
    report = compareReferenceDirs(opt);
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exit(2);
  }
  if (opt.json) console.log(JSON.stringify(report, null, 2));
  else printReport(report);
  process.exit(exitCodeOf(report));
}
