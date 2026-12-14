#!/usr/bin/env node
// 跨平台确定性检查（docs/conformance.md「跨平台确定性」）。不提取参考端，只跑引擎。
//
//   node crates/fl_engine/scripts/determinism_dump.mjs dump [--out <目录>] [--engine <fl-engine>] [--differ <fl-conformance>] [--jobs N]
//   node crates/fl_engine/scripts/determinism_dump.mjs compare <目录A> <目录B> [...]
//   node crates/fl_engine/scripts/determinism_dump.mjs manifest <目录> <摘要.json>
//   node crates/fl_engine/scripts/determinism_dump.mjs compare-manifests <摘要A.json> <摘要B.json> [...]
//   node crates/fl_engine/scripts/determinism_dump.mjs digest <摘要.json>
//
// dump：对 conformance/corpus 与 crates/fl_engine/tests/corpus 的全部用例（词典用例含每个交互步）×
// matrix.toml 的核心组合，分别用默认字形度量后端（不传参数）与 directwrite 输出 L1 转储、显示列表、
// fl-display/1 帧与 CPU 绘制的 PNG，写入 <目录>/<后端>/<组合>/<语料>/<用例>.{l1.json,dl.json,frame.json,png}。
// 引擎需事先以 release 构建。请求里的用例与产物路径都相对仓库根、用 `/` 分隔（引擎以仓库根为工作目录），
// 所以 --engine 也可以是把同一批请求转发到 Android 设备上的包装程序（android_engine.mjs）。
// compare：以第一份目录为基准逐字节比较，列出缺失、多余与首处差异。
// manifest / compare-manifests：CI 先只交换各平台的 SHA-256 摘要；摘要不一致时才取回全量产物逐字节比较。
// 退出码 0 一致（或全部渲染成功），1 不一致或有用例渲染失败，2 工具错误。
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { compareDirs, compareManifests, joinPath, listHtml, manifestOf, renderRequest } from './determinism.mjs';
import { parseBatch } from './ordered_jobs.mjs';

const repo = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const exe = process.platform === 'win32' ? '.exe' : '';
const release = resolve(repo, process.env.CARGO_TARGET_DIR || 'target', 'release');
/** 后端组：null 表示不传 --glyph-metrics（检验默认值与平台无关）。 */
const BACKENDS = [null, 'directwrite'];
const SUITES = [
  { suite: 'corpus', root: 'conformance/corpus' },
  { suite: 'regression', root: 'crates/fl_engine/tests/corpus' },
];

/** 仓库内的路径改写成相对仓库根的 POSIX 路径，仓库外的保持绝对路径。 @param {string} abs */
function repoPath(abs) {
  const rel = relative(repo, abs);
  return rel && !rel.startsWith('..') && !isAbsolute(rel) ? rel.split(sep).join('/') : abs;
}

/** @param {string} msg @returns {never} */
function fail(msg) {
  throw new Error(msg);
}

/**
 * @param {string} engine
 * @param {string[][]} requests
 * @returns {Promise<{status: number, count?: number, error?: string}[]>}
 */
function batch(engine, requests) {
  return new Promise((accept, reject) => {
    if (!requests.length) return accept([]);
    const child = spawn(engine, ['--batch-jsonl'], { cwd: repo, stdio: ['pipe', 'pipe', 'pipe'] });
    let stdout = '';
    let stderr = '';
    child.stdout.setEncoding('utf8').on('data', (d) => { stdout += d; });
    child.stderr.setEncoding('utf8').on('data', (d) => { stderr += d; });
    child.on('error', reject);
    child.on('close', (code) => {
      try {
        if (![0, 2].includes(code ?? -1)) fail(`引擎批处理异常退出 ${code}\n${stderr}`);
        accept(parseBatch(stdout, requests.length, code ?? -1, true));
      } catch (error) {
        reject(error);
      }
    });
    child.stdin.end(requests.map((r) => JSON.stringify(r)).join('\n') + '\n');
  });
}

/**
 * 按 jobs 份切块并发跑，结果按原序拼回。
 * @param {string} engine
 * @param {string[][]} requests
 * @param {number} jobs
 */
