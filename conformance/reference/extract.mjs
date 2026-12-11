#!/usr/bin/env node
// 参考端提取器：用无头 Chromium（Chrome / Edge）渲染用例，导出 L1 布局树（fl-tree/1）和 L2 截图。
// 只用 Node 内置模块（Node ≥ 22，内置 WebSocket），直连 Chrome DevTools Protocol。
//
// 用法：
//   node conformance/reference/extract.mjs [--chrome <可执行文件>] [--out <目录>]
//        [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//        [--writing-mode horizontal-tb|vertical-rl|vertical-lr] [--theme light|dark|sepia]
//        [--ui-scale 1]
//        [--concurrency 4] [--timeout 30000] [--case-root <目录>]
//        <用例.html | 目录> ...
// 输出：<out>/<case_id 去掉 .html>/<variant>.json 与 .png；variant 始终含全部 7 个矩阵维度，
// 如 w360-h640-dpr2-f16-lhnormal-hor-light-s1（见 docs/matrix-injection.md）。
// case_id 是用例相对 --case-root（默认 conformance/corpus）的路径。显式给了 --case-root 时，不在其下的用例判失败；
// 未给时沿用默认规则（语料外用例收进 external/）。输出绝不写到 <out> 之外。
// 库外用例（本地词典、fuzz 工作目录）用 --case-root 指定自己的根。
// 用例声明了 <script type="application/fl-steps"> 交互步骤时，初始态照常输出 <variant>，
// 之后逐步执行，第 k 步后再输出 <variant>-step<k>（见 docs/interaction-steps.md）。
// 退出码：0 全部成功；1 有用例失败（含字体回退到锁定字体之外或外网请求）；2 用法错误。
//
// 判定为失败的情况（宁可红，不出不可信的参考答案）：
// - 页面里任何元素或伪元素（::before / ::after / ::marker）用到了非 @font-face 锁定字体；
// - 任何受检节点的平台字体查询出错（查不到不等于没用系统字体）；
// - 字体加载失败；
// - 页面尝试发起 http/https 外网请求（load 前后、每个交互步骤后均检查，直到写出参考答案前）；
// - 交互步骤声明非法、找不到目标元素或目标类型不符。
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, realpathSync, rmSync } from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  ALLOWED_LOCAL_SCHEMES,
  EXTRACT_JS,
  FONT_ERRORS_JS,
  assertNoBlockedRequests,
  buildDump,
  caseIdFor,
  collectCases,
  matrixCliDefaults,
  matrixSetters,
  matrixVariant,
  parseCli,
  corpusRoot,
  resolveCaseId,
  usage,
  validateMatrixCli,
  writeReference,
} from './common.mjs';
import { buildMatrixInjectScript } from './matrix_inject.mjs';
import { SETTLE_JS, STEPS_SOURCE_JS, buildStepExecJs, parseStepBlocks, stepVariantId } from './steps.mjs';

// 公共部分已移到 common.mjs；这里再导出，保持原有导入路径可用。
export { EXTRACT_JS, assertNoBlockedRequests, caseIdFor, resolveCaseId };

const here = dirname(fileURLToPath(import.meta.url));

/**
 * @typedef {import('./common.mjs').MatrixCliOptions & {
 *   chrome: string,
 *   caseRoot: string,
 *   caseRootExplicit: boolean,
 *   concurrency: number,
 *   timeout: number,
 * }} ExtractOptions
 */

/**
 * @param {string[]} argv
 * @returns {ExtractOptions}
 */
