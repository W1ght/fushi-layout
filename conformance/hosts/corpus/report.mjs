// 按文档汇总静态快照。真实正文、文件名和属性名只在本机使用。
// 复用与 hosts/reader、hosts/fushi 相同的 fl-tree/2 与 Rust 比对器。
import { spawnSync } from 'node:child_process';
import { readFileSync, realpathSync } from 'node:fs';
import { dirname, isAbsolute, relative, resolve, sep } from 'node:path';
import { pathToFileURL } from 'node:url';

const categories = ['popup', 'reader', 'srs', 'lyrics', 'manga', 'tools'];
const stages = ['q0Text', 'q1Geometry', 'q1', 'q2'];
function requireValid(ok) {
  if (!ok) throw new Error('输入或证据无效');
}

function read(path) {
  return JSON.parse(readFileSync(path, 'utf8'));
}

// 不跨节点拼接或去重。只比较有矩形的字素，重复片段和节点内次序均保留。
// fl-tree/2 不含最终遮挡或颜色，文本完整仍须 Q3 复核。
export function visibleRuns(root) {
  const runs = [];
  function visit(box) {
    for (const run of box.texts ?? []) {
      const text = run.clusters.filter(c => c.rects.length > 0).map(c => c.text).join('');
      if (text.length) runs.push([box.path, run.node_index, text]);
    }
    for (const child of box.children ?? []) visit(child);
  }
  visit(root);
  return runs;
}

function file(root, name) {
  requireValid(typeof name === 'string' && name && !isAbsolute(name));
  const path = realpathSync(resolve(root, name));
  const local = relative(root, path);
  requireValid(local && !isAbsolute(local) && local.split(sep)[0] !== '..');
  return path;
}

// 独立证据以每行/栏起始字素的三元组表示。未取到时不能把几何候选算成通过。
export function breaks(value, tree) {
  requireValid(Array.isArray(value) && value.length > 0);
  const keys = new Set();
  function visit(box) {
    for (const run of box.texts ?? []) {
      for (const c of run.clusters) {
        if (c.rects.length) keys.add(JSON.stringify([box.path, run.node_index, c.offset]));
      }
    }
    for (const child of box.children ?? []) visit(child);
  }
  visit(tree.root);
  const result = value.map(row => JSON.stringify(row));
  requireValid(result.every(k => keys.has(k)) && new Set(result).size === result.length);
  return result;
}

export function measure(binary, root, sample, expectedVariant) {
  const ref = file(root, sample.reference);
  const actual = file(root, sample.actual);
  requireValid(ref !== actual);
  const r = read(ref), a = read(actual);
  requireValid(r.meta.variant === expectedVariant && a.meta.variant === expectedVariant &&
    r.meta.case_id === a.meta.case_id && r.meta.engine.startsWith('chromium/') &&
    a.meta.engine.startsWith('fushi-layout/'));
  const child = spawnSync(binary, ['diff', ref, actual, '--quality'], {
    encoding: 'utf8', timeout: 60000, windowsHide: true,
  });
  requireValid(!child.error && [0, 1].includes(child.status));
  const quality = JSON.parse(child.stdout);
  requireValid(typeof quality.q1_geometry === 'boolean' && quality.q2 === (child.status === 0));
  const expected = visibleRuns(r.root);
  requireValid(expected.length > 0);
  const q0Text = JSON.stringify(expected) === JSON.stringify(visibleRuns(a.root));
  const q1Geometry = quality.q1_geometry;
  let q1 = q1Geometry ? null : false;
  if (sample.breaks != null) {
    const b = read(file(root, sample.breaks));
    requireValid(b.case_id === r.meta.case_id && b.variant === expectedVariant);
    const same = ['lines', 'columns'].map(key =>
      JSON.stringify(breaks(b.reference[key], r)) === JSON.stringify(breaks(b.actual[key], a)));
    q1 = q1Geometry && same.every(Boolean);
  }
  return { q0Text, q1Geometry, q1, q2: quality.q2 };
}

function tally(rows) {
  const counts = { documents: rows.length };
  for (const stage of stages) {
    const pass = rows.filter(row => row[stage] === true).length;
    const fail = rows.filter(row => row[stage] === false).length;
    counts[stage] = { pass, fail, unverified: rows.length - pass - fail };
  }
  return counts;
}

export function aggregate(plan, run) {
  requireValid(categories.includes(plan.category) && Array.isArray(plan.groups) && plan.groups.length);
  const all = [], seen = new Set();
  let errors = 0;
  const groups = plan.groups.map((group, index) => {
    const { variants, minimum, documents } = group;
    requireValid(Number.isSafeInteger(minimum) && minimum > 0 && Array.isArray(documents) &&
      Array.isArray(variants) && variants.length && variants.every(v => typeof v === 'string' && v) &&
      new Set(variants).size === variants.length);
    const rows = documents.map(doc => {
      requireValid(typeof doc.id === 'string' && doc.id && !seen.has(doc.id));
      seen.add(doc.id);
      const results = variants.map(variant => {
        try {
          requireValid(Object.hasOwn(doc.samples, variant));
          return run(doc.samples[variant], variant);
        } catch {
          errors++;
          return {};
        }
      });
      const row = {};
      for (const key of stages) {
        row[key] = results.some(r => r[key] === false) ? false :
          results.every(r => r[key] === true) ? true : null;
      }
      return row;
    });
    all.push(...rows);
    return { index, minimum, insufficient: rows.length < minimum, ...tally(rows) };
  });
  return { category: plan.category, errors, ...tally(all), groups,
    q0Runtime: null, q3: null, interaction: null, performance: null };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const [, , manifest, binary] = process.argv;
    const root = dirname(realpathSync(manifest));
    const report = aggregate(read(manifest), (sample, variant) =>
      measure(resolve(binary), root, sample, variant));
    console.log(JSON.stringify(report, null, 2));
    if (report.errors || report.groups.some(g => g.insufficient)) process.exitCode = 2;
    else if (stages.some(k => report[k].fail || report[k].unverified)) process.exitCode = 1;
  } catch {
    console.error('语料清单错误，未生成可用报告。');
    process.exitCode = 2;
  }
}
