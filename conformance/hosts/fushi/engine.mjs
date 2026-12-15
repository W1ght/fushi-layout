// Fushi 宿主对照 · 参考端与引擎：
// 1. 对每个宿主的快照目录跑参考端 extract.mjs（同一视口 / DPR / 字号 / 行高矩阵），得参考 L1；
// 2. 快照保真：参考 L1（快照渲染）与 snapshot 步骤记下的原宿主页面 L1 逐项比对，必须 0 差异；
// 3. 引擎基线：fl-engine 渲染快照（--matrix-injection layer，与 main 提取器一致；断字数据取参考端
//    Chromium 自带的 hyphen-data），fl-conformance diff 比对参考 L1。
// 结果写 <work>/results.local.json（本机文件，含 case 编号；对外报告由 report.mjs 脱敏汇总）。

import { painterFeatures } from '../../../crates/fl_engine/scripts/painter.mjs';
import { resolveGlyphMetrics } from '../../../crates/fl_engine/scripts/glyph_metrics.mjs';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

import { Cdp, launch, resolveCaseId } from '../../reference/extract.mjs';
import { contentDiff, contentRoots, findCause } from './classify.mjs';
import { resolveExecutable } from '../../reference/proc.mjs';
import { validateGroups } from './offline.mjs';
import { HOSTS, MATRIX, isOfflineSnapshot, loadJobs, variantOf } from './snapshot.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');

/**
 * @typedef {{ kind: string, path?: string, index?: number, node_index?: number, field?: string }} SlimMismatch
 * @typedef {{
 *   id: string, host: string, format: string,
 *   snapshot: boolean, reference: boolean, referenceError?: string, referenceFallbackFonts?: string[],
 *   fidelity: 'exact' | 'table-rowgroup' | 'mismatch' | null, fidelityKinds: Record<string, number>,
 *   nestedAnchorSplit?: boolean,
 *   engineExit: number | null, engineError?: string,
 *   pixels?: { painter: string, pass: boolean, failedPixels: number | null },
 *   pass: boolean | null, mismatchCount: number, mismatches: SlimMismatch[],
 *   cause?: import('./classify.mjs').Cause | null, content?: import('./classify.mjs').ContentDiff
 * }} CaseResult
 */

/**
 * 只保留结构字段（kind / path / 下标），丢掉两端取值（文本、矩形）。
 * @param {any} m
 * @returns {SlimMismatch}
 */
export function slimMismatch(m) {
  /** @type {SlimMismatch} */
  const out = { kind: String(m.kind) };
  if (typeof m.path === 'string') out.path = m.path;
  if (typeof m.index === 'number') out.index = m.index;
  if (typeof m.node_index === 'number') out.node_index = m.node_index;
  if (m.kind === 'meta' && typeof m.field === 'string') out.field = m.field;
  return out;
}

/**
 * 异步跑一个命令，带超时。
 * @param {string} cmd
 * @param {string[]} args
 * @param {number} timeoutMs
 * @returns {Promise<{ code: number | null, stdout: string, stderr: string, timedOut: boolean }>}
 */