function parseArgs(argv) {
  /** @type {ExtractOptions} */
  const opt = {
    ...matrixCliDefaults(resolve(here, '..', 'out', 'reference')),
    chrome: process.env.CHROME ?? defaultChrome() ?? '',
    caseRoot: corpusRoot,
    caseRootExplicit: false,
    concurrency: Math.min(4, Math.max(1, availableParallelism())),
    timeout: 30000,
  };
  const setters = {
    ...matrixSetters(opt),
    '--chrome': (v) => {
      opt.chrome = v;
    },
    '--case-root': (v) => {
      opt.caseRoot = resolve(v);
      opt.caseRootExplicit = true;
    },
    '--concurrency': (v) => {
      opt.concurrency = Number(v);
    },
    '--timeout': (v) => {
      opt.timeout = Number(v);
    },
  };
  try {
    parseCli(argv, opt, setters);
    validateOptions(opt);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  return opt;
}

/**
 * @param {ExtractOptions} opt
 * @returns {void}
 */
function validateOptions(opt) {
  validateMatrixCli(opt);
  if (!Number.isInteger(opt.concurrency) || opt.concurrency < 1) {
    throw new Error('--concurrency 必须是正整数');
  }
  if (!Number.isInteger(opt.timeout) || opt.timeout < 1000) {
    throw new Error('--timeout 必须是不少于 1000 的整数（毫秒）');
  }
  if (!opt.chrome || !existsSync(opt.chrome)) {
    throw new Error(`找不到 Chromium：${opt.chrome}（用 --chrome 或 CHROME 指定）`);
  }
}

/** @returns {string | undefined} */
function defaultChrome() {
  const candidates =
    process.platform === 'win32'
      ? [
          'C:/Program Files/Google/Chrome/Application/chrome.exe',
          'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
        ]
      : process.platform === 'darwin'
        ? ['/Applications/Google Chrome.app/Contents/MacOS/Google Chrome']
        : ['/usr/bin/google-chrome', '/usr/bin/chromium', '/usr/bin/chromium-browser'];
  return candidates.find((c) => existsSync(c));
}

/**
 * 启动无头 Chromium，返回浏览器级 WebSocket 地址与进程。
 * @param {string} chrome
 * @param {number} timeoutMs
 * @returns {Promise<{ proc: import('node:child_process').ChildProcess, wsUrl: string, profile: string }>}
 */
export async function launch(chrome, timeoutMs) {
  const profile = mkdtempSync(join(tmpdir(), 'fl-chrome-'));
  const proc = spawn(
    chrome,
    [
      '--headless=new',
      '--remote-debugging-port=0',
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      '--disable-gpu',
      '--hide-scrollbars',
      '--font-render-hinting=none',
      '--allow-file-access-from-files',
      'about:blank',
    ],
    { stdio: ['ignore', 'ignore', 'pipe'] },
  );
  const wsUrl = await new Promise((ok, fail) => {
    let buf = '';
    const timer = setTimeout(
      () => fail(new Error(`Chromium ${Math.round(timeoutMs / 1000)} 秒内没有给出调试地址：\n${buf}`)),
      timeoutMs,
    );
    proc.stderr.on('data', (d) => {
      buf += d;
      const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) {
        clearTimeout(timer);
        ok(m[1]);
      }
    });
    proc.on('exit', (code) => {
      clearTimeout(timer);
      fail(new Error(`Chromium 提前退出（${code}）：\n${buf}`));
    });
  });
  return { proc, wsUrl, profile };
}

