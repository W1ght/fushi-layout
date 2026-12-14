#!/usr/bin/env node
// 推送前本地预检：一条命令按 CI 的口径跑一遍本地能跑的检查，失败即停，最后打印汇总。
//
//   node tools/preverify.mjs [--determinism auto|always|never] [--base <ref>] [--strict-baseline]
//                            [--wsl auto|always|never] [--wsl-distro <名字>（或环境变量 FL_PREVERIFY_WSL_DISTRO）]
//                            [--pixel] [--chrome <chrome 可执行文件>] [--reference <参考答案目录>] [--jobs N]
//
// 三条并行的道（同一道内按顺序，任何一步失败立刻终止所有道）：
//   cargo 道：fmt → clippy（Windows 再加 windows-skia feature）→ cargo test → 覆盖 / ratchet 守卫
//             → release 构建 → 确定性转储（改了引擎才跑）→ Windows 像素基准（--pixel）
//   node 道：内置第三方 crate 守卫、第三方许可声明、锁定字体、全部 .mjs 语法检查、仓库内 Node 单测（不含真浏览器测试）
//   （墙钟敏感的步骤——两侧确定性转储与 fl_script release 测试——互斥执行，避免 CPU 超额订阅触发引擎墙钟上限）
//   wsl 道（仅 Windows，检测到装了 cargo 与 node 的 WSL 发行版时）：同一份工作区在 Linux 下跑 cargo test 与确定性转储，
//             最后与 Windows 的转储逐文件比对 SHA-256（不一致即红，并逐字节列出首处差异）。
//
// cargo test 的两处本机约定：
// - 子进程的工作目录显式设为去掉 `\\?\` 前缀的仓库根。Git Bash 下直接跑 cargo 时，cargo 可能看到 verbatim 路径，
//   `env!("CARGO_MANIFEST_DIR")` 被烤成 `\\?\D:\...`，fl_conformance 用 `..` 拼的语料路径全部解析失败（假红）。
//   旧的测试二进制已经烤进了错误路径时，先 `cargo clean -p fl_conformance`。
// - fl_script 有墙钟上限测试（死循环中断、配额、回溯选择器等），debug 构建在本机负载下会超时抖动，
//   所以 fl_script 整个 crate 用 --release 跑，其余 crate 与 CI 一样用 debug。
//
// 确定性转储（crates/fl_engine/scripts/determinism_dump.mjs）：auto 模式下只在相对 --base（默认 origin/main）
// 的改动触及 crates/、third_party/、Cargo.*、conformance/{corpus,fonts,matrix.toml} 时运行。转储后与 main 最新一次
// CI 上传的同平台摘要（artifact determinism-hash-<平台>，经 gh 下载）比较：差异只是提示「本改动改变了哪些输出」，
// 加 --strict-baseline 才判红；与 WSL 的跨平台比对始终判红。
//
// 退出码：0 全部通过，1 有步骤失败，2 参数或环境错误。各步日志在 target/preverify/logs/。
import { spawn, spawnSync } from 'node:child_process';
import { createWriteStream, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const isWin = process.platform === 'win32';
/** 去掉 Windows verbatim 前缀，避免 cargo 把 `\\?\` 路径烤进 CARGO_MANIFEST_DIR。 @param {string} p @returns {string} */
const plainPath = (p) => (isWin ? p.replace(/^\\\\\?\\(UNC\\)?/, (_m, unc) => (unc ? '\\\\' : '')) : p);
const repo = plainPath(resolve(dirname(fileURLToPath(import.meta.url)), '..'));
const outRoot = join(repo, 'target', 'preverify');
const logDir = join(outRoot, 'logs');
const ENGINE_PATHS = /^(crates\/|third_party\/|Cargo\.(toml|lock)$|conformance\/(corpus\/|fonts\/|matrix\.toml$))/;
const NETWORK_ERROR = /(tls|ssl|handshake|timed? ?out|connection (reset|refused|closed)|could not resolve|network|ECONNRESET|ETIMEDOUT|EAI_AGAIN|failed to download|spurious)/i;

/**
 * @typedef {{ determinism: 'auto'|'always'|'never', base: string, strictBaseline: boolean, wsl: 'auto'|'always'|'never',
 *   wslDistro: string|null, pixel: boolean, chrome: string|null, reference: string|null, jobs: number }} Options
 * @typedef {{ name: string, lane: string, result: 'ok'|'FAIL'|'skip'|'aborted', seconds: number, note?: string }} StepRecord
 */

/** @param {string} msg @returns {never} */
function usageError(msg) {
  console.error(msg);
  console.error('用法见 tools/preverify.mjs 文件头注释');
  process.exit(2);
}

/** @param {string[]} argv @returns {Options} */
function parseArgs(argv) {
  /** @type {Options} */
  const opt = { determinism: 'auto', base: 'origin/main', strictBaseline: false, wsl: 'auto', wslDistro: process.env.FL_PREVERIFY_WSL_DISTRO || null,
    pixel: false, chrome: process.env.CHROME || null, reference: null, jobs: availableParallelism() };
  const modes = ['auto', 'always', 'never'];
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => argv[++i] ?? usageError(`${a} 缺参数`);
    if (a === '--determinism') opt.determinism = /** @type {any} */ (next());
    else if (a === '--base') opt.base = next();
    else if (a === '--strict-baseline') opt.strictBaseline = true;
    else if (a === '--wsl') opt.wsl = /** @type {any} */ (next());
    else if (a === '--wsl-distro') opt.wslDistro = next();
    else if (a === '--pixel') opt.pixel = true;
    else if (a === '--chrome') opt.chrome = resolve(next());
    else if (a === '--reference') opt.reference = resolve(next());
    else if (a === '--jobs') opt.jobs = Number(next());
    else if (a === '-h' || a === '--help') usageError('');
    else usageError(`未知参数 ${a}`);
  }
  if (!modes.includes(opt.determinism) || !modes.includes(opt.wsl)) usageError('--determinism / --wsl 只能是 auto|always|never');
  if (!Number.isSafeInteger(opt.jobs) || opt.jobs < 1) usageError('--jobs 必须是正整数');
  if (opt.pixel && !isWin) usageError('--pixel 只在 Windows 上可用（windows-skia 绘制端）');
  return opt;
}

