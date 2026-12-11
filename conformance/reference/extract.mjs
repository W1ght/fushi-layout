#!/usr/bin/env node
// 参考端提取器：用无头 Chromium（Chrome / Edge）渲染用例，导出 L1 布局树（fl-tree/1）和 L2 截图。
// 只用 Node 内置模块（Node ≥ 22，内置 WebSocket），直连 Chrome DevTools Protocol。
//
// 用法：
//   node conformance/reference/extract.mjs [--chrome <可执行文件>] [--out <目录>]
//        [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//        [--concurrency 4] [--timeout 30000] [--case-root <目录>]
//        <用例.html | 目录> ...
// 输出：<out>/<case_id 去掉 .html>/<variant>.json 与 .png。
// case_id 是用例相对 --case-root（默认 conformance/corpus）的路径。显式给了 --case-root 时，不在其下的用例判失败；
// 未给时沿用默认规则（语料外用例收进 external/）。输出绝不写到 <out> 之外。
// 库外用例（本地词典、fuzz 工作目录）用 --case-root 指定自己的根。
// 退出码：0 全部成功；1 有用例失败（含字体回退到锁定字体之外或外网请求）；2 用法错误。
//
// 判定为失败的情况（宁可红，不出不可信的参考答案）：
// - 页面里任何元素或伪元素（::before / ::after / ::marker）用到了非 @font-face 锁定字体；
// - 任何受检节点的平台字体查询出错（查不到不等于没用系统字体）；
// - 字体加载失败；
// - 页面尝试发起 http/https 外网请求（load 前后均检查，直到写出参考答案前）。
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { availableParallelism, tmpdir } from 'node:os';
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const corpusRoot = resolve(here, '..', 'corpus');
const LINE_HEIGHT_RE = /^(normal|\d+(?:\.\d+)?(?:px|em|rem|%|lh|rlh)?)$/;

/**
 * @returns {{
 *   chrome: string,
 *   out: string,
 *   caseRoot: string,
 *   caseRootExplicit: boolean,
 *   viewport: string,
 *   dpr: number,
 *   fontSize: number,
 *   lineHeight: string,
 *   concurrency: number,
 *   timeout: number,
 *   inputs: string[]
 * }}
 */
function parseArgs(argv) {
  const opt = {
    chrome: process.env.CHROME ?? defaultChrome(),
    out: resolve(here, '..', 'out', 'reference'),
    caseRoot: corpusRoot,
    caseRootExplicit: false,
    viewport: '360x640',
    dpr: 2,
    fontSize: 16,
    lineHeight: 'normal',
    concurrency: Math.min(4, Math.max(1, availableParallelism())),
    timeout: 30000,
    inputs: [],
  };
  const setters = {
    '--chrome': (v) => {
      opt.chrome = v;
    },
    '--out': (v) => {
      opt.out = resolve(v);
    },
    '--case-root': (v) => {
      opt.caseRoot = resolve(v);
      opt.caseRootExplicit = true;
    },
    '--viewport': (v) => {
      opt.viewport = v;
    },
    '--dpr': (v) => {
      opt.dpr = Number(v);
    },
    '--font-size': (v) => {
      opt.fontSize = Number(v);
    },
    '--line-height': (v) => {
      opt.lineHeight = v;
    },
    '--concurrency': (v) => {
      opt.concurrency = Number(v);
    },
    '--timeout': (v) => {
      opt.timeout = Number(v);
    },
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a in setters) {
      if (i + 1 >= argv.length) usage(`${a} 缺参数`);
      setters[a](argv[++i]);
    } else if (a.startsWith('--')) {
      usage(`未知参数 ${a}`);
    } else {
      opt.inputs.push(resolve(a));
    }
  }
  validateOptions(opt);
  return opt;
}

function validateOptions(opt) {
  if (!/^\d+x\d+$/.test(opt.viewport)) usage('--viewport 形如 360x640');
  const [vw, vh] = opt.viewport.split('x').map(Number);
  if (vw <= 0 || vh <= 0) usage('--viewport 宽高必须是正整数');
  if (!Number.isFinite(opt.dpr) || opt.dpr <= 0) usage('--dpr 必须是有限正数');
  if (!Number.isFinite(opt.fontSize) || opt.fontSize <= 0) usage('--font-size 必须是有限正数');
  if (!isValidLineHeight(opt.lineHeight)) {
    usage(`--line-height 非法：${opt.lineHeight}（应为 normal 或正数/合法长度值）`);
  }
  if (!Number.isInteger(opt.concurrency) || opt.concurrency < 1) {
    usage('--concurrency 必须是正整数');
  }
  if (!Number.isInteger(opt.timeout) || opt.timeout < 1000) {
    usage('--timeout 必须是不少于 1000 的整数（毫秒）');
  }
  if (opt.inputs.length === 0) opt.inputs.push(join(corpusRoot, 'smoke'));
  if (!opt.chrome || !existsSync(opt.chrome)) {
    usage(`找不到 Chromium：${opt.chrome}（用 --chrome 或 CHROME 指定）`);
  }
}