/** 极简 CDP 客户端（flatten 会话，支持超时、断连清理与事件监听）。 */
export class Cdp {
  /** @param {WebSocket} ws @param {number} defaultTimeoutMs */
  constructor(ws, defaultTimeoutMs) {
    this.ws = ws;
    this.defaultTimeoutMs = defaultTimeoutMs;
    this.nextId = 1;
    this.closed = false;
    /** @type {Map<number, {ok: Function, fail: Function, timer: ReturnType<typeof setTimeout>}>} */
    this.pending = new Map();
    /** @type {Array<{method: string, sessionId?: string, ok: Function, fail: Function, timer: ReturnType<typeof setTimeout>}>} */
    this.waiters = [];
    /** @type {Array<{method: string, sessionId?: string, handler: Function}>} */
    this.listeners = [];

    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id !== undefined) {
        const p = this.pending.get(msg.id);
        if (!p) return;
        this.pending.delete(msg.id);
        clearTimeout(p.timer);
        if (msg.error) p.fail(new Error(`${msg.error.message}（${msg.error.code}）`));
        else p.ok(msg.result);
        return;
      }
      this.waiters = this.waiters.filter((w) => {
        if (w.method === msg.method && (w.sessionId === undefined || w.sessionId === msg.sessionId)) {
          clearTimeout(w.timer);
          w.ok(msg.params);
          return false;
        }
        return true;
      });
      for (const l of this.listeners) {
        if (l.method === msg.method && (l.sessionId === undefined || l.sessionId === msg.sessionId)) {
          l.handler(msg.params);
        }
      }
    });

    const failAll = (reason) => {
      if (this.closed) return;
      this.closed = true;
      const err = new Error(reason);
      for (const p of this.pending.values()) {
        clearTimeout(p.timer);
        p.fail(err);
      }
      this.pending.clear();
      for (const w of this.waiters) {
        clearTimeout(w.timer);
        w.fail(err);
      }
      this.waiters = [];
      this.listeners = [];
    };

    ws.addEventListener('close', () => failAll('CDP WebSocket 连接已关闭'));
    ws.addEventListener('error', () => failAll('CDP WebSocket 连接出错'));
  }

  /** @param {string} url @param {number} defaultTimeoutMs @returns {Promise<Cdp>} */
  static async connect(url, defaultTimeoutMs) {
    const ws = new WebSocket(url);
    await new Promise((ok, fail) => {
      const timer = setTimeout(() => fail(new Error(`连接 ${url} 超时`)), defaultTimeoutMs);
      ws.addEventListener(
        'open',
        () => {
          clearTimeout(timer);
          ok();
        },
        { once: true },
      );
      ws.addEventListener(
        'error',
        () => {
          clearTimeout(timer);
          fail(new Error(`连不上 ${url}`));
        },
        { once: true },
      );
    });
    return new Cdp(ws, defaultTimeoutMs);
  }

  /** @param {string} method @param {object} [params] @param {string} [sessionId] @param {number} [timeoutMs] */
  send(method, params, sessionId, timeoutMs = this.defaultTimeoutMs) {
    if (this.closed) return Promise.reject(new Error(`CDP 已关闭，无法调用 ${method}`));
    const id = this.nextId++;
    const payloadParams = params ?? {};
    return new Promise((ok, fail) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        fail(new Error(`CDP 调用 ${method} 超时（${timeoutMs}ms）`));
      }, timeoutMs);
      this.pending.set(id, { ok, fail, timer });
      try {
        this.ws.send(JSON.stringify({ id, method, params: payloadParams, sessionId }));
      } catch (e) {
        clearTimeout(timer);
        this.pending.delete(id);
        fail(e);
      }
    });
  }

  /** @param {string} method @param {string} [sessionId] @param {number} [timeoutMs] */
  once(method, sessionId, timeoutMs = this.defaultTimeoutMs) {
    if (this.closed) return Promise.reject(new Error(`CDP 已关闭，无法等待 ${method}`));
    return new Promise((ok, fail) => {
      const entry = { method, sessionId, ok, fail, timer: null };
      entry.timer = setTimeout(() => {
        this.waiters = this.waiters.filter((w) => w !== entry);
        fail(new Error(`等待 CDP 事件 ${method} 超时（${timeoutMs}ms）`));
      }, timeoutMs);
      this.waiters.push(entry);
    });
  }

  /** @param {string} method @param {string | undefined} sessionId @param {Function} handler @returns {() => void} */
  on(method, sessionId, handler) {
    const entry = { method, sessionId, handler };
    this.listeners.push(entry);
    return () => {
      this.listeners = this.listeners.filter((l) => l !== entry);
    };
  }
}

const FONT_CHECK_SKIP_TAGS = new Set(['head', 'script', 'style', 'title', 'template', 'noscript', 'meta', 'link']);

/**
 * 收集页面里每个可见元素及伪元素（::before / ::after / ::marker）实际用到的平台字体；返回不在锁定集里的。
 * 任何节点的字体查询出错都直接抛出（判用例失败）：查不到不等于没用系统字体，宁可红。
 * @param {Pick<Cdp, 'send'>} cdp
 * @param {string} sid
 * @returns {Promise<string[]>}
 */
export async function unlockedFonts(cdp, sid) {
  const { root } = await cdp.send('DOM.getDocument', { depth: -1, pierce: true }, sid);
  /** @type {number[]} */
  const ids = [];
  const visit = (n) => {
    const name = (n.localName ?? '').toLowerCase();
    if (FONT_CHECK_SKIP_TAGS.has(name)) return;
    if (n.nodeType === 1 && n.nodeId > 0) {
      ids.push(n.nodeId);
    }
    for (const p of n.pseudoElements ?? []) visit(p);
    for (const sr of n.shadowRoots ?? []) visit(sr);
    for (const c of n.children ?? []) visit(c);
  };
  visit(root);

  const bad = new Set();
  const BATCH_SIZE = 64;
  for (let i = 0; i < ids.length; i += BATCH_SIZE) {
    const batch = ids.slice(i, i + BATCH_SIZE);
    const results = await Promise.all(
      batch.map((nodeId) =>
        cdp.send('CSS.getPlatformFontsForNode', { nodeId }, sid).catch((e) => {
          throw new Error(
            `字体检查失败：节点 ${nodeId} 查询平台字体出错（${e instanceof Error ? e.message : String(e)}）`,
          );
        }),
      ),
    );
    for (const { fonts } of results) {
      for (const f of fonts ?? []) {
        if (!f.isCustomFont && (f.glyphCount ?? 1) > 0) bad.add(f.familyName);
      }
    }
  }
  return [...bad].sort((a, b) => a.localeCompare(b));
}