/** CI 用的平台名（与 ci.yml determinism 矩阵的 name 一致）。 @returns {string} */
function platformName() {
  const os = { win32: 'windows', linux: 'linux', darwin: 'macos' }[/** @type {string} */ (process.platform)] ?? process.platform;
  const arch = { x64: 'x86_64', ia32: 'i686', arm64: os === 'macos' ? 'arm64' : 'aarch64' }[/** @type {string} */ (process.arch)] ?? process.arch;
  return `${os}-${arch}`;
}

// ---------------------------------------------------------------- 步骤执行与失败即停

/** @type {StepRecord[]} */
const records = [];
/** @type {Set<import('node:child_process').ChildProcess>} */
const running = new Set();
/** @type {string[]} */
const notes = [];
let aborted = false;
let stepSeq = 0;

class StepFailed extends Error {}

/** 墙钟敏感的阶段（引擎脚本墙钟上限、fl_script 墙钟测试）串行执行：与另一道的重负载同时跑时会被 CPU 超额订阅拖过上限。 */
let timingLock = Promise.resolve();
/**
 * @template T @param {() => Promise<T>} fn @returns {Promise<T>}
 */
function withTimingLock(fn) {
  const result = timingLock.then(fn);
  timingLock = result.then(() => {}, () => {});
  return result;
}

/** 杀掉所有在跑的子进程（Windows 上连同子进程树）。 @returns {void} */
function abortAll() {
  aborted = true;
  for (const child of running) {
    if (child.pid === undefined) continue;
    if (isWin) spawnSync('taskkill', ['/pid', String(child.pid), '/T', '/F'], { stdio: 'ignore' });
    else child.kill('SIGTERM');
  }
}

/** @param {string} s @returns {string} */
const slug = (s) => s.replace(/[^\w.-]+/g, '_').slice(0, 60);

/**
 * 启动一个子进程，输出写进日志文件；返回退出码。
 * @param {string} cmd @param {string[]} args
 * @param {{ cwd?: string, env?: NodeJS.ProcessEnv, log: import('node:fs').WriteStream }} o
 * @returns {Promise<number>}
 */
function exec(cmd, args, o) {
  return new Promise((done) => {
    o.log.write(`$ ${cmd} ${args.join(' ')}\n`);
    const child = spawn(cmd, args, { cwd: o.cwd ?? repo, env: o.env ?? process.env, windowsHide: true });
    running.add(child);
    child.stdout.pipe(o.log, { end: false });
    child.stderr.pipe(o.log, { end: false });
    child.on('error', (e) => { o.log.write(`启动失败：${e.message}\n`); });
    child.on('close', (code) => { running.delete(child); done(code ?? 1); });
  });
}