/** @param {string} v @returns {boolean} */
function isValidLineHeight(v) {
  if (!LINE_HEIGHT_RE.test(v)) return false;
  return v === 'normal' || Number.parseFloat(v) > 0;
}

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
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

/** @param {string[]} inputs @returns {string[]} */
function collectCases(inputs) {
  /** @type {string[]} */
  const out = [];
  const walk = (p) => {
    if (!existsSync(p)) usage(`找不到输入路径：${p}`);
    if (statSync(p).isDirectory()) {
      for (const name of readdirSync(p).sort()) walk(join(p, name));
    } else if (p.endsWith('.html')) {
      out.push(p);
    }
  };
  inputs.forEach(walk);
  return out;
}

/**
 * 为用例生成安全的相对 case_id（位于 corpusRoot 之外的外部用例收进 external/，防止写出越界）。
 * 语料内用例取相对 corpus/ 的路径；外部用例取「文件名 + 文件内容 sha256 前 8 位」，
 * 只依赖文件内容，不依赖绝对路径，跨机器、跨检出位置稳定。
 * @param {string} file
 * @param {string} [root] 语料根目录（默认 conformance/corpus）
 * @returns {string}
 */
export function resolveCaseId(file, root = corpusRoot) {
  const rel = relative(root, file);
  const insideCorpus = rel !== '' && !rel.startsWith('..') && !isAbsolute(rel);
  if (insideCorpus) {
    return rel.split(sep).join('/');
  }
  const hash = createHash('sha256').update(readFileSync(file)).digest('hex').slice(0, 8);
  const stem = basename(file, '.html').replace(/[^A-Za-z0-9._-]/g, '_') || 'case';
  return `external/${stem}-${hash}.html`;
}

/**
 * 按选项解析 case_id：显式给了 --case-root 时，用例必须位于其下（否则判失败，由调用方记为该用例失败）；
 * 未给时沿用 resolveCaseId 的默认规则（语料外用例收进 external/）。
 * @param {string} file
 * @param {{ caseRoot: string, caseRootExplicit: boolean }} opt
 * @returns {string}
 */
export function caseIdFor(file, opt) {
  if (!opt.caseRootExplicit) return resolveCaseId(file, opt.caseRoot);
  const rel = relative(opt.caseRoot, file);
  if (rel === '' || rel.startsWith('..') || isAbsolute(rel)) {
    throw new Error('用例不在 --case-root 之下');
  }
  return rel.split(sep).join('/');
}