/**
 * 导航并等待 load 事件。先挂上 load 等待再导航；导航失败时 load 等待仍会按超时 reject，
 * 用 Promise.all 同时接住两者，避免出现无人处理的 rejection 让 Node 进程退出。
 * @param {Pick<Cdp, 'send' | 'once'>} cdp
 * @param {string} sid
 * @param {string} url
 * @returns {Promise<void>}
 */
export async function navigateAndWaitLoad(cdp, sid, url) {
  const loaded = cdp.once('Page.loadEventFired', sid);
  const navigated = cdp.send('Page.navigate', { url }, sid).then((r) => {
    if (r?.errorText) throw new Error(`导航失败：${r.errorText}`);
  });
  await Promise.all([navigated, loaded]);
}

/**
 * @typedef {{
 *   engine: string,
 *   variant: string,
 *   injectScript: string,
 *   out: string,
 *   vw: number,
 *   vh: number,
 *   dpr: number,
 * }} ExtractContext
 */

/**
 * 字体守卫：任何字体加载失败或回退到系统字体即抛错。
 * @param {Cdp} cdp
 * @param {string} sid
 * @returns {Promise<void>}
 */
async function assertLockedFonts(cdp, sid) {
  const fontState = await cdp.send(
    'Runtime.evaluate',
    { expression: FONT_ERRORS_JS, awaitPromise: true, returnByValue: true },
    sid,
  );
  if (fontState.exceptionDetails) throw new Error(`字体状态查询异常：${fontState.exceptionDetails.text}`);
  const fontErrors = fontState.result?.value ?? [];
  const unlocked = await unlockedFonts(cdp, sid);
  if (fontErrors.length || unlocked.length) {
    throw new Error(
      `字体不确定：加载失败 [${fontErrors.join(', ')}]；回退到系统字体 [${unlocked.join(', ')}]。先跑 node conformance/fonts/fetch_fonts.mjs，并检查用例的 font-family。`,
    );
  }
}

/**
 * 求值页面表达式（等 Promise），异常即抛错。
 * @param {Cdp} cdp
 * @param {string} sid
 * @param {string} expression
 * @param {string} what 写进错误信息
 * @returns {Promise<unknown>}
 */
async function evaluateOrThrow(cdp, sid, expression, what) {
  const r = await cdp.send('Runtime.evaluate', { expression, awaitPromise: true, returnByValue: true }, sid);
  if (r.exceptionDetails) {
    const desc = r.exceptionDetails.exception?.description ?? r.exceptionDetails.text;
    throw new Error(`${what}失败：${desc}`);
  }
  return r.result?.value;
}

/**
 * 导出当前页面状态的 L1 树与 L2 截图：先等字体就绪与两帧，再过字体守卫。
 * @param {Cdp} cdp
 * @param {string} sid
 * @param {string} caseId
 * @param {string} variant 本次快照的 variant（交互步骤带步号后缀）
 * @param {ExtractContext} ctx
 * @returns {Promise<{ dump: object, png: Buffer }>}
 */
async function snapshot(cdp, sid, caseId, variant, ctx) {
  await evaluateOrThrow(cdp, sid, SETTLE_JS, '等待布局稳定');
  await assertLockedFonts(cdp, sid);
  const tree = await cdp.send('Runtime.evaluate', { expression: EXTRACT_JS, returnByValue: true }, sid);
  if (tree.exceptionDetails) throw new Error(`提取脚本异常：${tree.exceptionDetails.text}`);
  const dump = buildDump({ ...ctx, caseId, variant }, JSON.parse(tree.result.value));
  const shot = await cdp.send('Page.captureScreenshot', { format: 'png' }, sid);
  return { dump, png: Buffer.from(shot.data, 'base64') };
}

/**
 * 提取单个用例的 L1 JSON 与 L2 PNG；有交互步骤时逐步执行，每步后再导出一次。
 * 全部状态都成功才写出（任何一步失败，该用例不留下部分参考答案）。
 * @param {Cdp} cdp
 * @param {string} file
 * @param {string} caseId 由 caseIdFor 解析好的 case_id
 * @param {ExtractContext} ctx
 * @returns {Promise<string>}
 */
