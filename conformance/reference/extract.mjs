#!/usr/bin/env node
// 参考端提取器：用无头 Chromium（Chrome / Edge）渲染用例，导出 L1 布局树（fl-tree/1）和 L2 截图。
// 只用 Node 内置模块（Node ≥ 22），经 --remote-debugging-pipe 直连 Chrome DevTools Protocol。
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
// - 交互步骤声明非法、找不到目标元素或目标类型不符；
// - 页面有没有确定静止状态的动画（无限动画、暂停在中途的动画），或结算后页面一直不静止。
// 页面脚本跑在参考端虚拟时钟上（script_clock.mjs）：load 后与每个交互步骤后按引擎同一语义结算定时器，
// 再把有限动画播完、等真实时间来源落定，取 Chromium 的静止状态；与真实时间无关，同一输入每次取样的状态相同。
// 时区固定为 UTC（与引擎垫片一致：本地时间按 UTC 解释）。
import { spawn } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { dirname, join, relative, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  ALLOWED_LOCAL_SCHEMES,
  EXTRACT_JS,
  FONT_ERRORS_JS,
  PRIMARY_FONT_ERRORS_JS,
  assertNoBlockedRequests,
  buildDump,
  caseIdFor,
  collectCases,
  isEntryPoint,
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
import { LOCKED_STYLESHEET, preloadExpression } from './preload_fonts.mjs';
import { buildMatrixInjectScript } from './matrix_inject.mjs';
import { ANIMATIONS_JS, buildScriptClockInjectScript, settleScriptClock } from './script_clock.mjs';
import { SETTLE_JS, STEPS_SOURCE_JS, buildStepExecJs, parseStepBlocks, runStepsFrom, stepVariantId } from './steps.mjs';

// 公共部分已移到 common.mjs；这里再导出，保持原有导入路径可用。
export { EXTRACT_JS, assertNoBlockedRequests, caseIdFor, resolveCaseId };

const here = dirname(fileURLToPath(import.meta.url));
const SCRIPT_CLOCK_INJECT = buildScriptClockInjectScript();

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
 * CDP 管道传输（--remote-debugging-pipe：fd 3 写命令、fd 4 读结果，消息以 NUL 分隔）。
 * 不走 WebSocket：Node 内置 WebSocket（undici）对 permessage-deflate 解压后的单条消息硬限 4 MiB，
 * Chromium 又总会协商压缩，大页面的 DOM.getDocument / 提取结果一超就断连；管道没有这个上限。
 * 只实现 Cdp 用到的 WebSocket 子集：send / close 与 message、close、error 事件。
 */
export class PipeTransport extends EventTarget {
  /** @param {import('node:stream').Writable} out @param {import('node:stream').Readable} input */
  constructor(out, input) {
    super();
    this.out = out;
    /** @type {Buffer[]} */
    this.parts = [];
    input.on('data', (/** @type {Buffer} */ chunk) => {
      let start = 0;
      for (;;) {
        const end = chunk.indexOf(0, start);
        if (end < 0) break;
        this.parts.push(chunk.subarray(start, end));
        const data = Buffer.concat(this.parts).toString('utf8');
        this.parts = [];
        this.dispatchEvent(new MessageEvent('message', { data }));
        start = end + 1;
      }
      if (start < chunk.length) this.parts.push(chunk.subarray(start));
    });
    input.on('close', () => this.dispatchEvent(new Event('close')));
    input.on('error', () => this.dispatchEvent(new Event('error')));
    out.on('error', () => this.dispatchEvent(new Event('error')));
  }

  /** @param {string} text @returns {void} */
  send(text) {
    this.out.write(`${text}\0`);
  }

  /** @returns {void} */
  close() {
    this.out.end();
  }
}

/**
 * launch 的选项。
 * @typedef {object} LaunchOptions
 * @property {number} [deviceScaleFactor] 给出时以 --force-device-scale-factor 固定整个浏览器的原生设备像素比。
 *   参考提取每次只跑一个 dpr，必须给出（#41，见 assertNativeMetrics）。
 */

/**
 * 启动无头 Chromium，返回进程与 CDP 管道传输（首条命令有回应才算就绪）。
 * 启动失败（spawn 出错、提前退出、超时）时杀掉子进程并删掉临时用户目录再抛错。
 * @param {string} chrome
 * @param {number} timeoutMs
 * @param {LaunchOptions} [options]
 * @returns {Promise<{ proc: import('node:child_process').ChildProcess, transport: PipeTransport, profile: string }>}
 */
export async function launch(chrome, timeoutMs, options = {}) {
  const { deviceScaleFactor } = options;
  if (deviceScaleFactor !== undefined && !(Number.isFinite(deviceScaleFactor) && deviceScaleFactor > 0)) {
    throw new Error(`deviceScaleFactor 必须是有限正数：${deviceScaleFactor}`);
  }
  const profile = mkdtempSync(join(tmpdir(), 'fl-chrome-'));
  const proc = spawn(
    chrome,
    [
      '--headless=new',
      '--remote-debugging-pipe',
      `--user-data-dir=${profile}`,
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-extensions',
      '--disable-gpu',
      '--hide-scrollbars',
      '--font-render-hinting=none',
      '--allow-file-access-from-files',
      // Windows 上以管理员身份运行时，完整版 Chrome 会经 Shell「降权」重新启动自己（RunDeElevated），
      // 新进程不继承 fd 3 / 4，--remote-debugging-pipe 管道断开、启动进程立即以 0 退出。
      // chrome-headless-shell 不降权；其它平台不认识这个开关，忽略。
      '--do-not-de-elevate',
      ...(deviceScaleFactor === undefined ? [] : [`--force-device-scale-factor=${deviceScaleFactor}`]),
      'about:blank',
    ],
    { stdio: ['ignore', 'ignore', 'pipe', 'pipe', 'pipe'] },
  );
  let stderr = '';
  proc.stderr?.on('data', (d) => {
    stderr = (stderr + d).slice(-8192);
  });
  const toChrome = /** @type {import('node:stream').Writable} */ (proc.stdio[3]);
  const fromChrome = /** @type {import('node:stream').Readable} */ (proc.stdio[4]);
  const transport = new PipeTransport(toChrome, fromChrome);
  try {
    await new Promise((ok, fail) => {
      const done = (/** @type {Error | null} */ err) => {
        clearTimeout(timer);
        proc.off('exit', onExit);
        proc.off('error', onError);
        transport.removeEventListener('message', onMessage);
        if (err) fail(err);
        else ok(undefined);
      };
      const timer = setTimeout(
        () => done(new Error(`Chromium ${Math.round(timeoutMs / 1000)} 秒内没有就绪：\n${stderr}`)),
        timeoutMs,
      );
      const onExit = (/** @type {number | null} */ code) => done(new Error(`Chromium 提前退出（${code}）：\n${stderr}`));
      const onError = (/** @type {Error} */ e) => done(new Error(`启动 Chromium 失败（${chrome}）：${e.message}`));
      const onMessage = () => done(null);
      proc.once('exit', onExit);
      proc.once('error', onError);
      transport.addEventListener('message', onMessage);
      // id 0 不会和 Cdp 的请求冲突（Cdp 从 1 开始编号），回应只用来确认管道已就绪。
      transport.send(JSON.stringify({ id: 0, method: 'Browser.getVersion' }));
    });
  } catch (e) {
    proc.kill();
    try {
      rmSync(profile, { recursive: true, force: true });
    } catch {
      // Chromium 可能还没释放文件锁；临时目录留给系统清理。
    }
    throw e;
  }
  return { proc, transport, profile };
}

/** 极简 CDP 客户端（flatten 会话，支持超时、断连清理与事件监听）。 */
export class Cdp {
  /** @param {PipeTransport} ws @param {number} defaultTimeoutMs */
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

    ws.addEventListener('close', () => failAll('CDP 管道已关闭'));
    ws.addEventListener('error', () => failAll('CDP 管道出错'));
  }

  /**
   * 包装 launch() 返回的管道传输。
   * @param {PipeTransport} transport
   * @param {number} defaultTimeoutMs
   * @returns {Promise<Cdp>}
   */
  static async connect(transport, defaultTimeoutMs) {
    if (!(transport instanceof PipeTransport)) {
      throw new TypeError('Cdp.connect 需要 launch() 返回的 transport（参考端已改走 --remote-debugging-pipe）');
    }
    return new Cdp(transport, defaultTimeoutMs);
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
 *   hostRowGroups?: string,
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
  const primary = /** @type {string[]} */ (await evaluateOrThrow(cdp, sid, PRIMARY_FONT_ERRORS_JS, '检查行盒主字体'));
  if (fontErrors.length || unlocked.length || primary.length) {
    throw new Error(
      `字体不确定：加载失败 [${fontErrors.join(', ')}]；回退到系统字体 [${unlocked.join(', ')}]；行盒主字体不是锁定字体 [${primary.join(', ')}]。先跑 node conformance/fonts/fetch_fonts.mjs，并检查用例的 font-family。`,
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
 * evaluateString 的选项。
 * @typedef {object} EvaluateStringOptions
 * @property {number} [contextId] 执行上下文（缺省为页面主世界；隔离世界 / iframe 用 Page.createIsolatedWorld 拿到的 id）
 * @property {number} [chunkChars] 大于 0 时按这么多 UTF-16 码元分块取回（结果先暂存在页面全局变量里）。
 *   管道传输没有单条消息上限，一般不需要；留给仍走 WebSocket 的调用方或需要控制单条消息大小的场合。
 * @property {boolean} [awaitPromise] 表达式返回 Promise 时等待其结果（默认 false）
 */

/**
 * 在页面里求值一个返回字符串的表达式（参考端提取、宿主工具共用）。
 * 第 4 个参数是选项对象；为兼容旧调用，也接受一个数字，视为 chunkChars。
 * @param {Pick<Cdp, 'send'>} cdp
 * @param {string} sid
 * @param {string} expression 求值结果必须是字符串
 * @param {EvaluateStringOptions | number} [options]
 * @returns {Promise<string>}
 */
export async function evaluateString(cdp, sid, expression, options = {}) {
  const opt = typeof options === 'number' ? { chunkChars: options } : options;
  const ctx = opt.contextId === undefined ? {} : { contextId: opt.contextId };
  const chunk = opt.chunkChars ?? 0;
  const fail = (/** @type {any} */ r) =>
    new Error(`页面脚本异常：${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
  if (!(chunk > 0)) {
    const r = await cdp.send(
      'Runtime.evaluate',
      { expression, returnByValue: true, awaitPromise: opt.awaitPromise ?? false, ...ctx },
      sid,
    );
    if (r.exceptionDetails) throw fail(r);
    if (typeof r.result?.value !== 'string') throw new TypeError('求值结果不是字符串');
    return r.result.value;
  }
  const key = '__flEvaluateString';
  const head = await cdp.send(
    'Runtime.evaluate',
    {
      expression: `(async () => { const v = await (${expression}); if (typeof v !== 'string') throw new TypeError('求值结果不是字符串'); globalThis.${key} = v; return v.length; })()`,
      returnByValue: true,
      awaitPromise: true,
      ...ctx,
    },
    sid,
  );
  if (head.exceptionDetails) throw fail(head);
  const total = Number(head.result?.value);
  /** @type {string[]} */
  const parts = [];
  try {
    for (let at = 0; at < total; at += chunk) {
      const r = await cdp.send(
        'Runtime.evaluate',
        { expression: `globalThis.${key}.slice(${at}, ${at + chunk})`, returnByValue: true, ...ctx },
        sid,
      );
      if (r.exceptionDetails || typeof r.result?.value !== 'string') throw new Error('分块取回失败');
      parts.push(r.result.value);
    }
  } finally {
    await cdp.send('Runtime.evaluate', { expression: `delete globalThis.${key}`, ...ctx }, sid);
  }
  return parts.join('');
}

/**
 * 在当前文档上新建一个隔离世界，返回其执行上下文。等帧（SETTLE_JS）放在这里跑：
 * 主世界的 requestAnimationFrame 已换成虚拟时钟上的定时器，不会随真实帧触发。
 * @param {Cdp} cdp
 * @param {string} sid
 * @returns {Promise<number>}
 */
async function isolatedContext(cdp, sid) {
  const { frameTree } = await cdp.send('Page.getFrameTree', {}, sid);
  const { executionContextId } = await cdp.send(
    'Page.createIsolatedWorld',
    { frameId: frameTree.frame.id, worldName: 'fl-reference-settle' },
    sid,
  );
  return executionContextId;
}

/**
 * 按引擎语义推进页面虚拟时钟（load 后与每个交互步骤后各一次）。
 * @param {Cdp} cdp
 * @param {string} sid
 * @returns {Promise<void>}
 */
async function settleScripts(cdp, sid) {
  await settleScriptClock((expression) => evaluateOrThrow(cdp, sid, expression, '推进虚拟时钟'));
}

/**
 * 执行第 k 个交互步骤，再按引擎语义结算一次虚拟时钟。
 * @param {Cdp} cdp
 * @param {string} sid
 * @param {import('./steps.mjs').Step} step
 * @param {number} k 步号（从 1 开始，写进错误信息）
 * @returns {Promise<void>}
 */
async function runStep(cdp, sid, step, k) {
  await evaluateOrThrow(cdp, sid, buildStepExecJs(step), `交互步骤 ${k}（${step.action}）`);
  await settleScripts(cdp, sid);
}

/**
 * 导出当前页面状态的 L1 树与 L2 截图：先等字体就绪与两帧（隔离世界里的真实帧），复核没有动画在播放，再过字体守卫。
 * @param {Cdp} cdp
 * @param {string} sid
 * @param {string} caseId
 * @param {string} variant 本次快照的 variant（交互步骤带步号后缀）
 * @param {ExtractContext} ctx
 * @returns {Promise<{ dump: object, png: Buffer }>}
 */
async function snapshot(cdp, sid, caseId, variant, ctx) {
  const contextId = await isolatedContext(cdp, sid);
  const settled = await cdp.send(
    'Runtime.evaluate',
    { expression: SETTLE_JS, awaitPromise: true, returnByValue: true, contextId },
    sid,
  );
  if (settled.exceptionDetails) throw new Error(`等待布局稳定失败：${settled.exceptionDetails.text}`);
  const running = /** @type {string[]} */ (await evaluateOrThrow(cdp, sid, ANIMATIONS_JS, '检查动画'));
  if (running.length > 0) {
    throw new Error(`取样时仍有动画在播放（结算后又出现的动画，没有确定的静止状态）：[${running.join(', ')}]`);
  }
  await assertLockedFonts(cdp, sid);
  const tree = await evaluateString(cdp, sid, EXTRACT_JS);
  const dump = buildDump({ ...ctx, caseId, variant }, JSON.parse(tree));
  await repaintWholeView(cdp, sid, contextId);
  const shot = await cdp.send('Page.captureScreenshot', { format: 'png' }, sid);
  return { dump, png: Buffer.from(shot.data, 'base64') };
}

/**
 * 截图前让整个视图重新绘制一遍，使 L2 只取决于最终的 DOM，与此前经过了哪些帧无关。
 *
 * 合成器按失效区域增量光栅化：没有失效的图块沿用旧像素。字形墨迹会略微伸出行盒，脚本陆续插入、
 * 挪动文本行时，失效区域不一定盖住旧墨迹，旧帧的抗锯齿残点（单个像素差几级灰度）就留在图块里。
 * 原生设备像素比为 2（#41 之后用 --force-device-scale-factor 启动）时实测会出现：
 * 同一个带脚本的用例（dict/mdx/script-clock-time-model）重复提取，L1 相同而 PNG 在几行文字边缘差 4 个像素，
 * 取决于真实时间里渲染了哪些中间帧。多等几帧无济于事（旧像素不会自己失效）。
 * 这里把默认背景色改成透明再撤销覆盖：视图背景变化让根视图整体失效、所有图块重新光栅化，
 * 不引起样式重算与布局；最终背景回到默认值，再等两帧（SETTLE_JS）让重绘落到合成帧上。L1 已在此前导出。
 * @param {Pick<Cdp, 'send'>} cdp
 * @param {string} sid
 * @param {number} contextId 等帧用的隔离世界（见 isolatedContext）
 * @returns {Promise<void>}
 */
export async function repaintWholeView(cdp, sid, contextId) {
  await cdp.send('Emulation.setDefaultBackgroundColorOverride', { color: { r: 0, g: 0, b: 0, a: 0 } }, sid);
  await cdp.send('Emulation.setDefaultBackgroundColorOverride', {}, sid);
  const settled = await cdp.send(
    'Runtime.evaluate',
    { expression: SETTLE_JS, awaitPromise: true, returnByValue: true, contextId },
    sid,
  );
  if (settled.exceptionDetails) throw new Error(`等待整页重绘失败：${settled.exceptionDetails.text}`);
}

/**
 * 新建一个渲染用例的页面目标，每个目标单独开一个窗口（newWindow）。
 * 提取是并发的（--concurrency），若都开成同一窗口里的标签页，只有最后创建 / 激活的那个在前台，
 * 其余标签页 document.visibilityState 为 hidden：hidden 文档不跑 requestAnimationFrame，
 * SETTLE_JS（等两帧）就一直挂到 CDP 超时。单独开窗口后每个页面都是 visible，互不抢前台。
 * 给出 viewport 时把页面内容区（CSS 像素）定成该尺寸，使导航后的文档从首次布局起就是矩阵视口（#41）。
 *
 * Target.createTarget 的 width / height 定的是「窗口」外框，不是内容区：chrome-headless-shell 没有浏览器界面，
 * 两者相同；完整版 Chrome 的 --headless=new 与有界面时走同一套浏览器窗口（标签栏、工具栏、窗框），
 * 内容区要扣掉这部分界面（实测 Linux CfT 158 高度少 143，360x640 得到 360x497）。
 * 所以建窗口后再用 Browser.setContentsSize 直接定内容区大小，由浏览器按自身界面尺寸反推窗口外框，
 * 与具体平台的界面高度无关。此时页面还是 about:blank，用例文档尚未导航，尺寸变化不落在用例的布局上。
 * 窗口有最小宽度的平台（Windows 完整版 Chrome 约 500）内容区仍可能达不到矩阵宽度，交给
 * assertNativeMetrics 判失败，不放过。
 * @param {Pick<Cdp, 'send'>} cdp
 * @param {{ width: number, height: number }} [viewport]
 * @returns {Promise<string>} targetId
 */
export async function createPageTarget(cdp, viewport) {
  const size = viewport ? { width: viewport.width, height: viewport.height } : {};
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank', newWindow: true, ...size });
  if (viewport) {
    const { windowId } = await cdp.send('Browser.getWindowForTarget', { targetId });
    await cdp.send('Browser.setContentsSize', { windowId, ...size });
  }
  return targetId;
}

/** assertNativeMetrics 等待渲染进程收到新视口的上限（毫秒）；只限定等待，不放宽比较。 */
const NATIVE_METRICS_WAIT_MS = 5000;

/**
 * 原生度量守卫（#41）：设备模拟生效之前，页面的设备像素比与视口必须已经等于矩阵取值。
 *
 * Emulation.setDeviceMetricsOverride 对导航后的新文档是异步补发的（新文档可能换渲染进程 / 帧部件，
 * 模拟参数与导航提交走不同的消息通道，先后不定）。若原生度量与模拟值不同，新文档的首次布局可能先按
 * 原生度量完成，模拟随后落地：设备像素比变化即页面缩放变化，全部元素重算样式；视口变化还会改变
 * 媒体查询与视口单位的结果。这次首次布局之后的样式重算让 Chromium 丢掉纵中横在行内的居中偏移
 * （#41 评论里的对照实验），于是参考答案取决于并发时的到达先后。原生度量与模拟值相同时模拟是空操作，
 * 首次布局之后不再有度量变化，结果与时序无关。度量不符直接抛错，不产出参考答案。
 *
 * createPageTarget 的 Browser.setContentsSize 在浏览器端同步改尺寸，但新尺寸经渲染进程的视觉属性消息
 * 异步送达，紧接着的求值可能还读到旧视口（Linux CfT 158 上并发提取偶发 360x497）。所以读取前先在页面里
 * 等到视口等于矩阵取值（由 resize 事件驱动，不轮询），至多 NATIVE_METRICS_WAIT_MS；仍不相等就照常判失败。
 * 等待发生在 about:blank 上、用例文档导航之前，不影响用例的首次布局。
 * @param {Pick<Cdp, 'send'>} cdp
 * @param {string} sid
 * @param {{ vw: number, vh: number, dpr: number }} want
 * @returns {Promise<void>}
 */
export async function assertNativeMetrics(cdp, sid, want) {
  const expression = `new Promise((ok) => {
    const read = () => [devicePixelRatio, innerWidth, innerHeight];
    const hit = () => innerWidth === ${want.vw} && innerHeight === ${want.vh};
    if (hit()) return ok(read());
    const finish = () => { clearTimeout(timer); removeEventListener('resize', onResize); ok(read()); };
    const onResize = () => { if (hit()) finish(); };
    const timer = setTimeout(finish, ${NATIVE_METRICS_WAIT_MS});
    addEventListener('resize', onResize);
  })`;
  const r = await cdp.send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true }, sid);
  if (r.exceptionDetails) throw new Error(`原生度量查询异常：${r.exceptionDetails.text}`);
  const [dpr, vw, vh] = /** @type {number[]} */ (r.result?.value ?? []);
  if (dpr !== want.dpr || vw !== want.vw || vh !== want.vh) {
    throw new Error(
      `原生度量与矩阵不一致：设备像素比 ${dpr}、视口 ${vw}x${vh}，应为 ${want.dpr}、${want.vw}x${want.vh}。` +
        '设备模拟会在首次布局之后才落地，引出与时序有关的样式重算（#41）；' +
        '用 launch(…, { deviceScaleFactor }) 启动浏览器、createPageTarget(cdp, viewport) 建页面。',
    );
  }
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
export async function extractCase(cdp, file, caseId, ctx) {
  const targetId = await createPageTarget(cdp, { width: ctx.vw, height: ctx.vh });
  /** @type {() => void} */
  let offFetch = () => {};
  /** @type {() => void} */
  let offNavigation = () => {};
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    // #41：先确认原生度量已经等于矩阵取值，下面的设备模拟才是空操作（见 assertNativeMetrics）。
    await assertNativeMetrics(cdp, sid, ctx);
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      // 实测（Chromium 160）：不开 Runtime 域时，新文档注入脚本不一定先于子框架里的脚本执行，
      // 子框架脚本就会跑在真实时钟上（见 script_clock.mjs 的 iframe 处理）。
      cdp.send('Runtime.enable', {}, sid),
      // 与引擎垫片一致：本地时间按 UTC 解释，结果与宿主机时区无关。
      cdp.send('Emulation.setTimezoneOverride', { timezoneId: 'UTC' }, sid),
      cdp.send('DOM.enable', {}, sid),
      cdp.send('CSS.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*://*' }] }, sid),
      // #41：并发时别的用例开关窗口会改变本窗口的激活 / 焦点状态，时机与本页布局无关。
      // 焦点模拟让每个页面始终处于串行时的「聚焦且激活」状态，不受其它窗口影响。
      cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sid),
      // 原生度量已与矩阵一致（上面的守卫），这里只是钉住取值，不引起任何度量变化。
      cdp.send(
        'Emulation.setDeviceMetricsOverride',
        { width: ctx.vw, height: ctx.vh, deviceScaleFactor: ctx.dpr, mobile: false },
        sid,
      ),
    ]);
    // 虚拟时钟必须先于矩阵注入与任何页面脚本安装（同一会话按注册顺序执行）。
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: SCRIPT_CLOCK_INJECT }, sid);
    await cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: ctx.injectScript }, sid);

    /** @type {string[]} */
    const blockedUrls = [];
    let preloadError;
    offFetch = cdp.on('Fetch.requestPaused', sid, (params) => {
      const url = params.request?.url ?? '';
      if (ALLOWED_LOCAL_SCHEMES.test(url)) {
        const resume = () => cdp.send('Fetch.continueRequest', { requestId: params.requestId }, sid).catch(() => {});
        if (params.resourceType === 'Stylesheet' && url === LOCKED_STYLESHEET) {
          // 只暂停声明字体的样式表；字体请求和并发的其它文档仍然正常通过。
          void preloadExpression(file).then((expression) => {
            if (expression) return evaluateOrThrow(cdp, sid, expression, '预热锁定字体');
          }).catch((error) => { preloadError = error; }).finally(resume);
        } else {
          void resume();
        }
        return;
      }
      blockedUrls.push(url || 'unknown');
      cdp
        .send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sid)
        .catch(() => {});
    });

    // 仅显式传入结构清单的离线宿主快照启用。常规语料和 WPT 保持原提取流程。
    if (ctx.hostRowGroups !== undefined) {
      const { isOfflineSnapshot, validateGroups } = await import('../hosts/fushi/offline.mjs');
      validateGroups(ctx.hostRowGroups);
      if (!caseId.startsWith('external/') || !isOfflineSnapshot(readFileSync(file, 'utf8'))) {
        throw new Error('结构回放仅适用于离线宿主快照');
      }
      await cdp.send('Network.enable', {}, sid);
      await cdp.send('Network.emulateNetworkConditions', {
        offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0,
      }, sid);
    }
    await navigateAndWaitLoad(cdp, sid, pathToFileURL(file).href);
    // load 之后页面脚本发起的主框架跨文档导航（改 location、提交表单等）：取样的就不再是这个用例，记下判失败。
    // 同文档导航（锚点、history.pushState）不换文档，不算。
    const { frameTree } = await cdp.send('Page.getFrameTree', {}, sid);
    const mainFrameId = frameTree.frame.id;
    offNavigation = cdp.on('Page.frameRequestedNavigation', sid, (params) => {
      if (params.frameId === mainFrameId && params.disposition === 'currentTab') {
        const target = String(params.url ?? '');
        const sameDocument = target.includes('#') && target.split('#')[0] === pathToFileURL(file).href;
        if (!sameDocument) blockedUrls.push(`导航到 ${target}`);
      }
    });
    if (ctx.hostRowGroups !== undefined) {
      const { restoreExpression } = await import('../hosts/fushi/offline.mjs');
      await evaluateOrThrow(cdp, sid, restoreExpression(ctx.hostRowGroups), '恢复宿主直接行');
    }
    if (preloadError) throw preloadError;
    assertNoBlockedRequests(blockedUrls, 'load 前');
    /** @type {Array<{ dump: object, png: Buffer }>} */
    const shots = [];
    /** @type {import('./steps.mjs').Step[]} */
    let steps = [];
    try {
      await settleScripts(cdp, sid);
      const blocks = /** @type {string[]} */ (await evaluateOrThrow(cdp, sid, STEPS_SOURCE_JS, '读取交互步骤'));
      steps = parseStepBlocks(blocks);
      shots.push(await snapshot(cdp, sid, caseId, stepVariantId(ctx.variant, 0), ctx));
      await runStepsFrom(1, steps, shots, async (step, k) => {
        await runStep(cdp, sid, step, k);
        assertNoBlockedRequests(blockedUrls, `交互步骤 ${k} 后`);
        return snapshot(cdp, sid, caseId, stepVariantId(ctx.variant, k), ctx);
      });
    } catch (e) {
      // 外网请求或主框架导航往往让后续求值以别的错误收场（执行上下文被销毁等）；先报根因。
      assertNoBlockedRequests(blockedUrls, '提取过程中');
      throw e;
    }
    // load 之后（字体加载、脚本定时器等）发出的外网请求：提取结束、写出参考答案前再查一次。
    assertNoBlockedRequests(blockedUrls, 'load 后');
    const outBases = shots.map(({ dump, png }) => writeReference(ctx.out, dump, png));
    const stepNote = steps.length > 0 ? `（初始态 + ${steps.length} 步交互）` : '';
    return `✓ ${caseId} → ${relative(process.cwd(), outBases[0])}.json${stepNote}`;
  } finally {
    offFetch();
    offNavigation();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

async function main() {
  const argv = process.argv.slice(2);
  const groupFlag = argv.indexOf('--host-row-groups');
  const hostRowGroups = groupFlag < 0 ? undefined : argv.splice(groupFlag, 2)[1];
  if (groupFlag >= 0 && !hostRowGroups) usage('--host-row-groups 缺少清单');
  const opt = parseArgs(argv);
  /** @type {string[]} */
  let cases = [];
  try {
    cases = collectCases(opt.inputs);
  } catch (e) {
    usage(e instanceof Error ? e.message : String(e));
  }
  if (cases.length === 0) usage('没有找到任何 .html 用例');
  if (hostRowGroups !== undefined && cases.length !== 1) usage('行组清单需要唯一的离线宿主快照');
  const { vw, vh, variant } = matrixVariant(opt);
  const injectScript = buildMatrixInjectScript(opt);
  const { proc, transport, profile } = await launch(opt.chrome, opt.timeout, { deviceScaleFactor: opt.dpr });
  /** @type {Array<{ ok: boolean, message: string }>} */
  const results = new Array(cases.length);
  let failures = 0;

  try {
    const cdp = await Cdp.connect(transport, opt.timeout);
    const { product } = await cdp.send('Browser.getVersion');
    const engine = `chromium/${product.split('/')[1] ?? product}`;
    /** @type {ExtractContext} */
    const ctx = { engine, variant, injectScript, out: opt.out, vw, vh, dpr: opt.dpr, hostRowGroups };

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

if (isEntryPoint(import.meta.url)) {
  await main();
}
