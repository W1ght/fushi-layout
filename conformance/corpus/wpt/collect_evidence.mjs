#!/usr/bin/env node
// WPT 双端证据采集。只读官方矩阵和用例；不采用已知失败豁免，也不改动裁定表。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';
import { resolveGlyphMetrics } from '../../../crates/fl_engine/scripts/glyph_metrics.mjs';
import { painterFeatures } from '../../../crates/fl_engine/scripts/painter.mjs';
import { formatVariantId } from '../../reference/matrix_inject.mjs';
import { defaultManifest, loadCases, parseStringArray, wptDir } from './wpt_manifest.mjs';

const repo = resolve(wptDir, '../../..');
const matrix = join(repo, 'conformance/matrix.toml');
const extractor = join(repo, 'conformance/reference/extract.mjs');
const suffix = process.platform === 'win32' ? '.exe' : '';
const release = resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release');

function requireValue(ok, message) {
  if (!ok) throw new Error(message);
}

function options(args) {
  const opt = { cases: [], painter: "tiny-skia", out: join(repo, 'target/wpt-evidence') };
  for (let i = 0; i < args.length; i += 2) {
    const key = args[i], value = args[i + 1];
    requireValue(value && !value.startsWith('--'), key + ' 缺少参数');
    if (key === '--case') opt.cases.push(value);
    else if (key === '--painter') { painterFeatures(value); opt.painter=value; }
    else if (key === '--chrome') opt.chrome = resolve(value);
    else if (key === '--out') opt.out = resolve(value);
    else throw new Error('未知参数 ' + key);
  }
  requireValue(opt.chrome && opt.cases.length, '需要 --chrome <路径> 和至少一个 --case <清单 id>');
  return opt;
}

export function selectCases(cases, ids) {
  requireValue(ids.length && new Set(ids).size === ids.length, '用例列表为空或重复');
  return ids.map(id => {
    const matches = cases.filter(c => c.id === id);
    requireValue(matches.length === 1, '用例不存在或不唯一 ' + id);
    const c = matches[0];
    requireValue(c.match_type === 'match', '只支持像素相等型 reftest ' + id);
    requireValue(c.test !== c.reference, '用例不能与自身比较');
    for (const path of [c.test, c.reference]) {
      requireValue(/^(?:[\w.-]+\/)*[\w.-]+\.html$/.test(path) &&
        !path.split('/').some(p => p === '..' || p === '.'), '非法用例路径 ' + path);
    }
    return c;
  });
}

export function matrixArgs(v) {
  const canonical = formatVariantId({
    vw: v.viewport_width, vh: v.viewport_height, dpr: v.device_pixel_ratio,
    fontSize: v.font_size_px, lineHeight: v.line_height, writingMode: v.writing_mode,
    theme: v.theme, uiScale: v.ui_scale,
  });
  requireValue(canonical === v.id && v.viewport === v.viewport_width + 'x' + v.viewport_height &&
    /^[\w.-]+$/.test(v.id), '矩阵编号不一致 ' + v.id);
  return ['--viewport', v.viewport, '--dpr', String(v.device_pixel_ratio), '--font-size',
    String(v.font_size_px), '--line-height', v.line_height, '--writing-mode', v.writing_mode,
    '--theme', v.theme, '--ui-scale', String(v.ui_scale)];
}

function run(command, args, diff = false) {
  const r = spawnSync(command, args, {
    cwd: repo, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, windowsHide: true,
  });
  if (r.error) throw r.error;
  requireValue(r.status === 0 || (diff && r.status === 1),
    command + ' ' + args.join(' ') + ' 运行失败 ' + r.status + '\n' + r.stderr);
  return r;
}

function json(path, data) {
  writeFileSync(path, JSON.stringify(data, null, 2) + '\n');
}

function sha256(path) {
  return createHash('sha256').update(readFileSync(path)).digest('hex');
}