async function extractCase(cdp, file, caseId, ctx) {
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  /** @type {() => void} */
  let offFetch = () => {};
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      cdp.send('DOM.enable', {}, sid),
      cdp.send('CSS.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*://*' }] }, sid),
      cdp.send(
        'Emulation.setDeviceMetricsOverride',
        { width: ctx.vw, height: ctx.vh, deviceScaleFactor: ctx.dpr, mobile: false },
        sid,
      ),
      cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: ctx.injectScript }, sid),
    ]);

    /** @type {string[]} */
    const blockedUrls = [];
    offFetch = cdp.on('Fetch.requestPaused', sid, (params) => {
      const url = params.request?.url ?? '';
      if (ALLOWED_LOCAL_SCHEMES.test(url)) {
        cdp.send('Fetch.continueRequest', { requestId: params.requestId }, sid).catch(() => {});
        return;
      }
      blockedUrls.push(url || 'unknown');
      cdp
        .send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sid)
        .catch(() => {});
    });

    await navigateAndWaitLoad(cdp, sid, pathToFileURL(file).href);
    assertNoBlockedRequests(blockedUrls, 'load 前');

    const blocks = /** @type {string[]} */ (await evaluateOrThrow(cdp, sid, STEPS_SOURCE_JS, '读取交互步骤'));
    const steps = parseStepBlocks(blocks);
    const shots = [await snapshot(cdp, sid, caseId, stepVariantId(ctx.variant, 0), ctx)];
    for (let k = 1; k <= steps.length; k++) {
      await evaluateOrThrow(cdp, sid, buildStepExecJs(steps[k - 1]), `交互步骤 ${k}（${steps[k - 1].action}）`);
      assertNoBlockedRequests(blockedUrls, `交互步骤 ${k} 后`);
      shots.push(await snapshot(cdp, sid, caseId, stepVariantId(ctx.variant, k), ctx));
    }
    // load 之后（字体加载、脚本定时器等）发出的外网请求：提取结束、写出参考答案前再查一次。
    assertNoBlockedRequests(blockedUrls, 'load 后');
    const outBases = shots.map(({ dump, png }) => writeReference(ctx.out, dump, png));
    const stepNote = steps.length > 0 ? `（初始态 + ${steps.length} 步交互）` : '';
    return `✓ ${caseId} → ${relative(process.cwd(), outBases[0])}.json${stepNote}`;
  } finally {
    offFetch();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  /** @type {string[]} */
  let cases = [];
  try {
    cases = collectCases(opt.inputs);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  if (cases.length === 0) usage('没有找到任何 .html 用例');
  const { vw, vh, variant } = matrixVariant(opt);
  const injectScript = buildMatrixInjectScript(opt);
  const { proc, wsUrl, profile } = await launch(opt.chrome, opt.timeout);
  /** @type {Array<{ ok: boolean, message: string }>} */
  const results = new Array(cases.length);
  let failures = 0;

  try {
    const cdp = await Cdp.connect(wsUrl, opt.timeout);
    const { product } = await cdp.send('Browser.getVersion');
    const engine = `chromium/${product.split('/')[1] ?? product}`;
    /** @type {ExtractContext} */
    const ctx = { engine, variant, injectScript, out: opt.out, vw, vh, dpr: opt.dpr };

    let nextIndex = 0;
    const worker = async () => {
      while (true) {
        const index = nextIndex++;
        if (index >= cases.length) return;
        const file = cases[index];
        let caseId = file;
        try {
          caseId = caseIdFor(file, opt);
          const message = await extractCase(cdp, file, caseId, ctx);
          results[index] = { ok: true, message };
        } catch (e) {
          failures++;
          results[index] = { ok: false, message: `✗ ${caseId}：${e instanceof Error ? e.message : String(e)}` };
        }
      }
    };

    const poolSize = Math.min(opt.concurrency, cases.length);
    await Promise.all(Array.from({ length: poolSize }, worker));
    cdp.ws.close();
  } finally {
    proc.kill();
    await new Promise((ok) => (proc.exitCode !== null ? ok() : proc.once('exit', ok)));
    try {
      rmSync(profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁；临时目录留给系统清理，不影响结果。
    }
  }

  for (const r of results) {
    if (!r) continue;
    if (r.ok) console.log(r.message);
    else console.error(r.message);
  }
  console.log(`${cases.length - failures}/${cases.length} 个用例成功（variant ${variant}）`);
  process.exit(failures ? 1 : 0);
}

/**
 * 本模块是否作为入口脚本运行（被测试 import 时只导出函数、不跑 main）。
 * 两边都取 realpath，Windows 上再忽略大小写，避免盘符 / 符号链接差异导致 main 被静默跳过。
 * @returns {boolean}
 */
function isEntryPoint() {
  if (!process.argv[1]) return false;
  /** @param {string} p @returns {string} */
  const norm = (p) => {
    const real = realpathSync(p);
    return process.platform === 'win32' ? real.toLowerCase() : real;
  };
  return norm(resolve(process.argv[1])) === norm(fileURLToPath(import.meta.url));
}

if (isEntryPoint()) {
  await main();
}