/**
 * 把第一个进程的 stdout 接到第二个进程的 stdin；两者的 stderr 写进日志。返回第一个非零退出码。
 * @param {import('node:fs').WriteStream} log @param {[string, string[]]} from @param {[string, string[]]} to
 * @returns {Promise<number>}
 */
function pipeInto(log, [c1, a1], [c2, a2]) {
  log.write(`$ ${c1} ${a1.join(' ')} | ${c2} ${a2.join(' ')}\n`);
  const p1 = spawn(c1, a1, { cwd: repo, windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'] });
  const p2 = spawn(c2, a2, { cwd: repo, windowsHide: true, stdio: ['pipe', 'pipe', 'pipe'] });
  /** @param {import('node:child_process').ChildProcess} p @param {boolean} stdoutToLog @returns {Promise<number>} */
  const done = (p, stdoutToLog) => new Promise((ok) => {
    running.add(p);
    p.stderr?.pipe(log, { end: false });
    if (stdoutToLog) p.stdout?.pipe(log, { end: false });
    p.on('error', (e) => log.write(`启动失败：${e.message}\n`));
    p.on('close', (code) => { running.delete(p); ok(code ?? 1); });
  });
  p1.stdout.pipe(/** @type {import('node:stream').Writable} */ (p2.stdin));
  return Promise.all([done(p1, false), done(p2, true)]).then(([a, b]) => a || b);
}

/** 终端显示宽度：CJK 与全角字符占两列。 @param {string} s @returns {number} */
const displayWidth = (s) => [...s].reduce((n, c) => n + (/[\u1100-\u115f\u2e80-\ua4cf\uac00-\ud7a3\uf900-\ufaff\ufe30-\ufe4f\uff00-\uff60\uffe0-\uffe6]/.test(c) ? 2 : 1), 0);

/** @param {string} file @param {number} n @returns {string} */
function tail(file, n) {
  try { return readFileSync(file, 'utf8').split(/\r?\n/).slice(-n).join('\n'); } catch { return ''; }
}

/**
 * 运行一个步骤。body 返回 0 视为通过；返回非 0 或抛错视为失败，终止所有道。
 * @param {string} lane @param {string} name
 * @param {(ctx: { log: import('node:fs').WriteStream, logFile: string, run: (cmd: string, args: string[], o?: { cwd?: string, env?: NodeJS.ProcessEnv }) => Promise<number> }) => Promise<number | { code: number, note?: string }>} body
 * @param {{ retries?: number }} [o]
 * @returns {Promise<void>}
 */
async function step(lane, name, body, o = {}) {
  if (aborted) { records.push({ name, lane, result: 'aborted', seconds: 0 }); throw new StepFailed(name); }
  const logFile = join(logDir, `${String(++stepSeq).padStart(2, '0')}-${slug(name)}.log`);
  const started = Date.now();
  console.log(`[${lane}] ▶ ${name}`);
  let attempt = 0;
  /** @type {number} */
  let code;
  /** @type {string|undefined} */
  let note;
  for (;;) {
    const log = createWriteStream(logFile, { flags: attempt ? 'a' : 'w' });
    try {
      const r = await body({ log, logFile, run: (cmd, args, ro = {}) => exec(cmd, args, { ...ro, log }) });
      ({ code, note } = typeof r === 'number' ? { code: r, note: undefined } : r);
    } catch (e) {
      log.write(`\n${e instanceof Error ? e.stack : String(e)}\n`);
      code = 1;
    }
    await new Promise((r) => log.end(r));
    // 只有日志里像网络抖动（TLS、超时、下载失败）的失败才重试。
    if (code === 0 || aborted || attempt >= (o.retries ?? 0) || !NETWORK_ERROR.test(tail(logFile, 80))) break;
    attempt++;
    console.log(`[${lane}] ↻ ${name}：疑似网络抖动，第 ${attempt} 次重试`);
  }
  const seconds = (Date.now() - started) / 1000;
  if (aborted && code !== 0) { records.push({ name, lane, result: 'aborted', seconds, note }); throw new StepFailed(name); }
  if (code !== 0) {
    records.push({ name, lane, result: 'FAIL', seconds, note });
    console.log(`[${lane}] ✗ ${name}（${seconds.toFixed(1)} s，日志 ${logFile}）\n----- 日志末尾 -----\n${tail(logFile, 60)}\n--------------------`);
    abortAll();
    throw new StepFailed(name);
  }
  records.push({ name, lane, result: 'ok', seconds, note });
  console.log(`[${lane}] ✓ ${name}（${seconds.toFixed(1)} s）${note ? ' — ' + note : ''}`);
}

/** @param {string} lane @param {string} name @param {string} why @returns {void} */
function skip(lane, name, why) {
  records.push({ name, lane, result: 'skip', seconds: 0, note: why });
  console.log(`[${lane}] – ${name}：跳过（${why}）`);
}

/** @param {string[]} args @returns {string} */
function git(args) {
  const r = spawnSync('git', args, { cwd: repo, encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`git ${args.join(' ')} 失败：${r.stderr}`);
  return r.stdout;
}

/** 以 NUL 分隔读取 git 输出的路径（不受 core.quotepath 对非 ASCII 路径加引号转义的影响）。 @param {string[]} args @returns {string[]} */
function gitList(args) {
  return git([...args, '-z']).split('\0').filter(Boolean);
}

/** 不带 FL_GLYPH_METRICS 的环境（determinism_dump 要求清除，否则改变默认后端组的含义）。 @returns {NodeJS.ProcessEnv} */
function cleanEnv() {
  const env = { ...process.env };
  delete env.FL_GLYPH_METRICS;
  return env;
}

// ---------------------------------------------------------------- 改动判定与 main 基线

/** @param {Options} opt @returns {{ run: boolean, why: string }} */
function engineChanged(opt) {
  if (opt.determinism === 'always') return { run: true, why: '--determinism always' };
  if (opt.determinism === 'never') return { run: false, why: '--determinism never' };
  let base;
  try { base = git(['merge-base', opt.base, 'HEAD']).trim(); } catch {
    return { run: true, why: `找不到 ${opt.base}，按改了引擎处理` };
  }
  const files = [...gitList(['diff', '--name-only', base]), ...gitList(['ls-files', '-o', '--exclude-standard'])];
  const hit = files.filter((f) => ENGINE_PATHS.test(f));
  return hit.length
    ? { run: true, why: `相对 ${opt.base} 改了 ${hit.length} 个引擎相关文件（如 ${hit[0]}）` }
    : { run: false, why: `相对 ${opt.base} 没有改引擎相关文件` };
}

/** 从 git remote 推出可能存放 main CI 产物的 GitHub 仓库（FL_PREVERIFY_BASELINE_REPOS 可覆盖，逗号分隔）。 @returns {string[]} */
function baselineRepos() {
  if (process.env.FL_PREVERIFY_BASELINE_REPOS) return process.env.FL_PREVERIFY_BASELINE_REPOS.split(',').map((s) => s.trim()).filter(Boolean);
  const repos = new Set();
  for (const line of git(['remote', '-v']).split('\n')) {
    const m = /github\.com[:/]([\w.-]+\/[\w.-]+?)(\.git)?\s/.exec(line);
    if (m) repos.add(m[1]);
  }
  return [...repos];
}

/**
 * 找 main 上的 determinism-hash-<平台> 产物并下载，返回摘要文件路径：优先取正好是分叉点那次提交的，没有再取最新的。
 * @param {string} platform @param {(cmd: string, args: string[]) => Promise<number>} run @param {import('node:fs').WriteStream} log
 * @param {string} mergeBase
 * @returns {Promise<{ file: string, repo: string, sha: string } | null>}
 */
async function fetchBaseline(platform, run, log, mergeBase) {
  const name = `determinism-hash-${platform}`;
  /** @type {{ repo: string, runId: number, sha: string, created: string } | null} */
  let best = null;
  for (const r of baselineRepos()) {
    const q = spawnSync('gh', ['api', `repos/${r}/actions/artifacts?name=${name}&per_page=50`], { cwd: repo, encoding: 'utf8' });
    if (q.status !== 0) { log.write(`${r}: ${q.error?.message ?? q.stderr}\n`); continue; }
    for (const a of JSON.parse(q.stdout).artifacts ?? []) {
      if (a.expired || a.workflow_run?.head_branch !== 'main') continue;
      const exact = Boolean(mergeBase) && a.workflow_run.head_sha === mergeBase;
      const bestExact = Boolean(mergeBase) && best?.sha === mergeBase;
      if (!best || (exact && !bestExact) || (exact === bestExact && a.created_at > best.created)) {
        best = { repo: r, runId: a.workflow_run.id, sha: a.workflow_run.head_sha, created: a.created_at };
      }
    }
  }
  if (!best) return null;
  const dir = join(outRoot, 'baseline', platform);
  rmSync(dir, { recursive: true, force: true });
  if (await run('gh', ['run', 'download', String(best.runId), '-R', best.repo, '-n', name, '-D', dir]) !== 0) return null;
  const file = join(dir, `${platform}.json`);
  return existsSync(file) ? { file, repo: best.repo, sha: best.sha } : null;
}

// ---------------------------------------------------------------- 各道

/**
 * @param {Options} opt @param {{ run: boolean, why: string }} det @param {Promise<void>} fontsReady
 * @param {(ok: boolean) => void} markDebugDone debug 构建与测试结束（之后 cargo 道只写 release 目录）
 */
async function cargoLane(opt, det, fontsReady, markDebugDone) {
  const L = 'cargo';
  const platform = platformName();
  await step(L, 'cargo fmt --check', ({ run }) => run('cargo', ['fmt', '--check']));
  await step(L, 'clippy --all-targets -D warnings', ({ run }) => run('cargo', ['clippy', '--locked', '--all-targets', '--', '-D', 'warnings']), { retries: 2 });
  if (isWin) {
    await step(L, 'clippy（windows-skia）', ({ run }) =>
      run('cargo', ['clippy', '--locked', '--all-targets', '--features', 'fl_engine/windows-skia', '--', '-D', 'warnings']), { retries: 2 });
  } else skip(L, 'clippy（windows-skia）', '仅 Windows');
  await step(L, 'cargo test --locked（除 fl_script，debug）', ({ run }) => run('cargo', ['test', '--locked', '--workspace', '--exclude', 'fl_script']));
  await step(L, 'cargo test --locked --release -p fl_script（墙钟测试）', async ({ run }) =>
    (await run('cargo', ['test', '--locked', '--release', '-p', 'fl_script', '--no-run'])) ||
    withTimingLock(() => run('cargo', ['test', '--locked', '--release', '-p', 'fl_script'])));
  await step(L, '覆盖守卫与 ratchet 自检', async ({ run }) =>
    (await run('cargo', ['run', '-q', '--locked', '-p', 'fl_conformance', '--', 'coverage', 'conformance'])) ||
    run('cargo', ['run', '-q', '--locked', '-p', 'fl_conformance', '--', 'ratchet', 'check', 'conformance/ratchet.json', 'conformance/ratchet.json']))
    .finally(() => markDebugDone(!aborted));

  if (det.run) {
    await step(L, 'release 构建 fl_engine + fl_conformance', ({ run }) =>
      run('cargo', ['build', '--locked', '--release', '-p', 'fl_engine', '-p', 'fl_conformance']));
    await fontsReady;
    const out = join(outRoot, 'determinism', platform);
    await step(L, `确定性转储（${platform}）`, ({ run }) => withTimingLock(async () => {
      const env = cleanEnv();
      const dump = join(repo, 'crates/fl_engine/scripts/determinism_dump.mjs');
      return (await run(process.execPath, [dump, 'dump', '--out', out, '--jobs', String(opt.jobs)], { env })) ||
        run(process.execPath, [dump, 'manifest', out, join(outRoot, 'determinism', `${platform}.json`)], { env });
    }));
    await step(L, `与 main 最新 CI 摘要比对（${platform}）`, async ({ run, log }) => {
      const gh = spawnSync('gh', ['auth', 'status'], { encoding: 'utf8' });
      if (gh.status !== 0) return { code: 0, note: '未装或未登录 gh，跳过基线比对' };
      let mergeBase = '';
      try { mergeBase = git(['merge-base', opt.base, 'HEAD']).trim(); } catch { /* 没有 base 时只报 sha */ }
      const base = await fetchBaseline(platform, run, log, mergeBase);
      if (!base) return { code: 0, note: `没找到 main 上的 determinism-hash-${platform} 产物（仓库：${baselineRepos().join(', ')}）` };
      const code = await run(process.execPath, [join(repo, 'crates/fl_engine/scripts/determinism_dump.mjs'), 'compare-manifests',
        base.file, join(outRoot, 'determinism', `${platform}.json`)], { env: { ...cleanEnv(), FL_DIFFERING: join(outRoot, 'baseline', `${platform}.differing.txt`) } });
      const where = `${base.repo}@${base.sha.slice(0, 8)}${mergeBase && mergeBase !== base.sha ? `（你的分叉点是 ${mergeBase.slice(0, 8)}，差异可能来自 main 的后续提交）` : ''}`;
      if (code === 0) return { code: 0, note: `与 ${where} 逐文件一致` };
      const msg = `与 ${where} 有输出不同（清单 ${join(outRoot, 'baseline', `${platform}.differing.txt`)}）`;
      if (opt.strictBaseline) return { code: 1, note: msg };
      notes.push(`确定性：本改动改变了引擎输出——${msg}。若是有意为之可以忽略；--strict-baseline 会把它判红。`);
      return { code: 0, note: '有差异（提示，见汇总）' };
    }, { retries: 2 });
  } else {
    skip(L, '确定性转储', det.why);
  }

  if (opt.pixel) {
    await fontsReady;
    await step(L, 'Windows 原生绘制与字体轴测试（windows-skia）', ({ run }) =>
      run('cargo', ['test', '--locked', '--release', '-p', 'fl_engine', '--features', 'windows-skia', '--bin', 'fl-engine', '--', '--include-ignored']), { retries: 2 });
    if (opt.chrome || opt.reference) {
      await step(L, '像素基准（windows-skia，FL_GLYPH_METRICS=directwrite）', async ({ run, logFile }) => {
        const args = [join(repo, 'crates/fl_engine/scripts/conformance.mjs'), '--painter', 'windows-skia', '--glyph-metrics', 'directwrite',
          '--output-dir', join(outRoot, 'pixel'), '--jobs', String(Math.max(1, Math.floor(opt.jobs / 4)))];
        if (opt.reference) args.push('--skip-extract', '--reference', opt.reference);
        else args.push('--chrome', /** @type {string} */ (opt.chrome));
        const code = await run(process.execPath, args, { env: { ...process.env, FL_GLYPH_METRICS: 'directwrite' } });
        // 退出码 1 是「有用例未过对照」，仓库目前并非全绿，所以只作报告；2 是工具或前置条件错误。
        const summary = tail(logFile, 6).split('\n').filter(Boolean).at(-1) ?? '';
        if (code === 1) notes.push(`像素基准：有对照未过，报告在 ${join(outRoot, 'pixel')}。${summary}`);
        return { code: code === 1 ? 0 : code, note: code === 0 ? '全部通过' : code === 1 ? '有对照未过（见汇总）' : undefined };
      });
    } else {
      skip(L, '像素基准', '未给 --chrome / --reference（或 CHROME 环境变量），只跑了绘制端测试');
    }
  }
}

/** @param {Options} opt @param {(ok: boolean) => void} markFonts @param {Promise<void>} debugDone */
async function nodeLane(opt, markFonts, debugDone) {
  const L = 'node';
  try {
    await step(L, '锁定字体（fetch_fonts）', ({ run }) => run(process.execPath, [join(repo, 'conformance/fonts/fetch_fonts.mjs')]), { retries: 2 });
    markFonts(true);
  } catch (e) { markFonts(false); throw e; }
  await step(L, '内置第三方 crate 守卫（check_vendor）', async ({ run }) =>
    (await run('cargo', ['fetch', '--locked'])) ||
    (await run(process.execPath, ['--test', join(repo, 'third_party/check_vendor.test.mjs')])) ||
    run(process.execPath, [join(repo, 'third_party/check_vendor.mjs')]), { retries: 2 });
  await step(L, '第三方许可声明（third_party_notices --check）', ({ run }) =>
    run(process.execPath, [join(repo, 'tools/third_party_notices.mjs'), '--check']));
  const mjs = gitList(['ls-files', '*.mjs']);
  await step(L, `.mjs 语法检查（${mjs.length} 个）`, async ({ run }) => {
    let failed = 0;
    const queue = [...mjs];
    await Promise.all(Array.from({ length: Math.min(8, opt.jobs) }, async () => {
      for (let f = queue.shift(); f !== undefined && !aborted; f = queue.shift()) failed += (await run(process.execPath, ['--check', f])) ? 1 : 0;
    }));
    return failed ? 1 : 0;
  });
  // 真浏览器测试（*.browser.test.mjs）需要锁定版本的 Chrome / WebKit 宿主，留给 CI 的 reference / webkit-host job。
  const tests = gitList(['ls-files', '*.test.mjs']).filter((f) => !f.endsWith('.browser.test.mjs'));
  // 有的单测会自己 cargo build 出 debug 版 fl-conformance（compare_refs）；与 cargo 道的 debug 测试共用 target 时，
  // Windows 上正在运行的 exe 无法被覆盖。等 cargo 道的 debug 阶段结束再跑。
  await debugDone;
  await step(L, `Node 单测（${tests.length} 个文件，不含真浏览器测试）`, ({ run }) =>
    run(process.execPath, ['--test', `--test-concurrency=${Math.max(1, Math.floor(opt.jobs / 2))}`, ...tests], { env: cleanEnv() }));
}

/** @param {string[]} args @param {NodeJS.ProcessEnv} [env] @returns {import('node:child_process').SpawnSyncReturns<string>} */
const wslSync = (args, env) => spawnSync('wsl.exe', args, { encoding: 'utf8', env: { ...process.env, WSL_UTF8: '1', ...env }, windowsHide: true });

/** 选一个装了 cargo 与 node 的 WSL 发行版。 @param {Options} opt @returns {string|null} */
function pickWslDistro(opt) {
  if (!isWin || opt.wsl === 'never') return null;
  const listed = wslSync(['-l', '-q']);
  if (listed.status !== 0) return null;
  const names = opt.wslDistro ? [opt.wslDistro]
    : listed.stdout.replace(/\0/g, '').split(/\r?\n/).map((s) => s.trim()).filter((s) => s && !/^docker-desktop/.test(s));
  for (const d of names) {
    const r = wslSync(['-d', d, '--exec', 'bash', '-lc', 'command -v cargo >/dev/null && command -v node >/dev/null && echo fl-ok']);
    if (r.status === 0 && r.stdout.includes('fl-ok')) return d;
  }
  return null;
}

/** @param {Options} opt @param {{ run: boolean, why: string }} det @param {string} distro @param {Promise<void>} fontsReady */
async function wslLane(opt, det, distro, fontsReady) {
  const L = 'wsl';
  const home = wslSync(['-d', distro, '--exec', 'bash', '-lc', 'printf %s "$HOME"']).stdout.trim();
  const work = `${home}/.cache/fl-preverify`;
  const listFile = join(outRoot, 'wsl-files.txt');
  /** 在 WSL 里跑一段 bash；$1 起是参数。 @param {(cmd: string, args: string[], o?: object) => Promise<number>} run @param {string} script @param {string[]} [args] */
  const sh = (run, script, args = []) => run('wsl.exe', ['-d', distro, '--cd', home, '--exec', 'bash', '-lc',
    `set -euo pipefail; export CARGO_TARGET_DIR="${work}/target"; cd "${work}/src"; ${script}`, 'fl-preverify', ...args],
  { env: { ...process.env, WSL_UTF8: '1' } });

  await fontsReady;
  await step(L, `同步工作区到 WSL（${distro}:${work}/src）`, async ({ log }) => {
    // 已跟踪 + 未忽略的未跟踪文件（工作区里已删除的除外），再加不入库的锁定字体。
    // 在 Windows 侧用系统 bsdtar 打包、经管道在 WSL 里解包：比在 WSL 里经 9p 逐个读 /mnt 下的文件快得多。
    // tar 保留 mtime，cargo 不会因同步而整体重编。
    const files = gitList(['ls-files', '-co', '--exclude-standard']).filter((f) => existsSync(join(repo, f)));
    const fontDir = join(repo, 'conformance/fonts/files');
    if (existsSync(fontDir)) for (const f of readdirSync(fontDir)) files.push(`conformance/fonts/files/${f}`);
    writeFileSync(listFile, files.join('\0') + '\0');
    return pipeInto(log,
      [join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe'), ['--null', '-cf', '-', '-T', listFile]],
      ['wsl.exe', ['-d', distro, '--exec', 'bash', '-c', 'set -euo pipefail; mkdir -p "$1"; rm -rf "$1/src"; mkdir -p "$1/src"; tar -C "$1/src" -xf -', 'sync', work]]);
  });
  await step(L, 'Linux cargo test --locked（除 fl_script，debug）', ({ run }) => sh(run, 'cargo test --locked --workspace --exclude fl_script'));
  await step(L, 'Linux cargo test --locked --release -p fl_script', async ({ run }) =>
    (await sh(run, 'cargo test --locked --release -p fl_script --no-run')) ||
    withTimingLock(() => sh(run, 'cargo test --locked --release -p fl_script')));
  if (!det.run) return skip(L, 'Linux 确定性转储', det.why);
  await step(L, 'Linux release 构建 fl_engine + fl_conformance', ({ run }) => sh(run, 'cargo build --locked --release -p fl_engine -p fl_conformance'));
  const manifestWin = join(outRoot, 'determinism', 'linux-x86_64.json');
  const manifestWsl = wslSync(['-d', distro, '--exec', 'wslpath', '-a', join(outRoot, 'determinism')]).stdout.trim() + '/linux-x86_64.json';
  await step(L, '确定性转储（linux-x86_64，WSL）', ({ run }) => withTimingLock(() => sh(run,
    'unset FL_GLYPH_METRICS; node crates/fl_engine/scripts/determinism_dump.mjs dump --out "$1" --jobs "$(nproc)" && node crates/fl_engine/scripts/determinism_dump.mjs manifest "$1" "$2"',
    [`${work}/determinism`, manifestWsl])));
  return { manifest: manifestWin, fullDir: `\\\\wsl.localhost\\${distro}${work.replace(/\//g, '\\')}\\determinism` };
}

// ---------------------------------------------------------------- 主流程

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  rmSync(logDir, { recursive: true, force: true });
  mkdirSync(logDir, { recursive: true });
  const started = Date.now();
  const platform = platformName();
  const det = engineChanged(opt);
  const distro = pickWslDistro(opt);
  if (opt.wsl === 'always' && !distro) usageError('--wsl always：没有找到装了 cargo 与 node 的 WSL 发行版');
  console.log(`preverify：${repo}（${platform}）`);
  console.log(`  确定性转储：${det.run ? '运行' : '跳过'}（${det.why}）`);
  console.log(`  WSL：${distro ? `使用 ${distro}` : isWin ? '未检测到可用发行版，跳过' : '非 Windows，跳过'}`);
  console.log(`  日志：${logDir}\n`);
  for (const sig of /** @type {const} */ (['SIGINT', 'SIGTERM'])) process.on(sig, () => { abortAll(); process.exit(130); });

  /** @type {(ok: boolean) => void} */
  let markFonts = () => {};
  const fontsReady = new Promise((ok, no) => { markFonts = (good) => (good ? ok() : no(new StepFailed('fonts'))); });
  fontsReady.catch(() => {});
  /** @type {(ok: boolean) => void} */
  let markDebugDone = () => {};
  const debugDone = new Promise((ok, no) => { markDebugDone = (good) => (good ? ok() : no(new StepFailed('cargo debug'))); });
  debugDone.catch(() => {});
  // cargo 道无论在哪一步结束都要放行 debugDone（已 settle 的 Promise 再调用无效果），否则 node 道会一直等。
  const lanes = [cargoLane(opt, det, fontsReady, markDebugDone).finally(() => markDebugDone(false)), nodeLane(opt, markFonts, debugDone)];
  /** @type {Promise<{ manifest: string, fullDir: string } | void>} */
  const wsl = distro ? wslLane(opt, det, distro, fontsReady) : Promise.resolve();
  const settled = await Promise.allSettled([...lanes, wsl]);
  for (const s of settled) if (s.status === 'rejected' && !(s.reason instanceof StepFailed)) { console.error(s.reason); abortAll(); }

  const wslResult = settled[2].status === 'fulfilled' ? settled[2].value : undefined;
  if (!aborted && det.run && wslResult) {
    const localManifest = join(outRoot, 'determinism', `${platform}.json`);
    await step('compare', `跨平台逐字节比对（${platform} vs linux-x86_64）`, async ({ run }) => {
      const dump = join(repo, 'crates/fl_engine/scripts/determinism_dump.mjs');
      const code = await run(process.execPath, [dump, 'compare-manifests', localManifest, wslResult.manifest]);
      // 摘要不一致时逐字节比较全量产物，列出首处差异（WSL 侧经 \\wsl.localhost 读取）。
      if (code !== 0) await run(process.execPath, [dump, 'compare', join(outRoot, 'determinism', platform), wslResult.fullDir]);
      return code;
    }).catch(() => {});
  }

  const total = (Date.now() - started) / 1000;
  const failed = records.some((r) => r.result === 'FAIL') || aborted;
  console.log('\n======== preverify 汇总 ========');
  const w = Math.max(...records.map((r) => displayWidth(r.name)), 10);
  for (const r of records) {
    console.log(`${r.result.padEnd(7)} ${r.lane.padEnd(7)} ${r.name + ' '.repeat(w - displayWidth(r.name))} ${r.seconds ? r.seconds.toFixed(1).padStart(7) + ' s' : '         '}${r.note ? '  ' + r.note : ''}`);
  }
  for (const n of notes) console.log(`注意：${n}`);
  if (failed && isWin && records.some((r) => r.result === 'FAIL' && r.name.startsWith('cargo test'))) {
    console.log('提示：若失败是 fl_conformance 报「系统找不到指定的路径」，旧测试二进制烤进了 \\\\?\\ 路径，先 cargo clean -p fl_conformance 再跑。');
  }
  console.log(`${failed ? '✗ 失败' : '✓ 全部通过'}，总用时 ${(total / 60).toFixed(1)} 分钟`);
  process.exitCode = failed ? 1 : 0;
}

await main();
