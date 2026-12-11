#!/usr/bin/env node
// 参考端提取器：用无头 Chromium（Chrome / Edge）渲染用例，导出 L1 布局树（fl-tree/1）和 L2 截图。
// 只用 Node 内置模块（Node ≥ 22，内置 WebSocket），直连 Chrome DevTools Protocol。
//
// 用法：
//   node conformance/reference/extract.mjs [--chrome <可执行文件>] [--out <目录>]
//        [--viewport 360x640] [--dpr 2] [--font-size 16] [--line-height normal]
//        <用例.html | 目录> ...
// 输出：<out>/<case_id 去掉 .html>/<variant>.json 与 .png。
// 退出码：0 全部成功；1 有用例失败（含字体回退到锁定字体之外）；2 用法错误。
//
// 判定为失败的情况（宁可红，不出不可信的参考答案）：
// - 页面里任何文字用到了非 @font-face 锁定字体（CSS.getPlatformFontsForNode 的 isCustomFont=false）；
// - 字体没加载完。
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const corpusRoot = resolve(here, '..', 'corpus');

/** @returns {{chrome: string, out: string, viewport: string, dpr: number, fontSize: number, lineHeight: string, inputs: string[]}} */
function parseArgs(argv) {
  const opt = {
    chrome: process.env.CHROME ?? defaultChrome(),
    out: resolve(here, '..', 'out', 'reference'),
    viewport: '360x640',
    dpr: 2,
    fontSize: 16,
    lineHeight: 'normal',
    inputs: [],
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) usage(`${a} 缺参数`);
      return argv[++i];
    };
    if (a === '--chrome') opt.chrome = next();
    else if (a === '--out') opt.out = resolve(next());
    else if (a === '--viewport') opt.viewport = next();
    else if (a === '--dpr') opt.dpr = Number(next());
    else if (a === '--font-size') opt.fontSize = Number(next());
    else if (a === '--line-height') opt.lineHeight = next();
    else if (a.startsWith('--')) usage(`未知参数 ${a}`);
    else opt.inputs.push(resolve(a));
  }
  if (!/^\d+x\d+$/.test(opt.viewport)) usage('--viewport 形如 360x640');
  if (!(opt.dpr > 0) || !(opt.fontSize > 0)) usage('--dpr / --font-size 必须是正数');
  if (opt.inputs.length === 0) opt.inputs.push(join(corpusRoot, 'smoke'));
  if (!opt.chrome || !existsSync(opt.chrome)) usage(`找不到 Chromium：${opt.chrome}（用 --chrome 或 CHROME 指定）`);
  return opt;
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
    if (statSync(p).isDirectory()) {
      for (const name of readdirSync(p).sort()) walk(join(p, name));
    } else if (p.endsWith('.html')) out.push(p);
  };
  inputs.forEach(walk);
  return out;
}

/** 启动无头 Chromium，返回浏览器级 WebSocket 地址与进程。 */
async function launch(chrome) {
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
    const timer = setTimeout(() => fail(new Error(`Chromium 30 秒内没有给出调试地址：\n${buf}`)), 30000);
    proc.stderr.on('data', (d) => {
      buf += d;
      const m = buf.match(/DevTools listening on (ws:\/\/\S+)/);
      if (m) {
        clearTimeout(timer);
        ok(m[1]);
      }
    });
    proc.on('exit', (code) => fail(new Error(`Chromium 提前退出（${code}）：\n${buf}`)));
  });
  return { proc, wsUrl, profile };
}

/** 极简 CDP 客户端（flatten 会话）。 */
class Cdp {
  /** @param {WebSocket} ws */
  constructor(ws) {
    this.ws = ws;
    this.nextId = 1;
    /** @type {Map<number, {ok: Function, fail: Function}>} */
    this.pending = new Map();
    /** @type {Array<{method: string, sessionId?: string, ok: Function}>} */
    this.waiters = [];
    ws.addEventListener('message', (ev) => {
      const msg = JSON.parse(String(ev.data));
      if (msg.id !== undefined) {
        const p = this.pending.get(msg.id);
        this.pending.delete(msg.id);
        if (msg.error) p?.fail(new Error(`${msg.error.message}（${msg.error.code}）`));
        else p?.ok(msg.result);
        return;
      }
      this.waiters = this.waiters.filter((w) => {
        if (w.method === msg.method && (w.sessionId === undefined || w.sessionId === msg.sessionId)) {
          w.ok(msg.params);
          return false;
        }
        return true;
      });
    });
  }

  /** @param {string} url @returns {Promise<Cdp>} */
  static async connect(url) {
    const ws = new WebSocket(url);
    await new Promise((ok, fail) => {
      ws.addEventListener('open', ok, { once: true });
      ws.addEventListener('error', () => fail(new Error(`连不上 ${url}`)), { once: true });
    });
    return new Cdp(ws);
  }