// 仅解析 pixel.rs 输出的非交错 RGBA8 诊断图。判据仍来自 pixel-diff --exact，
// 通过官方报告核对品红像素计数，若输出约定发生变化即中止，不把缺图判成通过。
function predictor(filter, a, b, c) {
  if (filter === 0) return 0;
  if (filter === 1) return a;
  if (filter === 2) return b;
  if (filter === 3) return (a + b) >> 1;
  if (filter !== 4) throw new Error('差异图滤波器无效');
  const pa = Math.abs(b - c), pb = Math.abs(a - c), pc = Math.abs(a + b - 2 * c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

export function failureBounds(png, { width, height, failed_pixels: expected }) {
  requireValue(png.subarray(0, 8).toString('hex') === '89504e470d0a1a0a' &&
    png.toString('ascii', 12, 16) === 'IHDR' &&
    png.readUInt32BE(16) === width && png.readUInt32BE(20) === height &&
    png.subarray(24, 29).toString('hex') === '0806000000', '差异图格式或尺寸无效');
  const blocks = [];
  for (let offset = 8; offset < png.length;) {
    const end = offset + 12 + png.readUInt32BE(offset);
    requireValue(end <= png.length, '差异图已截断');
    if (png.toString('ascii', offset + 4, offset + 8) === 'IDAT') {
      blocks.push(png.subarray(offset + 8, end - 4));
    }
    offset = end;
  }
  const stride = width * 4 + 1, size = stride * height;
  const data = inflateSync(Buffer.concat(blocks), { maxOutputLength: size });
  requireValue(data.length === size, '差异图数据长度无效');
  let x0 = width, y0 = height, x1 = 0, y1 = 0, count = 0;
  for (let y = 0; y < height; y++) {
    const row = y * stride;
    for (let x = 0; x < width; x++) {
      const pos = row + 1 + x * 4;
      for (let k = pos; k < pos + 4; k++) {
        data[k] += predictor(data[row], x ? data[k - 4] : 0, y ? data[k - stride] : 0,
          x && y ? data[k - stride - 4] : 0);
      }
      if (data.readUInt32BE(pos) !== 0xff0055ff) continue;
      count++;
      x0 = Math.min(x0, x); y0 = Math.min(y0, y);
      x1 = Math.max(x1, x + 1); y1 = Math.max(y1, y + 1);
    }
  }
  requireValue(count === expected, '差异图失败像素数与报告不符');
  return count ? { x: x0, y: y0, width: x1 - x0, height: y1 - y0 } : null;
}

export function validateLayout(meta, id, v) {
  requireValue(meta.case_id === id && meta.variant === v.id &&
    meta.viewport.width === v.viewport_width && meta.viewport.height === v.viewport_height &&
    meta.device_pixel_ratio === v.device_pixel_ratio, '布局树与用例或矩阵不匹配 ' + id + ' ' + v.id);
}

function compareLayout(differ, chrome, engine, report, id, v) {
  const expected = JSON.parse(readFileSync(chrome + '.json', 'utf8')).meta;
  const actual = JSON.parse(readFileSync(engine + '.json', 'utf8')).meta;
  validateLayout(expected, id, v);
  validateLayout(actual, id, v);
  const r = run(differ, ['diff', chrome + '.json', engine + '.json'], true);
  const rows = JSON.parse(r.stdout);
  requireValue(Array.isArray(rows) && (rows.length === 0) === (r.status === 0), 'L1 报告与退出码不符');
  json(report, rows);
  return { mismatches: rows.length, chrome: expected.engine, engine: actual.engine };
}

function compareFrames(differ, test, ref, report, v) {
  const diff = report + '.png';
  const r = run(differ, ['pixel-diff', ref + '.png', test + '.png', '--exact', '--diff-out', diff], true);
  const p = JSON.parse(r.stdout);
  requireValue(p.mode === 'l3-exact' && p.passed === (r.status === 0) &&
    p.passed === (p.failed_pixels === 0) && p.width === Math.round(v.viewport_width * v.device_pixel_ratio)
    && p.height === Math.round(v.viewport_height * v.device_pixel_ratio), '像素报告、视口或退出码不符');
  const bounds = failureBounds(readFileSync(diff), p);
  json(report + '.json', { ...p, bounds });
  return { failedPixels: p.failed_pixels, bounds };
}

export function summarize(rows) {
  const groups = new Map();
  for (const row of rows) {
    const key = row.id + '/' + row.viewport;
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(row);
  }
  return Array.from(groups.values(), group => {
    const failures = engine => group.filter(r => r[engine].failedPixels > 0);
    const range = engine => {
      const values = failures(engine).map(r => r[engine].failedPixels);
      return values.length ? [Math.min(...values), Math.max(...values)] : null;
    };
    return {
      id: group[0].id, viewport: group[0].viewport, total: group.length,
      testL1Failures: group.filter(r => r.test.mismatches > 0).length,
      referenceL1Failures: group.filter(r => r.reference.mismatches > 0).length,
      chromeFailures: failures('chrome').length, chromeRange: range('chrome'),
      engineFailures: failures('engine').length, engineRange: range('engine'),
      bothFail: failures('engine').filter(r => r.chrome.failedPixels > 0).length,
      engineOnly: failures('engine').filter(r => !r.chrome.failedPixels).map(r => r.variant),
      chromeOnly: failures('chrome').filter(r => !r.engine.failedPixels).map(r => r.variant),
    };
  });
}

function markdown(summary) {
  const lines = ['# WPT 双端对照', '',
    '每列记录失败组合数。像素范围仅含失败组合，单位为物理像素。两端都失败也不能据此判定原因相同。', '',
    '| 用例 | 视口 | 总数 | 测试页 L1 | 参考页 L1 | Chrome 自比 | 引擎 L3 | 双端均不等 | Chrome 差异范围 | 引擎差异范围 |',
    '|---|---|---:|---:|---:|---:|---:|---:|---:|---:|'];
  for (const g of summary) {
    lines.push('| ' + [g.id, g.viewport, g.total, g.testL1Failures, g.referenceL1Failures,
      g.chromeFailures, g.engineFailures, g.bothFail, g.chromeRange?.join('–') ?? '—',
      g.engineRange?.join('–') ?? '—'].join(' | ') + ' |');
  }
  return lines.join('\n') + '\n';
}

function main(args) {
  const { out, cases, chrome, painter } = options(args);
  const selected = selectCases(loadCases(), cases);
  const pages = [...new Set(selected.flatMap(c => [c.test, c.reference]))];
  const files = pages.map(p => join(wptDir, p));
  // 证据目录必须全新，禁止从其它运行拾取旧的 .json 或 .png。
  mkdirSync(dirname(out), { recursive: true });
  mkdirSync(out);
  const snapshot = name => {
    const dest = join(out, name + suffix);
    copyFileSync(join(release, name + suffix), dest);
    return dest;
  };
  const engine = snapshot('fl-engine');
  const differ = snapshot('fl-conformance');
  const variants = JSON.parse(run(differ, ['matrix', matrix, '--json']).stdout);
  requireValue(variants.length && new Set(variants.map(v => v.id)).size === variants.length, '空矩阵或重复组合');
  const hyphens = join(dirname(chrome), 'hyphen-data');
  // 参考端由本机 Chrome 提取，引擎按本机平台对应的字形度量后端对齐。
  const glyphMetrics = resolveGlyphMetrics({ env: process.env.FL_GLYPH_METRICS, referencePlatform: process.platform });
  const inputs = {
    painter, platform: process.platform, arch: process.arch, node: process.version,
    chrome: run(chrome, ['--version']).stdout.trim(), cases, variants,
    hashes: { matrix: sha256(matrix), manifest: sha256(defaultManifest), engine: sha256(engine),
      differ: sha256(differ), extractor: sha256(extractor),
      pages: Object.fromEntries(pages.map((p, i) => [p, sha256(files[i])])) },
  };
  json(join(out, 'inputs.json'), inputs);
  const rows = [];
  for (const variant of variants) {
    const flags = matrixArgs(variant);
    const id = variant.id;
    const chromeRoot = join(out, 'chrome');
    run(process.execPath, [extractor, '--chrome', chrome, '--concurrency', '1', '--out', chromeRoot,
      ...flags, ...files]);
    const frames = new Map();
    for (const page of pages) {
      const caseId = 'wpt/' + page;
      const stem = caseId.slice(0, -5);
      const paths = { chrome: join(chromeRoot, stem, id), engine: join(out, 'engine', stem, id) };
      const args = [join(wptDir, page), '--case-id', caseId, ...flags, '--glyph-metrics', glyphMetrics,
        '--out', paths.engine + '.json', '--painter', painter, '--png-out', paths.engine + '.png'];
      if (existsSync(hyphens)) args.push('--hyphen-data', hyphens);
      run(engine, args);
      const l1 = compareLayout(differ, paths.chrome, paths.engine, paths.engine + '.l1.json', caseId, variant);
      // 两页自比都失败时还要分别比较每一个页面，避免同一失败数量掩盖不同的原因。
      const samePage = compareFrames(differ, paths.chrome, paths.engine, paths.engine + '.same-page', variant);
      frames.set(page, { ...paths, l1: { ...l1, exact: samePage } });
    }
    for (const c of selected) {
      const test = frames.get(c.test), reference = frames.get(c.reference);
      const report = join(out, 'pairs', c.test.slice(0, -5), id);
      const compare = key => compareFrames(differ, test[key], reference[key], report + '.' + key, variant);
      rows.push({
        id: c.id, viewport: variant.viewport, variant: id,
        listedByManifest: parseStringArray(c.reference_known_failure).includes(id),
        test: test.l1, reference: reference.l1, chrome: compare('chrome'), engine: compare('engine'),
      });
    }
    console.log(id, rows.length + '/' + (variants.length * selected.length));
  }
  requireValue(rows.length === variants.length * selected.length, '缺少证据');
  const summary = summarize(rows);
  const pageCount = rows.length * 2;
  const exactCount = rows.flatMap(row => [row.test, row.reference]).filter(p => p.exact.failedPixels === 0).length;
  const table = markdown(summary) + '\n绘制端为 ' + painter + '。两端同一页 PNG 逐像素一致 ' + exactCount + '/' + pageCount + '。\n';
  writeFileSync(join(out, 'report.md'), table);
  json(join(out, 'report.json'), { complete: true, painter, exactCount, pageCount, summary, rows });
  console.log(table);
  return exactCount !== pageCount || rows.some(r => r.test.mismatches || r.reference.mismatches ||
    r.chrome.failedPixels || r.engine.failedPixels) ? 1 : 0;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = main(process.argv.slice(2));
  } catch (e) {
    console.error(e instanceof Error ? e.message : String(e));
    process.exitCode = 2;
  }
}