async function parallelBatch(engine, requests, jobs) {
  const size = Math.max(1, Math.ceil(requests.length / jobs));
  const chunks = [];
  for (let i = 0; i < requests.length; i += size) chunks.push(requests.slice(i, i + size));
  return (await Promise.all(chunks.map((c) => batch(engine, c)))).flat();
}

/** 错误信息里的仓库绝对路径与分隔符因平台而异，归一后再写出。 @param {string} text */
function normalizeError(text) {
  return text.split(repo).join('<repo>').replaceAll('\\', '/');
}

/** Windows 上省略了 `.exe` 的可执行文件路径补上扩展名（同一条 CI 命令在各平台通用）。 @param {string} p */
function withExe(p) {
  return exe && !p.toLowerCase().endsWith(exe) && !existsSync(p) && existsSync(p + exe) ? p + exe : p;
}

/**
 * @param {string[]} argv
 * @returns {{ out: string, engine: string, differ: string, jobs: number }}
 */
function parseDumpArgs(argv) {
  const opt = { out: join(repo, 'conformance', 'out', 'determinism'), engine: join(release, 'fl-engine' + exe),
    differ: join(release, 'fl-conformance' + exe), jobs: availableParallelism() };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? fail(`${a} 缺参数`);
    if (a === '--out') opt.out = resolve(next());
    else if (a === '--engine') opt.engine = withExe(resolve(next()));
    else if (a === '--differ') opt.differ = withExe(resolve(next()));
    else if (a === '--jobs') opt.jobs = Number(next());
    else fail(`未知参数 ${a}`);
  }
  if (!Number.isSafeInteger(opt.jobs) || opt.jobs < 1) fail('--jobs 必须是正整数');
  return opt;
}

/**
 * 核心矩阵组合及其引擎参数。
 * @param {string} differ
 * @returns {{ id: string, args: string[] }[]}
 */
function coreVariants(differ) {
  const matrix = spawnSync(differ, ['matrix', 'conformance/matrix.toml', '--json', '--core-only'], { cwd: repo, encoding: 'utf8' });
  if (matrix.status !== 0) fail('读取矩阵失败 ' + (matrix.error?.message ?? matrix.stderr));
  const variants = JSON.parse(matrix.stdout).map((/** @type {any} */ v) => ({
    id: v.id,
    args: ['--viewport', v.viewport, '--dpr', String(v.device_pixel_ratio), '--font-size', String(v.font_size_px),
      '--line-height', v.line_height, '--writing-mode', v.writing_mode, '--theme', v.theme, '--ui-scale', String(v.ui_scale)],
  }));
  if (!variants.length) fail('矩阵为空');
  return variants;
}

/**
 * 词典用例的交互步数：由脚本加载后的 DOM 决定，与组合和后端无关。
 * @param {{ engine: string, jobs: number }} opt
 * @param {{ root: string, id: string }[]} scripted
 * @returns {Promise<Map<string, number>>}
 */
async function stepCounts(opt, scripted) {
  const counts = await parallelBatch(opt.engine, scripted.map((c) => [joinPath(c.root, c.id), '--scripts', '--step-count']), opt.jobs);
  return new Map(scripted.map((c, i) => {
    const { status, count, error } = counts[i];
    if (status !== 0 || !Number.isSafeInteger(count) || /** @type {number} */ (count) < 0) fail(`${c.id} 交互步数读取失败 ${error ?? ''}`);
    return [c.id, /** @type {number} */ (count)];
  }));
}

