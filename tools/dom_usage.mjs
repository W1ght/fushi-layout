// 按文档汇总。只读操作者选定目录的 HTML。脚本默认不执行，正文不进入参数、日志或报告。
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const repo = fileURLToPath(new URL('../', import.meta.url));
const features = ['MathJax', 'canvas', 'localStorage', 'audio', 'pycmd', 'selection'];
const maxBytes = 4 * 1024 * 1024;
function check(ok) {
  if (!ok) throw new Error('语料目录、工具或统计格式无效');
}

function inside(root, file) {
  const part = relative(root, file);
  return part !== '' && !isAbsolute(part) && part.split(sep)[0] !== '..';
}

export function* documents(root, dir = root) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.isSymbolicLink()) throw new Error('目录含链接');
    if (!entry.isDirectory() && !/\.html?$/i.test(entry.name)) continue;
    const path = realpathSync(resolve(dir, entry.name));
    check(inside(root, path));
    if (entry.isDirectory()) yield* documents(root, path);
    else {
      check(entry.isFile());
      yield path;
    }
  }
}

// 自由文本不能当作输出键。API 名由 Rust 端的固定表生成。
export function summarize(records, run) {
  const counts = Object.fromEntries(features.map(key => [key, 0]));
  const gaps = new Map();
  let documents = 0, failed = 0, scripts = 0, external = 0;
  let measured = 0, errors = 0, affected = 0, mediaDenied = 0;
  const failures = { init: 0, execution: 0, render: 0, budget: 0, timeout: 0 };
  for (const record of records) {
    documents++;
    if (!record) { failed++; continue; }
    check(Array.isArray(record.features) && typeof record.scripts === 'boolean' &&
      typeof record.external === 'boolean');
    for (const key of new Set(record.features)) {
      check(features.includes(key));
      counts[key]++;
    }
    scripts += Number(record.scripts);
    external += Number(record.external);
    if (!run) continue;
    if (record.runtime?.failure) {
      check(Object.hasOwn(failures, record.runtime.failure));
      failures[record.runtime.failure]++;
      continue;
    }
    if (!record.runtime) { failures.execution++; continue; }
    measured++;
    check(Number.isSafeInteger(record.runtime.errors) && record.runtime.errors >= 0);
    if (record.runtime.errors > 0) errors++;
    check(Number.isSafeInteger(record.runtime.mediaDenied) && record.runtime.mediaDenied >= 0);
    if (record.runtime.mediaDenied > 0) mediaDenied++;
    const calls = Object.entries(record.runtime.calls);
    if (calls.length) affected++;
    for (const [api, n] of calls) {
      check(/^[a-zA-Z]{1,48}$/.test(api) && Number.isSafeInteger(n) && n > 0);
      const item = gaps.get(api) ?? { api, documents: 0, calls: 0 };
      item.documents++;
      item.calls += n;
      gaps.set(api, item);
    }
  }
  const ranking = [...gaps.values()].sort((a, b) =>
    b.documents - a.documents || b.calls - a.calls || (a.api < b.api ? -1 : 1));
  return { documents, failed, scripts, external, features: counts,
    runtime: run ? { measured, errors, affected, mediaDenied, failures, ranking } : null };
}

export function scan(root, run, probe) {
  check(isAbsolute(root));
  function* inputs() {
    for (const path of documents(realpathSync(root))) {
      yield [statSync(path).size > maxBytes ? null : readFileSync(path), path];
    }
  }
  return scanInputs(inputs(), run, probe);
}

function scanInputs(inputs, run, probe) {
  const seen = new Set();
  let duplicates = 0;
  function* records() {
    for (const [input, path] of inputs) {
      if (!input || !input.length || input.length > maxBytes) { yield null; continue; }
      const key = createHash('sha256').update(input).digest('hex');
      if (seen.has(key)) { duplicates++; continue; }
      seen.add(key);
      yield probe(input, path);
    }
  }
  const report = summarize(records(), run);
  return { ...report, duplicates };
}

// 仅仓库 MDX 走原本的离线对照协调器，保留其路径检查、子框架和虚拟时钟。
function runCorpus(engine, path) {
  const dir = mkdtempSync(resolve(tmpdir(), 'fl-dom-'));
  try {
    const summary = resolve(dir, 'report.json');
    const result = spawnSync(engine, [path, '--scripts', '--unsupported-out', summary,
      '--out', resolve(dir, 'tree.json')], { timeout: 30000, windowsHide: true, stdio: 'ignore' });
    if (result.error || result.status === null) return { failure: 'render' };
    const data = JSON.parse(readFileSync(summary, 'utf8'));
    if (data.dom_calls === null || data.script_errors === null ||
        (result.status !== 0 && !data.script_errors)) return { failure: 'render' };
    return { calls: data.dom_apis, errors: data.script_errors, mediaDenied: data.media_denied };
  } catch {
    return { failure: 'render' };
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const args = process.argv.slice(2);
    check(args.every(v => ['--mdx', '--runtime', '--srs'].includes(v)));
    const mdx = args.includes('--mdx'), run = args.includes('--runtime');
    const srs = args.includes('--srs');
    check(!(srs && mdx));
    const root = mdx ? resolve(repo, 'conformance/corpus/dict/mdx') : process.env.FL_CORPUS_ROOT;
    const target = realpathSync(process.env.CARGO_TARGET_DIR || resolve(repo, 'target'));
    const exe = realpathSync(resolve(target, 'release/examples',
      process.platform === 'win32' ? 'dom_usage.exe' : 'dom_usage'));
    check(inside(target, exe) && statSync(exe).isFile());
    const engine = mdx && run ? realpathSync(resolve(target, 'release',
      process.platform === 'win32' ? 'fl-engine.exe' : 'fl-engine')) : null;
    if (engine) check(inside(target, engine) && statSync(engine).isFile());
    const flags = mdx ? ['--repo'] : run ? ['--runtime'] : [];
    const probe = (input, path) => {
      const child = spawnSync(exe, flags, { input, timeout: 10000, maxBuffer: 65536,
        windowsHide: true, shell: false });
      if (child.status !== 0 || child.error) return null;
      try {
        const data = JSON.parse(child.stdout.toString('utf8'));
        if (engine) data.runtime = runCorpus(engine, path);
        return data;
      } catch { return null; }
    };
    let report;
    if (srs) {
      const { readTemplates } = await import('./srs_templates.mjs');
      const { sides, deleted } = await readTemplates(root);
      report = { templates: sides.length / 2, deleted,
        ...scanInputs(sides.map(input => [input]), run, probe) };
    } else {
      report = scan(root, run, probe);
    }
    console.log(JSON.stringify(report, null, 2));
    if (!report.documents || report.failed || (run && report.runtime.measured !== report.documents)) {
      process.exitCode = 2;
    } else if (run && (report.runtime.errors || report.runtime.mediaDenied || report.external || report.runtime.affected)) {
      process.exitCode = 1;
    }
  } catch {
    console.error('未能统计。请检查构建、输入目录与文件格式。');
    process.exitCode = 2;
  }
}