  /** @param {string} method @param {object} [params] @param {string} [sessionId] */
  send(method, params = {}, sessionId) {
    const id = this.nextId++;
    this.ws.send(JSON.stringify({ id, method, params, sessionId }));
    return new Promise((ok, fail) => this.pending.set(id, { ok, fail }));
  }

  /** @param {string} method @param {string} [sessionId] */
  once(method, sessionId) {
    return new Promise((ok) => this.waiters.push({ method, sessionId, ok }));
  }
}

// 在页面里执行：遍历 DOM，导出 fl-tree/1 的 BoxNode。规则须与 crates/fl_tree 的文档一致。
const EXTRACT_JS = String.raw`(() => {
  const SKIP_TEXT = new Set(['head', 'script', 'style', 'title', 'template', 'noscript']);
  const seg = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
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

/** 收集页面里每个带可见文字的元素实际用到的平台字体；返回不在锁定集里的。 */
async function unlockedFonts(cdp, sid) {
  const { root } = await cdp.send('DOM.getDocument', { depth: -1 }, sid);
  /** @type {number[]} */
  const ids = [];
  const visit = (n, inHead) => {
    const name = (n.localName ?? '').toLowerCase();
    const head = inHead || ['head', 'script', 'style', 'template', 'noscript'].includes(name);
    if (!head && n.nodeType === 1 && (n.children ?? []).some((c) => c.nodeType === 3 && c.nodeValue.trim() !== '')) {
      ids.push(n.nodeId);
    }
    (n.children ?? []).forEach((c) => visit(c, head));
  };
  visit(root, false);
  const bad = new Set();
  for (const nodeId of ids) {
    const { fonts } = await cdp.send('CSS.getPlatformFontsForNode', { nodeId }, sid);
    for (const f of fonts) if (!f.isCustomFont) bad.add(f.familyName);
  }
  return [...bad];
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  const cases = collectCases(opt.inputs);
  const [vw, vh] = opt.viewport.split('x').map(Number);
  const variant = `w${vw}-h${vh}-dpr${opt.dpr}-f${opt.fontSize}-lh${opt.lineHeight}`;
  const { proc, wsUrl, profile } = await launch(opt.chrome);
  let failures = 0;
  try {
    const cdp = await Cdp.connect(wsUrl);
    const { product } = await cdp.send('Browser.getVersion');
    const engine = `chromium/${product.split('/')[1] ?? product}`;
    for (const file of cases) {
      const caseId = relative(corpusRoot, file).split(sep).join('/');
      try {
        const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
        const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
        await cdp.send('Page.enable', {}, sid);
        await cdp.send('DOM.enable', {}, sid);
        await cdp.send('CSS.enable', {}, sid);
        await cdp.send('Emulation.setDeviceMetricsOverride', { width: vw, height: vh, deviceScaleFactor: opt.dpr, mobile: false }, sid);
        // 矩阵里的基准字号与行高作为用户样式表注入（用例自己的样式优先级更高）。
        await cdp.send(
          'Page.addScriptToEvaluateOnNewDocument',
          { source: `document.addEventListener('DOMContentLoaded',()=>{const s=document.createElement('style');s.textContent='html{font-size:${opt.fontSize}px;line-height:${opt.lineHeight}}';document.head.prepend(s);});` },
          sid,
        );
        const loaded = cdp.once('Page.loadEventFired', sid);
        await cdp.send('Page.navigate', { url: pathToFileURL(file).href }, sid);
        await loaded;
        const fontState = await cdp.send(
          'Runtime.evaluate',
          { expression: `document.fonts.ready.then(() => [...document.fonts].filter(f => f.status === 'error').map(f => f.family))`, awaitPromise: true, returnByValue: true },
          sid,
        );
        const fontErrors = fontState.result.value ?? [];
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
          meta: { engine, case_id: caseId, variant, viewport: { width: vw, height: vh }, device_pixel_ratio: opt.dpr },
          root: JSON.parse(tree.result.value),
        };
        const shot = await cdp.send('Page.captureScreenshot', { format: 'png' }, sid);
        const outBase = join(opt.out, caseId.replace(/\.html$/, ''), variant);
        mkdirSync(dirname(outBase), { recursive: true });
        writeFileSync(`${outBase}.json`, JSON.stringify(dump, null, 2) + '\n');
        writeFileSync(`${outBase}.png`, Buffer.from(shot.data, 'base64'));
        await cdp.send('Target.closeTarget', { targetId });
        console.log(`✓ ${caseId} → ${relative(process.cwd(), outBase)}.json`);
      } catch (e) {
        failures++;
        console.error(`✗ ${caseId}：${e.message}`);
      }
    }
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
  console.log(`${cases.length - failures}/${cases.length} 个用例成功（variant ${variant}）`);
  process.exit(failures ? 1 : 0);
}

await main();