function run(cmd, args, timeoutMs) {
  return new Promise((ok) => {
    const p = spawn(cmd, args, { stdio: ['ignore', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    let timedOut = false;
    p.stdout.on('data', (d) => (stdout += d));
    p.stderr.on('data', (d) => (stderr += d));
    const t = setTimeout(() => {
      timedOut = true;
      p.kill();
    }, timeoutMs);
    p.on('close', (code) => {
      clearTimeout(t);
      ok({ code, stdout, stderr, timedOut });
    });
  });
}

/**
 * 并发池。
 * @template T
 * @param {T[]} items
 * @param {number} n
 * @param {(item: T) => Promise<void>} fn
 * @returns {Promise<void>}
 */
async function pool(items, n, fn) {
  let next = 0;
  await Promise.all(
    Array.from({ length: Math.min(n, items.length) }, async () => {
      while (next < items.length) await fn(items[next++]);
    }),
  );
}

/**
 * 找某个快照的参考答案：按快照当前内容算出 extract.mjs 会给的 case_id（external/<名>-<内容哈希>.html），
 * 只认这一份。快照重新生成后旧哈希目录里的答案不会被误用。
 * @param {string} refDir
 * @param {string} snap 快照文件
 * @param {string} variant
 * @returns {string | null}
 */
function findReference(refDir, snap, variant) {
  const caseId = resolveCaseId(snap);
  const f = join(refDir, caseId.replace(/\.html$/, ''), `${variant}.json`);
  return existsSync(f) ? f : null;
}

/** 「只差无 tbody 表格行组」允许的最大几何差（px）：折叠边框下行组边界差半个到一个边框宽。 */
export const ROWGROUP_MAX_DELTA = 1;

/** @typedef {{tag: string, children?: AnchorNode[]}} AnchorNode */

/** 以元素前序编号对齐两棵树。SVG / MathML 内的 a 不作 HTML 链接判断。
 * @param {AnchorNode} root
 */
function anchorRows(root) {
  /** @type {Array<{tag: string, parent: number, previous: number, outer: number}>} */
  const rows = [];
  function visit(/** @type {AnchorNode} */ node, parent = -1, previous = -1, outer = -1, foreign = false) {
    const index = rows.length;
    const { tag } = node;
    const skip = foreign || tag === 'svg' || tag === 'math';
    const anchor = !skip && tag === 'a';
    rows.push({ tag, parent, previous, outer: anchor ? outer : -1 });
    let prev = -1;
    for (const child of node.children ?? []) {
      prev = visit(child, index, prev, anchor ? index : outer, skip);
    }
    return index;
  }
  visit(root);
  return rows;
}

/**
 * 仅识别元素顺序和标签不变、且所有父节点变化都是内层链接移到外层链接之后的情形。
 * 只作诊断，不推断几何差异的原因，也不放宽快照保真判定。
 * @param {AnchorNode} live
 * @param {AnchorNode} snapshot
 */
export function hasNestedAnchorSplit(live, snapshot) {
  const before = anchorRows(live);
  const after = anchorRows(snapshot);
  if (before.length !== after.length) return false;
  let found = false;
  for (const [i, { tag, parent, outer }] of before.entries()) {
    const next = after[i];
    if (tag !== next.tag) return false;
    if (parent === next.parent) continue;
    if (outer < 0 || next.previous !== outer || next.parent !== before[outer].parent) return false;
    found = true;
  }
  return found;
}

/**
 * 保真差异是否全部是「脚本造出的无 tbody 行组 → 快照显式 tbody」带来的边框级几何差：
 * 只允许 box_rect / fragment_rect / cluster_rect；只落在补出的 tbody 那一层，即原来在补出的 tbody 里、摘掉 tbody
 * 后上提到表格下的行及其后代（hoisted，见 unwrapPaths），表格自身、同表里原有的 thead / tbody / 行
 * 与表格外都不算；且每个坐标与尺寸的差都不超过 maxDelta。结构差异或幅度更大的一律算失真。
 * @param {Array<{ kind: string, path?: string, reference?: any, actual?: any }>} mismatches 比对树（已摘 tbody）上的差异
 * @param {string[]} hoisted 被上提的行在比对树里的路径
 * @param {number} [maxDelta]
 * @returns {boolean}
 */
export function isRowGroupOnly(mismatches, hoisted, maxDelta = ROWGROUP_MAX_DELTA) {
  if (mismatches.length === 0 || hoisted.length === 0) return false;
  const inRowGroup = (/** @type {string} */ p) => hoisted.some((h) => p === h || p.startsWith(`${h}/`));
  const rectOk = (/** @type {any} */ r, /** @type {any} */ a) =>
    r && a && ['x', 'y', 'width', 'height'].every((k) => Math.abs(Number(r[k]) - Number(a[k])) <= maxDelta);
  return mismatches.every((m) => {
    if (typeof m.path !== 'string' || !inRowGroup(m.path)) return false;
    if (m.kind === 'box_rect' || m.kind === 'fragment_rect') return rectOk(m.reference, m.actual);
    if (m.kind === 'cluster_rect') {
      const r = /** @type {any[]} */ (m.reference ?? []);
      const a = /** @type {any[]} */ (m.actual ?? []);
      return r.length === a.length && r.length > 0 && r.every((x, i) => rectOk(x, a[i]));
    }
    return false;
  });
}

/**
 * engine 步骤：用本仓库的 fl_engine / fl_conformance。
 * @param {{ work: string, only: string[], chrome: string, concurrency: number, pixels?: boolean, painter?: string, offline?: boolean, glyphMetrics?: string | null }} opt
 * @returns {Promise<number>} 工具级失败数（参考端进程崩溃、diff 出错）；引擎渲染失败属于基线结果，不计入
 */
export async function runEngine(opt) {
  if (!opt.chrome || !existsSync(opt.chrome)) throw new Error('engine 需要 --chrome（参考端）');
  const exe = process.platform === 'win32' ? '.exe' : '';
  const b = spawnSync(resolveExecutable('cargo'), ['build', '--locked', '--release', '-q', '-p', 'fl_engine', '-p', 'fl_conformance', ...painterFeatures(opt.painter)], {
    cwd: repo,
    stdio: 'inherit',
  });
  if (b.status !== 0) throw new Error('cargo build 失败');
  const target = resolve(repo, process.env.CARGO_TARGET_DIR || 'target');
  const engine = join(target, 'release', `fl-engine${exe}`);
  const differ = join(target, 'release', `fl-conformance${exe}`);
  const hyphenData = join(dirname(opt.chrome), 'hyphen-data');
  // 参考端由本机 Chrome 在本步骤内提取，引擎按本机平台的字体后端对齐（见 glyph_metrics.mjs）。
  const glyphMetrics = resolveGlyphMetrics({ explicit: opt.glyphMetrics, env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });
  const { jobs } = loadJobs(opt);
  /** @type {CaseResult[]} */
  const results = [];
  let refCrashes = 0;

  for (const hostKey of /** @type {(keyof typeof HOSTS)[]} */ (Object.keys(HOSTS))) {
    const hostJobs = jobs.filter((j) => j.hostKey === hostKey);
    if (hostJobs.length === 0) continue;
    const viewport = HOSTS[hostKey].viewport;
    const variant = variantOf(viewport);
    const snapDir = join(opt.work, 'snapshots', hostKey);
    const refDir = join(opt.work, 'ref', hostKey);
    const files = hostJobs.map((j) => join(snapDir, `${j.id}.html`)).filter((f) => existsSync(f));
    if (opt.offline && files.some((file) => !isOfflineSnapshot(readFileSync(file, 'utf8')))) {
      throw new Error('离线对照拒绝不含严格离线策略的快照，请用 --offline 重新执行 snapshot');
    }
    // 每轮清空参考答案目录：快照内容变了 case_id（内容哈希）也变，旧答案留着只会混淆。
    rmSync(refDir, { recursive: true, force: true });
    // 参考端：分批调 extract.mjs（命令行长度有限）。失败的用例照常落盘其余结果，逐条记失败原因。
    /** @type {Record<string, string>} */
    const refErrors = {};
    /** @type {Record<string, string[]>} */
    const refFallback = {};
    // 结构清单逐页校验，不能把一页的路径应用于其它页面。
    const replay = new Map();
    if (opt.offline) {
      for (const j of hostJobs) {
        const info = JSON.parse(readFileSync(join(opt.work, 'features', hostKey, j.id + '.json'), 'utf8'));
        const paths = info.stable?.parserFixes;
        if (!paths?.length) continue;
        if (!info.stable.offline || !Array.isArray(paths) || paths.some((p) => typeof p !== 'string' || p.includes(','))) {
          throw new Error('宿主行组清单格式无效');
        }
        const groups = validateGroups(paths.join(',')).join(',');
        replay.set(join(snapDir, j.id + '.html'), groups);
      }
    }
    for (let i = 0; i < files.length;) {
      const groups = replay.get(files[i]);
      const batch = [files[i++]];
      // 带行组的快照单独提取；其余快照每批最多 100 个。
      if (!groups) {
        while (batch.length < 100 && i < files.length && !replay.has(files[i])) batch.push(files[i++]);
      }
      const r = spawnSync(
        process.execPath,
        [
          join(repo, 'conformance', 'reference', 'extract.mjs'),
          '--chrome', opt.chrome, '--out', refDir, '--viewport', viewport, '--dpr', String(MATRIX.dpr),
          '--font-size', String(MATRIX.fontSize), '--line-height', MATRIX.lineHeight,
          '--writing-mode', MATRIX.writingMode, '--theme', MATRIX.theme, '--ui-scale', String(MATRIX.uiScale),
          '--concurrency', String(opt.concurrency), '--timeout', '60000',
          ...(groups ? ['--host-row-groups', groups] : []),
          ...batch,
        ],
        { encoding: 'utf8', maxBuffer: 64 << 20 },
      );
      // 退出码 1 是「有用例失败」（逐条记在 refErrors）；其他退出码是参考端本身出错。
      if (r.status !== 0 && r.status !== 1) {
        refCrashes++;
        console.error(`[engine] ${hostKey} 参考端异常退出（${r.status}）：${(r.error?.message ?? r.stderr).slice(-400)}`);
      }
      for (const line of r.stderr.split('\n')) {
        const m = /^✗ external\/(.+?)-[0-9a-f]{8}\.html：(.*)$/.exec(line.trim());
        if (m) {
          refErrors[m[1]] = classifyReferenceError(m[2]);
          refFallback[m[1]] = fallbackFontsOf(m[2]);
        }
      }
      console.log(`[engine] ${hostKey} 参考端 ${i}/${files.length}`);
    }

    await pool(hostJobs, Math.max(1, availableParallelism() - 1), async (j) => {
      /** @type {CaseResult} */
      const res = {
        id: j.id, host: hostKey, format: j.format, snapshot: false, reference: false,
        fidelity: null, fidelityKinds: {}, engineExit: null, pass: null, mismatchCount: 0, mismatches: [],
      };
      results.push(res);
      const snap = join(snapDir, `${j.id}.html`);
      if (!existsSync(snap)) throw new Error('缺少对应快照，请先完成 snapshot');
      res.snapshot = true;
      const ref = findReference(refDir, snap, variant);
      if (!ref) {
        res.referenceError = refErrors[j.id] ?? 'missing';
        if (refFallback[j.id]?.length) res.referenceFallbackFonts = refFallback[j.id];
        return;
      }
      res.reference = true;
      // 快照保真：参考端（快照）vs 原宿主页面。
      const live = join(opt.work, 'live', hostKey, `${j.id}.json`);
      const featuresFile = join(opt.work, 'features', hostKey, `${j.id}.json`);
      const stable = existsSync(featuresFile) ? JSON.parse(readFileSync(featuresFile, 'utf8')).stable : null;
      if (!existsSync(live) || !stable) throw new Error('缺少活页对照或快照特征，请重跑 snapshot');
      // 快照里解析器补出的 <tbody> 在 Fushi 真实 DOM 里没有，摘掉（子节点上提）后再比。
      const rowGroups = replay.get(snap);
      const fixes = rowGroups ? [] : stable.parserFixes ?? [];
      let refForFidelity = ref;
      /** @type {string[]} */
      const hoisted = [];
      if (fixes.length > 0) {
        const dump = JSON.parse(readFileSync(ref, 'utf8'));
        dump.root = unwrapPaths(dump.root, new Set(fixes), hoisted);
        refForFidelity = join(opt.work, 'ref-unwrapped', hostKey, `${j.id}.json`);
        mkdirSync(dirname(refForFidelity), { recursive: true });
        writeFileSync(refForFidelity, JSON.stringify(dump));
      }
      const f = await run(differ, ['diff', refForFidelity, live], 120000);
      if (f.code !== 0 && f.code !== 1) throw new Error('无法验证宿主快照保真');
      res.fidelity = f.code === 0 ? 'exact' : 'mismatch';
      if (f.code === 1) {
        const ms = JSON.parse(f.stdout);
        for (const m of ms) res.fidelityKinds[m.kind] = (res.fidelityKinds[m.kind] ?? 0) + 1;
        // 脚本直接挂在 <table> 下的 <tr>（匿名行组）HTML 语法表达不了，快照只能写成显式 <tbody>；
        // Blink 在折叠边框下给两者的行 / 单元格几何差半个到一个边框。只有差异全是这种边框级
        // 几何差（见 isRowGroupOnly）时才单列为「已知不可还原」，其余算失真。
        if (isRowGroupOnly(ms, hoisted)) res.fidelity = 'table-rowgroup';
        else if (stable.nestedAnchors > 0) {
          res.nestedAnchorSplit = hasNestedAnchorSplit(
            JSON.parse(readFileSync(live, 'utf8')).root,
            JSON.parse(readFileSync(refForFidelity, 'utf8')).root,
          );
        }
      }
      const caseId = JSON.parse(readFileSync(ref, 'utf8')).meta.case_id;
      const act = join(opt.work, 'engine', hostKey, `${j.id}.json`);
      mkdirSync(dirname(act), { recursive: true });
      const args = [
        snap, '--case-id', caseId, '--viewport', viewport, '--dpr', String(MATRIX.dpr),
        '--font-size', String(MATRIX.fontSize), '--line-height', MATRIX.lineHeight,
        '--matrix-injection', 'layer', '--glyph-metrics', glyphMetrics, '--out', act,
      ];
      if (rowGroups) args.push('--host-row-groups', rowGroups);
      if (stable.restoredAnchors) args.push('--restore-nested-anchors', String(stable.restoredAnchors));
      if (existsSync(hyphenData)) args.push('--hyphen-data', hyphenData);
      // 像素守卫按目录和文件名校验用例 + 变体；使用同一参考文件的相对路径。
      const frame = join(opt.work, 'frames', hostKey, relative(refDir, ref).replace(/\.json$/, '.png'));
      if (opt.pixels && res.fidelity === 'exact') res.pixels = { painter: opt.painter ?? 'tiny-skia', pass: false, failedPixels: null };
      const e = await run(engine, args, 180000);
      res.engineExit = e.timedOut ? -1 : e.code;
      if (e.code !== 0) {
        res.engineError = e.timedOut ? 'timeout' : e.code === 2 ? classifyEngineError(e.stderr) : e.code === 101 ? 'panic' : 'crash';
        res.pass = false;
        return;
      }
      if (res.pixels) {
        // 绘制失败不能抹掉可用的 L1 结果。独立渲染到同一份 L1 输入旁的副本。
        const paint = await run(engine, [...args.map((arg) => arg === act ? frame + '.json' : arg), '--painter', opt.painter ?? 'tiny-skia', '--png-out', frame], 180000);
        if (paint.code === 0) {
          const check = await run(differ, ['pixel-diff', ref.replace(/\.json$/, '.png'), frame, '--layout', ref], 180000);
          if (check.code !== 0 && check.code !== 1) throw new Error('宿主 L2 比对工具出错');
          const pixels = JSON.parse(check.stdout);
          res.pixels = { painter: opt.painter ?? 'tiny-skia', pass: check.code === 0, failedPixels: pixels.failed_pixels };
        }
      }
      const d = await run(differ, ['diff', ref, act], 180000);
      if (d.code !== 0 && d.code !== 1) {
        res.engineError = 'diff-failed';
        res.pass = false;
        return;
      }
      const mismatches = JSON.parse(d.stdout);
      res.pass = mismatches.length === 0;
      res.mismatchCount = mismatches.length;
      res.mismatches = mismatches.slice(0, 400).map(slimMismatch);
      res.cause = findCause(mismatches);
      if (!res.pass && existsSync(featuresFile)) {
        const roots = contentRoots(JSON.parse(readFileSync(featuresFile, 'utf8')).features);
        if (roots.length > 0) {
          res.content = contentDiff(JSON.parse(readFileSync(ref, 'utf8')).root, JSON.parse(readFileSync(act, 'utf8')).root, roots);
        }
      }
    });
    console.log(`[engine] ${hostKey} 完成 ${hostJobs.length} 个`);
  }
  writeFileSync(join(opt.work, 'results.local.json'), JSON.stringify(results));
  const engineCommit = spawnSync(resolveExecutable('git'), ['-C', repo, 'rev-parse', 'HEAD'], { encoding: 'utf8' }).stdout.trim();
  writeFileSync(join(opt.work, 'engine-provenance.local.json'), JSON.stringify({ engineCommit, browser: await browserVersion(opt.chrome) }));
  const judged = results.filter((r) => (r.fidelity === 'exact' || r.fidelity === 'table-rowgroup') && r.pass !== null);
  console.log(`[engine] 引擎 L1 通过 ${judged.filter((r) => r.pass).length}/${judged.length}`);
  if (opt.pixels) {
    const measured = results.filter((r) => r.pixels);
    console.log('[engine] CPU L2 通过 ' + measured.filter((r) => r.pixels?.pass).length + '/' + measured.length);
  }
  assertReferencesFound(results);
  const toolFailures = results.filter((r) => r.engineError === 'diff-failed').length + refCrashes;
  return toolFailures;
}

/**
 * 实际使用的参考端浏览器版本（CDP Browser.getVersion 的 product，如 HeadlessChrome/148.0.7778.0）。
 * @param {string} chrome
 * @returns {Promise<string>}
 */
export async function browserVersion(chrome) {
  const { proc, transport, profile } = await launch(chrome, 30000);
  try {
    const cdp = await Cdp.connect(transport, 30000);
    const v = await cdp.send('Browser.getVersion');
    cdp.ws.close();
    return String(v.product ?? '?');
  } finally {
    proc.kill();
    await new Promise((ok) => (proc.exitCode !== null ? ok(undefined) : proc.once('exit', ok)));
    try {
      rmSync(profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁；临时目录留给系统清理。
    }
  }
}

/**
 * 守卫：有快照却既没参考答案、参考端也没报错（referenceError === 'missing'）的用例必须为 0。
 * 这通常是 variant id 或 case_id 口径和参考端对不上，静默记成 missing 会让整轮基线失真。
 * @param {Array<{ snapshot: boolean, reference: boolean, referenceError?: string }>} results
 * @returns {void}
 */
export function assertReferencesFound(results) {
  const withSnap = results.filter((r) => r.snapshot);
  const missing = withSnap.filter((r) => !r.reference && r.referenceError === 'missing').length;
  if (missing > 0) {
    throw new Error(
      `${missing}/${withSnap.length} 个快照找不到参考答案且参考端没有报错：多半是 variant / case_id 口径不一致，基线不可信`,
    );
  }
}

/**
 * 从 L1 树里摘掉给定路径的元素（子元素上提到原位置），并按 BoxNode.path 规则重编全部路径。
 * @param {any} root
 * @param {Set<string>} paths 原树里的元素路径
 * @param {string[]} [hoisted] 若给出，追加「被上提的元素」在新树里的路径（即原来补出的 tbody 里的行）
 * @returns {any}
 */
export function unwrapPaths(root, paths, hoisted) {
  /** @param {any} node @param {boolean} lifted @returns {Array<{ node: any, lifted: boolean }>} */
  const flatten = (node, lifted) =>
    paths.has(node.path) ? (node.children ?? []).flatMap((/** @type {any} */ c) => flatten(c, true)) : [{ node, lifted }];
  /** @param {any} node @param {string} path @returns {any} */
  const renumber = (node, path) => {
    const kids = (node.children ?? []).flatMap((/** @type {any} */ c) => flatten(c, false));
    const out = { ...node, path };
    delete out.children;
    if (kids.length > 0) {
      out.children = kids.map((k, i) => {
        const p = path === '' ? String(i) : `${path}/${i}`;
        if (k.lifted) hoisted?.push(p);
        return renumber(k.node, p);
      });
    }
    return out;
  };
  return renumber(root, root.path);
}

/**
 * 参考端失败原因归类（不保留原文：原文可能含字体族名以外的 URL / 路径）。
 * @param {string} msg
 * @returns {string}
 */
export function classifyReferenceError(msg) {
  if (msg.includes('字体不确定')) return 'font-fallback';
  if (msg.includes('禁止外网请求')) return 'external-request';
  if (msg.includes('超时')) return 'timeout';
  return 'other';
}

/**
 * 字体回退报错里的系统字体名（只是字体族名，用来推断缺的字符区块；不含条目内容）。
 * @param {string} msg
 * @returns {string[]}
 */
export function fallbackFontsOf(msg) {
  const m = /回退到系统字体 \[([^\]]*)\]/.exec(msg);
  return m ? m[1].split(',').map((x) => x.trim()).filter(Boolean) : [];
}

/**
 * 引擎失败原因归类（同上，不保留原文）。
 * @param {string} stderr
 * @returns {string}
 */
export function classifyEngineError(stderr) {
  if (/panicked/.test(stderr)) return 'panic';
  if (/读不到样式表 \S*data:/.test(stderr)) return 'stylesheet-data-url';
  if (/读不到样式表/.test(stderr)) return 'stylesheet-unreadable';
  if (/读不到字体文件 \S*data:/.test(stderr)) return 'font-data-url';
  if (/读不到字体文件/.test(stderr)) return 'font-file-missing';
  if (/不是合法 TrueType/.test(stderr)) return 'font-format';
  if (/stack overflow/i.test(stderr)) return 'stack-overflow';
  return 'error';
}