/** @param {string[]} argv */
async function dump(argv) {
  const opt = parseDumpArgs(argv);
  if (process.env.FL_GLYPH_METRICS) fail('FL_GLYPH_METRICS 会改变默认后端组的含义，运行前请清除');
  const variants = coreVariants(opt.differ);
  const cases = SUITES.flatMap(({ suite, root }) => listHtml(join(repo, root)).map((id) => ({
    suite, root, id, scripts: suite === 'corpus' && id.startsWith('dict/'),
  })));
  if (!cases.length) fail('没有用例');
  const steps = await stepCounts(opt, cases.filter((c) => c.scripts));

  rmSync(opt.out, { recursive: true, force: true });
  const requests = BACKENDS.flatMap((backend) => variants.flatMap((variant) => cases.flatMap((c) =>
    Array.from({ length: (steps.get(c.id) ?? 0) + 1 }, (_, step) =>
      renderRequest({ ...c, step, variant, backend, outDir: repoPath(opt.out) })))));
  for (const r of requests) mkdirSync(dirname(join(opt.out, r.stem)), { recursive: true });
  const started = Date.now();
  const rows = await parallelBatch(opt.engine, requests.map((r) => r.argv), opt.jobs);
  const failed = rows.flatMap((row, i) => (row.status === 0 ? [] : [[requests[i], row]]));
  for (const [request, row] of failed) {
    // 失败也是输出的一部分：各平台应以同样的错误失败。
    writeFileSync(join(opt.out, request.stem + '.error.txt'), normalizeError(String(row.error)) + '\n');
    console.log('渲染失败', request.stem);
  }
  console.log(`${requests.length} 次渲染（${cases.length} 个用例 × ${variants.length} 组合 × ${BACKENDS.length} 组后端，含交互步），` +
    `失败 ${failed.length}，用时 ${((Date.now() - started) / 1000).toFixed(1)} s，输出 ${opt.out}`);
  return failed.length ? 1 : 0;
}

/** @param {string[]} dirs */
function compare(dirs) {
  const { files, problems } = compareDirs(dirs.map((d) => resolve(d)));
  for (const p of problems) console.log(p);
  console.log(problems.length ? `${problems.length} 处不一致（基准 ${files} 个文件）` : `${dirs.length} 份输出逐字节一致，共 ${files} 个文件`);
  return problems.length ? 1 : 0;
}

/**
 * manifest <输出目录> <摘要文件>：写出每个文件的 SHA-256。
 * @param {string[]} args
 */
function manifest(args) {
  if (args.length !== 2) fail('用法：determinism_dump.mjs manifest <输出目录> <摘要文件>');
  const files = manifestOf(resolve(args[0]));
  mkdirSync(dirname(resolve(args[1])), { recursive: true });
  writeFileSync(args[1], JSON.stringify(files, null, 1) + '\n');
  console.log(`${Object.keys(files).length} 个文件的摘要写入 ${args[1]}`);
  return 0;
}

/**
 * compare-manifests <摘要A> <摘要B> [...]：先只比哈希；不一致时列出文件，并把清单写进 FL_DIFFERING（若设置）。
 * @param {string[]} paths
 */
function compareHashes(paths) {
  const { files, problems, differing } = compareManifests(paths.map((p) => ({
    name: basename(p, '.json'), files: JSON.parse(readFileSync(p, 'utf8')),
  })));
  for (const p of problems) console.log(p);
  if (process.env.FL_DIFFERING) writeFileSync(process.env.FL_DIFFERING, differing.join('\n') + (differing.length ? '\n' : ''));
  console.log(problems.length ? `${differing.length} 个文件不一致（基准 ${files} 个文件）` : `${paths.length} 份摘要一致，共 ${files} 个文件`);
  return problems.length ? 1 : 0;
}

try {
  const [cmd, ...rest] = process.argv.slice(2);
  if (cmd === 'dump') process.exitCode = await dump(rest);
  else if (cmd === 'compare') process.exitCode = compare(rest);
  else if (cmd === 'manifest') process.exitCode = manifest(rest);
  else if (cmd === 'compare-manifests') process.exitCode = compareHashes(rest);
  else if (cmd === 'digest') {
    // 摘要文件内容的 SHA-256 前 16 位，用作暂存缓存键的一部分。
    if (rest.length !== 1) fail('用法：determinism_dump.mjs digest <摘要.json>');
    console.log(createHash('sha256').update(readFileSync(rest[0])).digest('hex').slice(0, 16));
  }
  else fail('用法：determinism_dump.mjs dump [选项] | compare <目录A> <目录B> [...] | manifest <目录> <摘要> | compare-manifests <摘要A> <摘要B> [...]');
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 2;
}