/** 启动无头 Chromium，返回浏览器级 WebSocket 地址与进程。 */
async function launch(chrome, timeoutMs) {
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

// 在页面里执行：遍历 DOM，导出 fl-tree/1 的 BoxNode。规则须与 crates/fl_tree 的文档一致。
// 锁定 'und' 根区域设置，确保 UAX #29 字素簇切分不受宿主机系统语言影响。
const EXTRACT_JS = String.raw`(() => {
  const SKIP_TEXT = new Set(['head', 'script', 'style', 'title', 'template', 'noscript']);
  const seg = new Intl.Segmenter('und', { granularity: 'grapheme' });
  const rect = (b) => ({ x: b.x, y: b.y, width: b.width, height: b.height });
  const walk = (el, path, skipText) => {
    const tag = el.tagName.toLowerCase();
    const skip = skipText || SKIP_TEXT.has(tag);
    const node = { path, tag, rect: rect(el.getBoundingClientRect()), texts: [], children: [] };
    let elementIndex = 0;
    el.childNodes.forEach((c, nodeIndex) => {
      if (c.nodeType === Node.TEXT_NODE) {
        if (skip || c.data.length === 0) return;
        const clusters = [];
        for (const s of seg.segment(c.data)) {
          const range = document.createRange();
          range.setStart(c, s.index);
          range.setEnd(c, s.index + s.segment.length);
          clusters.push({ offset: s.index, text: s.segment, rects: [...range.getClientRects()].map(rect) });
        }
        node.texts.push({ node_index: nodeIndex, clusters });
      } else if (c.nodeType === Node.ELEMENT_NODE) {
        node.children.push(walk(c, path === '' ? String(elementIndex) : path + '/' + elementIndex, skip));
        elementIndex++;
      }
    });
    if (node.texts.length === 0) delete node.texts;
    if (node.children.length === 0) delete node.children;
    return node;
  };
  return JSON.stringify(walk(document.documentElement, '', false));
})()`;

/**
 * 构造无 DOM 污染的基准样式注入脚本：通过 adoptedStyleSheets + 最低优先级 @layer 注入矩阵字号与行高。
 * 既不往 <head> 插入额外 <style> 节点（避免偏移 BoxNode.path），又早于内联 <script> 生效。
 * @param {number} fontSize
 * @param {string} lineHeight
 * @returns {string}
 */
function buildBaseStyleScript(fontSize, lineHeight) {
  const css = `@layer __fl_matrix_base { :where(html) { font-size: ${fontSize}px; line-height: ${lineHeight}; } }`;
  return `(() => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(${JSON.stringify(css)});
    document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
  })();`;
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
 * 被拦截的外网请求非空即抛错。load 前后各查一次（load 之后发出的请求同样判红）。
 * @param {readonly string[]} blockedUrls
 * @param {string} stage 检查时机，写进错误信息
 * @returns {void}
 */
export function assertNoBlockedRequests(blockedUrls, stage) {
  if (blockedUrls.length > 0) {
    throw new Error(`禁止外网请求（${stage}）：[${[...new Set(blockedUrls)].join(', ')}]`);
  }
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
 * 提取单个用例的 L1 JSON 与 L2 PNG。
 * @param {Cdp} cdp
 * @param {string} file
 * @param {string} caseId 由 caseIdFor 解析好的 case_id
 * @param {string} engine
 * @param {string} variant
 * @param {{ out: string, dpr: number, fontSize: number, lineHeight: string }} opt
 * @param {number} vw
 * @param {number} vh
 * @returns {Promise<string>}
 */
async function extractCase(cdp, file, caseId, engine, variant, opt, vw, vh) {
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
        { width: vw, height: vh, deviceScaleFactor: opt.dpr, mobile: false },
        sid,
      ),
      cdp.send(
        'Page.addScriptToEvaluateOnNewDocument',
        { source: buildBaseStyleScript(opt.fontSize, opt.lineHeight) },
        sid,
      ),
    ]);

    /** @type {string[]} */
    const blockedUrls = [];
    const ALLOWED_LOCAL_SCHEMES = /^(file:|data:|about:|blob:)/i;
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

    const fontState = await cdp.send(
      'Runtime.evaluate',
      {
        expression: `document.fonts.ready.then(() => [...document.fonts].filter(f => f.status === 'error').map(f => f.family))`,
        awaitPromise: true,
        returnByValue: true,
      },
      sid,
    );
    const fontErrors = fontState.result?.value ?? [];
    const unlocked = await unlockedFonts(cdp, sid);
    if (fontErrors.length || unlocked.length) {
      throw new Error(
        `字体不确定：加载失败 [${fontErrors.join(', ')}]；回退到系统字体 [${unlocked.join(', ')}]。先跑 node conformance/fonts/fetch_fonts.mjs，并检查用例的 font-family。`,
      );
    }

    const tree = await cdp.send('Runtime.evaluate', { expression: EXTRACT_JS, returnByValue: true }, sid);
    if (tree.exceptionDetails) throw new Error(`提取脚本异常：${tree.exceptionDetails.text}`);
    const dump = {
      schema: 'fl-tree/1',
      meta: {
        engine,
        case_id: caseId,
        variant,
        viewport: { width: vw, height: vh },
        device_pixel_ratio: opt.dpr,
      },
      root: JSON.parse(tree.result.value),
    };
    const shot = await cdp.send('Page.captureScreenshot', { format: 'png' }, sid);
    // load 之后（字体加载、脚本定时器等）发出的外网请求：提取结束、写出参考答案前再查一次。
    assertNoBlockedRequests(blockedUrls, 'load 后');
    const outBase = resolve(opt.out, caseId.replace(/\.html$/, ''), variant);
    const relOut = relative(opt.out, outBase);
    if (relOut.startsWith('..') || isAbsolute(relOut)) {
      throw new Error(`输出路径越界：${outBase}`);
    }
    mkdirSync(dirname(outBase), { recursive: true });
    writeFileSync(`${outBase}.json`, JSON.stringify(dump, null, 2) + '\n');
    writeFileSync(`${outBase}.png`, Buffer.from(shot.data, 'base64'));
    return `✓ ${caseId} → ${relative(process.cwd(), outBase)}.json`;
  } finally {
    offFetch();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  const cases = collectCases(opt.inputs);
  if (cases.length === 0) usage('没有找到任何 .html 用例');
  const [vw, vh] = opt.viewport.split('x').map(Number);
  const variant = `w${vw}-h${vh}-dpr${opt.dpr}-f${opt.fontSize}-lh${opt.lineHeight}`;
  const { proc, wsUrl, profile } = await launch(opt.chrome, opt.timeout);
  /** @type {Array<{ ok: boolean, message: string }>} */
  const results = new Array(cases.length);
  let failures = 0;

  try {
    const cdp = await Cdp.connect(wsUrl, opt.timeout);
    const { product } = await cdp.send('Browser.getVersion');
    const engine = `chromium/${product.split('/')[1] ?? product}`;

    let nextIndex = 0;
    const worker = async () => {
      while (true) {
        const index = nextIndex++;
        if (index >= cases.length) return;
        const file = cases[index];
        let caseId = file;
        try {
          caseId = caseIdFor(file, opt);
          const message = await extractCase(cdp, file, caseId, engine, variant, opt, vw, vh);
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
