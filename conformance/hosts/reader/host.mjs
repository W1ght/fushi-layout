#!/usr/bin/env node
// Fushi EPUB 阅读器宿主还原 + 参考端提取 + 引擎基线（L1 对照）。
//
// 只处理用户本机的 EPUB：书的内容（解包、章节、L1 转储、diff）只落在 --out 目录，
// 仓库只收本工具代码；summary.json 只含通过数与脱敏后的失败结构（无正文、书名、文件名）。
//
// 用法（仓库根目录）：
//   node conformance/hosts/reader/host.mjs prepare --codehibiki <codehibiki 检出> --out <目录>
//        [--samples 5] [--profiles id,id] <a.epub | 目录> ...
//   node conformance/hosts/reader/host.mjs render  --out <目录> --chrome <chrome-headless-shell>
//        [--concurrency 4] [--timeout 30000]
//   node conformance/hosts/reader/host.mjs baseline --out <目录> --engine <fl-engine> --differ <fl-conformance>
//        [--hyphen-data <chrome 目录>/hyphen-data]
//   node conformance/hosts/reader/host.mjs classify --out <目录>   # 不重跑引擎，按已存 diff 重新归类
//   node conformance/hosts/reader/host.mjs summary --out <目录>
//
// prepare：把 dart/fushi_reader_host_dump_test.dart 临时复制进 <codehibiki>/fushi/test/ 用 flutter test 运行
//          （调用 Fushi 自己的 EPUB 解析、原生 sanitize、ReaderContentStyles.css、引擎源码与 boot），
//          再做字体锁定（fontlock.mjs）。记录 codehibiki 提交号。
// render： 无头 Chromium 按阅读器装配顺序复现：document-start 桩 flutter_inappwebview 桥 → 打开章节 →
//          load 后一次 evaluate(引擎源码 + boot) → 等 onRestoreComplete → 导出 L1（live）；
//          再把此刻的 DOM 定格成静态页（frozen，无脚本），重新渲染导出 L1，与 live 比对（保真验证）。
// baseline：fl-engine 渲染定格页 → 与 live L1 比对 → 按机制归类。
// summary：汇总成 summary.json（脱敏）。
//
// 退出码：0 成功；1 有步骤失败；2 用法错误。

import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { availableParallelism } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import * as extract from '../../reference/extract.mjs';

const { Cdp, EXTRACT_JS, launch, navigateAndWaitLoad, unlockedFonts } = extract;

/**
 * 在页面里求值一个返回字符串的表达式。
 * 参考端改用 --remote-debugging-pipe 后（词典宿主分支 feat/fushi-host-conformance 引入的
 * `PipeTransport` 与 `evaluateString`）单条 CDP 消息没有上限，直接复用其导出；在那之前的
 * WebSocket 传输里，Node 内置 WebSocket 对解压后的单条消息硬限 4 MiB，大章节的 L1 会断连，
 * 所以临时按 256K 码元分块取回。pipe 方案合入 main 后删掉分块分支。
 * @param {any} cdp
 * @param {string} sid
 * @param {string} expression 求值结果必须是字符串
 * @returns {Promise<string>}
 */
async function evalString(cdp, sid, expression) {
  if (typeof extract.evaluateString === 'function') return extract.evaluateString(cdp, sid, expression);
  const KEY = '__flHostString';
  const CHUNK = 256 * 1024;
  const head = await cdp.send(
    'Runtime.evaluate',
    {
      expression: `(() => { const v = (${expression}); if (typeof v !== 'string') throw new TypeError('结果不是字符串'); globalThis.${KEY} = v; return v.length; })()`,
      returnByValue: true,
    },
    sid,
  );
  if (head.exceptionDetails) {
    throw new Error(`页面脚本异常：${head.exceptionDetails.exception?.description ?? head.exceptionDetails.text}`);
  }
  const total = Number(head.result?.value);
  /** @type {string[]} */
  const parts = [];
  for (let i = 0; i < total; i += CHUNK) {
    const r = await cdp.send(
      'Runtime.evaluate',
      { expression: `globalThis.${KEY}.slice(${i}, ${i + CHUNK})`, returnByValue: true },
      sid,
    );
    if (r.exceptionDetails || typeof r.result?.value !== 'string') throw new Error('分块取回失败');
    parts.push(r.result.value);
  }
  await cdp.send('Runtime.evaluate', { expression: `delete globalThis.${KEY}` }, sid);
  return parts.join('');
}
import {
  collectEmbedded,
  lockCssFiles,
  lockHtml,
  lockStack,
  lockedFontFaces,
  standardsModeHtml,
  stripEngineUnloadableFontFaces,
} from './fontlock.mjs';
import { expandProfiles, variantId } from './profiles.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');
const fontsDir = join(repo, 'conformance', 'fonts', 'files');

/** @param {string} msg @returns {never} */
function usage(msg) {
  console.error(msg);
  process.exit(2);
}

/**
 * 解析 `--key value` 形式参数，其余进 positional。
 * @param {string[]} argv
 * @returns {{ flags: Record<string, string>, positional: string[] }}
 */
function parseFlags(argv) {
  /** @type {Record<string, string>} */
  const flags = {};
  /** @type {string[]} */
  const positional = [];
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a.startsWith('--')) {
      if (i + 1 >= argv.length) usage(`${a} 缺参数`);
      flags[a.slice(2)] = argv[++i];
    } else {
      positional.push(a);
    }
  }
  return { flags, positional };
}

/** @param {string} p @returns {any} */
function readJson(p) {
  return JSON.parse(readFileSync(p, 'utf8'));
}

/** @param {string} p @param {unknown} v @returns {void} */
function writeJson(p, v) {
  mkdirSync(dirname(p), { recursive: true });
  writeFileSync(p, JSON.stringify(v, null, 2) + '\n');
}

/**
 * 递归列出 EPUB 文件（按路径排序，结果确定）。
 * @param {string[]} inputs
 * @returns {string[]}
 */
function collectEpubs(inputs) {
  /** @type {string[]} */
  const out = [];
  const walk = (p) => {
    if (statSync(p).isDirectory()) {
      for (const n of readdirSync(p).sort()) walk(join(p, n));
    } else if (p.toLowerCase().endsWith('.epub')) {
      out.push(resolve(p));
    }
  };
  inputs.forEach(walk);
  return out;
}

/**
 * 递归列出目录下某扩展名的文件。
 * @param {string} dir
 * @param {RegExp} re
 * @returns {string[]}
 */
function listFiles(dir, re) {
  /** @type {string[]} */
  const out = [];
  const walk = (p) => {
    for (const n of readdirSync(p).sort()) {
      const q = join(p, n);
      if (statSync(q).isDirectory()) walk(q);
      else if (re.test(n)) out.push(q);
    }
  };
  walk(dir);
  return out;
}

/** 书的匿名 id：EPUB 字节的 sha256 前 10 位（不含书名 / 文件名）。 @param {string} file @returns {string} */
function bookId(file) {
  return `bk-${createHash('sha256').update(readFileSync(file)).digest('hex').slice(0, 10)}`;
}

/** @param {string} cmd @param {string[]} args @param {object} [opts] */
function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { encoding: 'utf8', maxBuffer: 1 << 30, ...opts });
  if (r.error) throw new Error(`${cmd} 启动失败：${r.error.message}`);
  return r;
}

// ───────────────────────────── prepare ─────────────────────────────

/** @param {string[]} argv @returns {void} */
function prepare(argv) {
  const { flags, positional } = parseFlags(argv);
  const codehibiki = flags.codehibiki ?? usage('需要 --codehibiki <codehibiki 检出目录>');
  const out = resolve(flags.out ?? usage('需要 --out'));
  const samples = Number(flags.samples ?? 5);
  if (!Number.isInteger(samples) || samples < 1) usage('--samples 必须是正整数');
  const profiles = expandProfiles(flags.profiles ? flags.profiles.split(',') : []);
  if (profiles.length === 0) usage('--profiles 没有匹配任何组合');
  if (positional.length === 0) usage('需要至少一个 EPUB 或目录');
  if (!existsSync(join(fontsDir, 'NotoSansJP.ttf'))) {
    usage('缺锁定字体：先跑 node conformance/fonts/fetch_fonts.mjs');
  }
  const fushiDir = join(resolve(codehibiki), 'fushi');
  if (!existsSync(join(fushiDir, 'pubspec.yaml'))) usage(`不是 codehibiki 检出：${codehibiki}`);

  const epubs = collectEpubs(positional);
  const books = epubs.map((f) => {
    const id = bookId(f);
    return { id, epub: f, extractDir: join(out, 'books', id) };
  });
  const job = {
    samples,
    out: join(out, 'host'),
    profiles: profiles.map((p) => ({
      id: p.id,
      platform: p.platform,
      width: p.width,
      height: p.height,
      theme: p.theme,
      writingMode: p.writingMode,
      followBookLayout: p.followBookLayout,
      viewMode: p.viewMode,
      staticPage: p.staticPage,
      topInset: p.topInset,
      bottomInset: p.bottomInset,
    })),
    books,
  };
  const jobPath = join(out, 'job.json');
  writeJson(jobPath, job);

  const commit = run('git', ['-C', resolve(codehibiki), 'rev-parse', 'HEAD']).stdout.trim();
  const dirty = run('git', ['-C', resolve(codehibiki), 'status', '--porcelain', '--', 'fushi/lib', 'packages', 'native'])
    .stdout.trim();
  const testName = `fl_reader_host_${process.pid}_test.dart`;
  const testFile = join(fushiDir, 'test', testName);
  copyFileSync(join(here, 'dart', 'fushi_reader_host_dump_test.dart'), testFile);
  const lib = join(resolve(codehibiki), 'native', 'fushi_compute', 'target', 'x86_64-pc-windows-msvc', 'release', 'fushi_compute.dll');
  const env = { ...process.env, FL_READER_JOB: jobPath };
  if (!env.FUSHI_COMPUTE_LIB && existsSync(lib)) env.FUSHI_COMPUTE_LIB = lib;
  let r;
  try {
    // Windows 上 flutter 是 .bat，只能经 shell 启动；命令串只含固定文本与本进程生成的文件名。
    r =
      process.platform === 'win32'
        ? run(`flutter test test/${testName}`, [], { cwd: fushiDir, env, shell: true })
        : run('flutter', ['test', `test/${testName}`], { cwd: fushiDir, env });
  } finally {
    rmSync(testFile, { force: true });
  }
  writeFileSync(join(out, 'flutter-test.log'), `${r.stdout}\n${r.stderr}`);
  if (r.status !== 0) {
    console.error(`flutter test 失败（退出码 ${r.status}），见 ${join(out, 'flutter-test.log')}`);
    process.exit(1);
  }

  // 字体锁定：书样式表就地改写；每份 served 章节改写 <style> / style 属性并追加锁定 @font-face。
  const manifest = readJson(join(out, 'host', 'manifest.json'));
  for (const book of manifest.books) {
    const extractDir = join(out, 'books', book.id);
    const stack = lockStack(book.language);
    const cssFiles = listFiles(extractDir, /\.css$/i);
    const servedFiles = book.chapters.flatMap((c) => Object.values(c.served).map((s) => s.file));
    const embedded = collectEmbedded(cssFiles, servedFiles);
    lockCssFiles(cssFiles, stack, embedded);
    for (const file of servedFiles) {
      const faces = lockedFontFaces(fontsDir, extractDir, dirname(file));
      writeFileSync(file, lockHtml(readFileSync(file, 'utf8'), embedded, stack, faces));
    }
    // 主对照静态页按标准模式渲染（见 standardsModeHtml）；分页参考组保持 Fushi 的原样下发。
    const staticIds = new Set(profiles.filter((p) => p.staticPage).map((p) => p.id));
    for (const c of book.chapters) {
      for (const [pid, sv] of Object.entries(c.served)) {
        if (staticIds.has(pid)) writeFileSync(sv.file, standardsModeHtml(readFileSync(sv.file, 'utf8')));
      }
    }
    book.embeddedFontFamilies = embedded.size;
    book.lockStack = stack;
  }
  manifest.codehibiki = { commit, dirty: dirty.length > 0 };
  manifest.samples = samples;
  manifest.profiles = profiles;
  writeJson(join(out, 'manifest.json'), manifest);
  const nChapters = manifest.books.reduce((n, b) => n + b.chapters.length, 0);
  console.log(
    `✓ ${manifest.books.length} 本书、${nChapters} 个章节 × ${profiles.length} 个组合（codehibiki ${commit.slice(0, 11)}${dirty ? '，工作区有改动' : ''}）`,
  );
}

// ───────────────────────────── render ─────────────────────────────

// document-start：阅读器 WebView 的两段 initialUserScripts 之一（onerror 日志），以及
// flutter_inappwebview 桥的桩（真实 WebView 由插件在 document-start 提供 callHandler）。
const BRIDGE_STUB = `(() => {
  window.onerror = function(m, s, l, c) { (window.__flErrors = window.__flErrors || []).push(String(m)); return false; };
  window.__flCalls = [];
  window.flutter_inappwebview = {
    callHandler: function(name) {
      window.__flCalls.push(String(name));
      return Promise.resolve(null);
    }
  };
})();`;

// 每个元素的机制特征（与 EXTRACT_JS 同一套路径规则），用于把 diff 归到机制。
const FEATURES_JS = String.raw`(() => {
  const out = {};
  const vert = (cs) => cs.writingMode.startsWith('vertical') || cs.writingMode.startsWith('sideways');
  const walk = (el, path, inMulticol) => {
    const cs = getComputedStyle(el);
    const tag = el.tagName.toLowerCase();
    const f = [];
    const multicol = cs.columnCount !== 'auto' || cs.columnWidth !== 'auto';
    if (multicol || inMulticol) f.push('multicol');
    if (tag === 'ruby' || tag === 'rt' || tag === 'rp' || tag === 'rb' || tag === 'rtc') f.push('ruby');
    if (vert(cs)) f.push('vertical');
    if (cs.textCombineUpright && cs.textCombineUpright !== 'none') f.push('tcy');
    if (tag === 'img' || tag === 'svg' || tag === 'image' || tag === 'video' || tag === 'object' || tag === 'picture') f.push('image');
    if (cs.float !== 'none') f.push('float');
    if (cs.display.startsWith('table') || cs.display === 'inline-table') f.push('table');
    if (cs.position === 'absolute' || cs.position === 'fixed' || cs.position === 'sticky') f.push('position');
    if (/flex|grid/.test(cs.display)) f.push('flex-grid');
    if (cs.display === 'inline-block') f.push('inline-block');
    const replaced = ['img', 'svg', 'video', 'canvas', 'iframe', 'object', 'embed', 'input', 'textarea', 'select', 'button'].includes(tag);
    if (cs.display === 'inline' && !replaced) f.push('inline');
    for (const pe of ['::before', '::after']) {
      const c = getComputedStyle(el, pe).content;
      if (c && c !== 'none' && c !== 'normal') { f.push('generated-content'); break; }
    }
    const first = cs.fontFamily.split(',')[0].replace(/["']/g, '').trim();
    if (!first.startsWith('FL Noto')) f.push('book-font');
    out[path] = f;
    let i = 0;
    for (const c of el.children) {
      walk(c, path === '' ? String(i) : path + '/' + i, multicol || inMulticol);
      i++;
    }
  };
  walk(document.documentElement, '', false);
  return JSON.stringify(out);
})()`;

// 定格：把阅读器脚本跑完后的 DOM 写成无脚本静态页。保持元素树与路径不变：
// 书自带 <script> 改 type 使其不执行；CSSOM 动态改动（insertRule / adoptedStyleSheets）回写进
// 最后一个 <style>；滚动偏移与无法回写的状态记进 notes。
const FREEZE_JS = String.raw`(() => {
  const notes = [];
  const sheets = [...document.styleSheets];
  for (const s of sheets) {
    const owner = s.ownerNode;
    if (!owner || owner.tagName !== 'STYLE') continue;
    let rulesText = '';
    try { rulesText = [...s.cssRules].map((r) => r.cssText).join('\n'); } catch (_) { continue; }
    owner.setAttribute('data-fl-rules', String(s.cssRules.length));
    owner.__flRules = rulesText;
  }
  const clone = document.documentElement.cloneNode(true);
  // 回写 <style>：cssRules 条数与源文本解析出的条数不同（脚本 insertRule / deleteRule 过）才用序列化结果。
  const origStyles = [...document.querySelectorAll('style')];
  const cloneStyles = [...clone.querySelectorAll('style')];
  origStyles.forEach((o, i) => {
    const c = cloneStyles[i];
    c.removeAttribute('data-fl-rules');
    o.removeAttribute('data-fl-rules');
    const probe = new CSSStyleSheet();
    try { probe.replaceSync(o.textContent); } catch (_) { return; }
    if (o.sheet && probe.cssRules.length !== o.sheet.cssRules.length) {
      c.textContent = o.__flRules;
      notes.push('cssom-rewritten');
    }
  });
  if (document.adoptedStyleSheets.length) {
    const text = document.adoptedStyleSheets.map((s) => [...s.cssRules].map((r) => r.cssText).join('\n')).join('\n');
    const last = cloneStyles[cloneStyles.length - 1];
    if (last) { last.textContent += '\n' + text; notes.push('adopted-merged'); } else notes.push('adopted-lost');
  }
  for (const s of clone.querySelectorAll('script')) { s.setAttribute('type', 'text/x-fl-frozen'); }
  const se = document.scrollingElement;
  if (se && (se.scrollLeft !== 0 || se.scrollTop !== 0)) notes.push('scrolled:' + se.scrollLeft + ',' + se.scrollTop);
  for (const el of document.querySelectorAll('*')) {
    if (el !== se && (el.scrollLeft !== 0 || el.scrollTop !== 0)) { notes.push('element-scrolled'); break; }
  }
  const dt = document.doctype;
  const doctype = dt ? '<!DOCTYPE ' + dt.name + (dt.publicId ? ' PUBLIC "' + dt.publicId + '"' : '') +
    (dt.systemId ? (dt.publicId ? '' : ' SYSTEM') + ' "' + dt.systemId + '"' : '') + '>\n' : '';
  return JSON.stringify({ html: doctype + clone.outerHTML, notes, compatMode: document.compatMode });
})()`;

/**
 * 打开一个页面并完成一次渲染；返回 L1 根节点与附加信息。
 * @param {Cdp} cdp
 * @param {{ url: string, profile: import('./profiles.mjs').Profile, inject: { engine: string, boot: string } | null, timeout: number, freeze: boolean, features: boolean }} job
 * @returns {Promise<{ root: object, features: Record<string, string[]> | null, frozen: { html: string, notes: string[], compatMode: string } | null, fonts: string[], blocked: string[], restored: boolean, compatMode: string, errors: string[] }>}
 */
async function renderPage(cdp, job) {
  const { targetId } = await cdp.send('Target.createTarget', { url: 'about:blank' });
  /** @type {() => void} */
  let offFetch = () => {};
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    const p = job.profile;
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      cdp.send('DOM.enable', {}, sid),
      cdp.send('CSS.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*://*' }] }, sid),
      cdp.send(
        'Emulation.setDeviceMetricsOverride',
        { width: p.width, height: p.height, deviceScaleFactor: p.dpr, mobile: p.mobile },
        sid,
      ),
      cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: BRIDGE_STUB }, sid),
    ]);
    /** @type {string[]} */
    const blocked = [];
    offFetch = cdp.on('Fetch.requestPaused', sid, (params) => {
      const url = params.request?.url ?? '';
      if (/^(file:|data:|about:|blob:)/i.test(url)) {
        cdp.send('Fetch.continueRequest', { requestId: params.requestId }, sid).catch(() => {});
        return;
      }
      blocked.push(url);
      cdp.send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sid).catch(() => {});
    });
    await navigateAndWaitLoad(cdp, sid, job.url);
    let restored = false;
    if (job.inject) {
      // 与 webview.part.dart onLoadStop 相同：引擎源码 + boot 一次 evaluateJavascript。
      const src = `${readFileSync(job.inject.engine, 'utf8')}\n${job.inject.boot}`;
      const r = await cdp.send('Runtime.evaluate', { expression: src, returnByValue: true }, sid);
      if (r.exceptionDetails) throw new Error(`引擎注入异常：${r.exceptionDetails.exception?.description ?? r.exceptionDetails.text}`);
      const waited = await cdp.send(
        'Runtime.evaluate',
        {
          expression: `new Promise((ok) => { const t0 = Date.now(); const tick = () => {
            if (window.__flCalls.includes('onRestoreComplete')) ok(true);
            else if (Date.now() - t0 > ${Math.max(2000, job.timeout - 5000)}) ok(false);
            else setTimeout(tick, 50); }; tick(); })`,
          awaitPromise: true,
          returnByValue: true,
        },
        sid,
        job.timeout,
      );
      restored = waited.result?.value === true;
    }
    // 字体与图片加载完、再过两帧，布局才稳定。
    await cdp.send(
      'Runtime.evaluate',
      {
        expression: `document.fonts.ready.then(() => Promise.all([...document.images].map((i) => i.complete ? 0 : new Promise((ok) => { i.onload = i.onerror = ok; }))))
          .then(() => new Promise((ok) => requestAnimationFrame(() => requestAnimationFrame(ok))))`,
        awaitPromise: true,
      },
      sid,
      job.timeout,
    );
    const fonts = await unlockedFonts(cdp, sid);
    const tree = await evalString(cdp, sid, EXTRACT_JS);
    const compat = await cdp.send('Runtime.evaluate', { expression: 'document.compatMode', returnByValue: true }, sid);
    const features = job.features ? JSON.parse(await evalString(cdp, sid, FEATURES_JS)) : null;
    const frozen = job.freeze ? JSON.parse(await evalString(cdp, sid, FREEZE_JS)) : null;
    const errs = await cdp.send('Runtime.evaluate', { expression: 'window.__flErrors || []', returnByValue: true }, sid);
    return {
      root: JSON.parse(tree),
      features,
      frozen,
      fonts,
      blocked,
      restored,
      compatMode: String(compat.result?.value),
      errors: errs.result?.value ?? [],
    };
  } finally {
    offFetch();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

/**
 * 写一份 fl-tree/1 转储。
 * @param {string} path
 * @param {string} engine
 * @param {string} caseId
 * @param {import('./profiles.mjs').Profile} profile
 * @param {object} root
 * @returns {void}
 */
function writeDump(path, engine, caseId, profile, root) {
  writeJson(path, {
    schema: 'fl-tree/1',
    meta: {
      engine,
      case_id: caseId,
      variant: variantId(profile),
      viewport: { width: profile.width, height: profile.height },
      device_pixel_ratio: profile.dpr,
    },
    root,
  });
}

/**
 * 生成诊断变体：定格页里（含它链接的样式表）fl-engine 加载不了的 @font-face 去掉，
 * 链接改指向去掉后的样式表副本（只改 <head> 里不可见的 href）。无需改动时返回 null。
 * @param {string} frozenFile
 * @returns {{ file: string, problems: Record<string, number> } | null}
 */
function buildDiag(frozenFile) {
  const dir = dirname(frozenFile);
  /** @type {Record<string, number>} */
  const problems = {};
  /** @param {Record<string, number>} p @returns {void} */
  const add = (p) => {
    for (const [k, v] of Object.entries(p)) problems[k] = (problems[k] ?? 0) + v;
  };
  let html = readFileSync(frozenFile, 'utf8');
  html = html.replace(/(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi, (_m, open, body, close) => {
    const r = stripEngineUnloadableFontFaces(body, dir);
    add(r.problems);
    return `${open}${r.css}${close}`;
  });
  html = html.replace(/<link\b[^>]*>/gi, (tag) => {
    if (!/rel\s*=\s*["']?stylesheet/i.test(tag)) return tag;
    const h = tag.match(/href\s*=\s*(["'])([^"']*)\1/i);
    if (!h) return tag;
    const cssPath = join(dir, h[2]);
    if (!existsSync(cssPath) || !/\.css$/i.test(cssPath)) return tag;
    const r = stripEngineUnloadableFontFaces(readFileSync(cssPath, 'utf8'), dirname(cssPath));
    if (Object.keys(r.problems).length === 0) return tag;
    add(r.problems);
    writeFileSync(cssPath.replace(/\.css$/i, '.fl-diag.css'), r.css);
    return tag.replace(h[0], `href=${h[1]}${h[2].replace(/\.css$/i, '.fl-diag.css')}${h[1]}`);
  });
  if (Object.keys(problems).length === 0) return null;
  const file = frozenFile.replace(/(\.frozen)?\.html$/, '.diag.html');
  writeFileSync(file, html);
  return { file, problems };
}

/** @param {string[]} argv @returns {Promise<void>} */
async function render(argv) {
  const { flags } = parseFlags(argv);
  const out = resolve(flags.out ?? usage('需要 --out'));
  const chrome = flags.chrome ?? usage('需要 --chrome <chrome-headless-shell>');
  const concurrency = Number(flags.concurrency ?? Math.min(4, availableParallelism()));
  const timeout = Number(flags.timeout ?? 30000);
  const only = flags.only ?? '';
  const manifest = readJson(join(out, 'manifest.json'));
  /** @type {Map<string, import('./profiles.mjs').Profile>} */
  const profiles = new Map(manifest.profiles.map((p) => [p.id, p]));
  /** @type {Array<{ book: string, index: number, profile: string, served: any }>} */
  const jobs = [];
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const [pid, s] of Object.entries(c.served)) {
        const caseId = `${b.id}/ch${String(c.index).padStart(4, '0')}/${pid}`;
        if (!caseId.includes(only)) continue;
        jobs.push({ book: b.id, index: c.index, profile: pid, served: s });
      }
    }
  }
  // 兼容两种传输：WebSocket（main 现状，返回 wsUrl）与 pipe（返回 transport）。
  const { proc, wsUrl, transport, profile: userDir } = await launch(chrome, timeout);
  let failures = 0;
  try {
    const cdp = await Cdp.connect(transport ?? wsUrl, timeout);
    const { product } = await cdp.send('Browser.getVersion');
    const engine = `chromium/${product.split('/')[1] ?? product}`;
    manifest.chromium = engine;
    let next = 0;
    let done = 0;
    const worker = async () => {
      while (next < jobs.length) {
        const j = jobs[next++];
        const p = /** @type {import('./profiles.mjs').Profile} */ (profiles.get(j.profile));
        const caseId = `${j.book}/ch${String(j.index).padStart(4, '0')}/${j.profile}`;
        const dir = join(out, 'cases', j.book, `ch${String(j.index).padStart(4, '0')}`, j.profile);
        /** @type {Record<string, unknown>} */
        const info = { caseId, book: j.book, chapter: j.index, profile: j.profile };
        try {
          /** @type {Awaited<ReturnType<typeof renderPage>> | null} */
          let live = null;
          let frozenFile = j.served.file;
          if (!p.staticPage) {
            // 分页参考组：按阅读器装配顺序注入脚本，再定格成无脚本静态页。
            live = await renderPage(cdp, {
              url: pathToFileURL(j.served.file).href,
              profile: p,
              inject: { engine: j.served.engine, boot: j.served.boot },
              timeout,
              freeze: true,
              features: false,
            });
            writeDump(join(dir, 'live.json'), engine, caseId, p, live.root);
            frozenFile = j.served.file.replace(/\.html$/, '.frozen.html');
            writeFileSync(frozenFile, live.frozen?.html ?? '');
          }
          // 主对照组直接渲染静态页（Fushi 的 sanitize + 注入样式，不跑阅读器脚本）；参考组渲染定格页。
          const frozen = await renderPage(cdp, {
            url: pathToFileURL(frozenFile).href,
            profile: p,
            inject: null,
            timeout,
            freeze: false,
            features: true,
          });
          writeDump(join(dir, 'frozen.json'), engine, caseId, p, frozen.root);
          writeJson(join(dir, 'features.json'), frozen.features);
          // 诊断变体：去掉引擎加载不了的 @font-face 后同样交给 Chromium 渲染一遍（参考端同输入）。
          const diag = buildDiag(frozenFile);
          if (diag) {
            const d = await renderPage(cdp, {
              url: pathToFileURL(diag.file).href,
              profile: p,
              inject: null,
              timeout,
              freeze: false,
              features: true,
            });
            writeDump(join(dir, 'diag.json'), engine, caseId, p, d.root);
            writeJson(join(dir, 'diag.features.json'), d.features);
            info.diagFile = diag.file;
            info.diagProblems = diag.problems;
            info.unlockedFontsDiag = d.fonts.length;
          }
          Object.assign(info, {
            ok: true,
            frozenFile,
            group: p.group,
            restored: live?.restored,
            jsErrors: live?.errors.length,
            unlockedFontsLive: live?.fonts.length,
            unlockedFontsFrozen: frozen.fonts.length,
            blockedLive: live?.blocked.length,
            blockedFrozen: frozen.blocked.length,
            freezeNotes: live?.frozen?.notes ?? [],
            compatMode: frozen.compatMode,
          });
        } catch (e) {
          failures++;
          Object.assign(info, { ok: false, error: e instanceof Error ? e.message : String(e) });
        }
        writeJson(join(dir, 'render.json'), info);
        done++;
        if (done % 10 === 0 || done === jobs.length) console.log(`render ${done}/${jobs.length}`);
      }
    };
    await Promise.all(Array.from({ length: Math.max(1, Math.min(concurrency, jobs.length)) }, worker));
    cdp.ws.close();
  } finally {
    proc.kill();
    await new Promise((ok) => (proc.exitCode !== null ? ok() : proc.once('exit', ok)));
    try {
      rmSync(userDir, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚释放文件锁，临时目录留给系统清理。
    }
  }
  writeJson(join(out, 'manifest.json'), manifest);
  console.log(`render 完成：${jobs.length - failures}/${jobs.length} 成功`);
  if (failures) process.exitCode = 1;
}

// ───────────────────────────── baseline ─────────────────────────────

/**
 * 跑 fl-conformance diff，返回不一致列表。
 * @param {string} differ
 * @param {string} ref
 * @param {string} act
 * @returns {any[]}
 */
function diffDumps(differ, ref, act) {
  const r = run(differ, ['diff', ref, act]);
  if (r.status !== 0 && r.status !== 1) throw new Error(`fl-conformance diff 异常退出 ${r.status}：${r.stderr}`);
  return JSON.parse(r.stdout);
}

// 归类优先级：越靠前越「根源」（同一章节命中多个机制时取最靠前者作主因）。
const MECHANISM_ORDER = [
  'engine-error:font-face',
  'engine-error:io',
  'engine-error:panic',
  'engine-error:other',
  'dom-structure',
  'multicol',
  'vertical',
  'ruby',
  'tcy',
  'image',
  'book-font',
  'float',
  'table',
  'position',
  'flex-grid',
  'inline-block',
  'generated-content',
  'inline',
  'block',
];

const STRUCTURE_KINDS = new Set(['meta', 'path', 'tag', 'missing_child', 'extra_child', 'text_nodes', 'clusters', 'cluster_offset']);

/**
 * 一处不一致所在元素的机制集合。'book-font' 只对有直接文本的元素有意义（容器的 font-family 不影响它自己的盒）。
 * @param {any} m
 * @param {Record<string, string[]>} features
 * @param {Set<string>} textPaths 参考端 L1 里带直接文本的元素路径
 * @returns {string[]}
 */
function mechanismsOf(m, features, textPaths) {
  if (STRUCTURE_KINDS.has(m.kind)) return ['dom-structure'];
  const f = (features[m.path] ?? []).filter((k) => k !== 'book-font' || textPaths.has(m.path));
  return f.length ? f : ['block'];
}

/**
 * 主因：按 MECHANISM_ORDER 取最靠前的机制。竖排根下每个元素都带 'vertical'，单独一个 'vertical'
 * 区分不出问题，所以竖排时细分为 `vertical/<其次的机制>`（如 vertical/inline、vertical/image）。
 * @param {string[]} mechs
 * @returns {string | null}
 */
function primaryOf(mechs) {
  const ranked = MECHANISM_ORDER.filter((k) => mechs.includes(k));
  if (ranked[0] !== 'vertical') return ranked[0] ?? null;
  return `vertical/${ranked[1] ?? 'block'}`;
}

/**
 * 按机制归类一份 diff。
 * 「源头」取文档顺序上第一个不一致的叶子：祖先盒的尺寸 / 位置差异多半是后代差异的后果，
 * 所以先排除「自己有不一致的后代」的元素，再取文档顺序最靠前者；它的机制（按 MECHANISM_ORDER
 * 优先级取一个）作为主因。mechanisms 是全部叶子不一致的机制并集。
 * @param {any[]} mism
 * @param {Record<string, string[]>} features
 * @param {any} refRoot 参考端 L1 根节点
 * @returns {{ pass: boolean, mismatches: number, primary: string | null, mechanisms: string[], kinds: Record<string, number> }}
 */
function classifyDiff(mism, features, refRoot) {
  /** @type {Map<string, number>} */
  const order = new Map();
  /** @type {Set<string>} */
  const textPaths = new Set();
  const walk = (n) => {
    order.set(n.path, order.size);
    if (n.texts?.length) textPaths.add(n.path);
    for (const c of n.children ?? []) walk(c);
  };
  walk(refRoot);
  const real = mism.filter((m) => m.kind !== 'meta');
  const paths = [...new Set(real.map((m) => m.path))];
  const isContainer = (p) => paths.some((q) => q !== p && (p === '' ? q !== '' : q.startsWith(`${p}/`)));
  const leaves = real.filter((m) => STRUCTURE_KINDS.has(m.kind) || !isContainer(m.path));
  const mech = new Set();
  for (const m of leaves) for (const k of mechanismsOf(m, features, textPaths)) mech.add(k);
  const first = [...leaves].sort((x, y) => (order.get(x.path) ?? 1e9) - (order.get(y.path) ?? 1e9))[0];
  const firstMech = first ? mechanismsOf(first, features, textPaths) : [];
  return {
    pass: mism.length === 0,
    mismatches: mism.length,
    primary: primaryOf(firstMech),
    mechanisms: MECHANISM_ORDER.filter((k) => mech.has(k)),
    kinds: countBy(mism.map((m) => m.kind)),
  };
}

/** @param {string[]} argv @returns {void} */
function baseline(argv) {
  const { flags } = parseFlags(argv);
  const out = resolve(flags.out ?? usage('需要 --out'));
  const engineBin = flags.engine ?? usage('需要 --engine <fl-engine>');
  const differ = flags.differ ?? usage('需要 --differ <fl-conformance>');
  const hyphen = flags['hyphen-data'];
  const manifest = readJson(join(out, 'manifest.json'));
  const profiles = new Map(manifest.profiles.map((p) => [p.id, p]));
  let n = 0;
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const pid of Object.keys(c.served)) {
        const p = profiles.get(pid);
        const dir = join(out, 'cases', b.id, `ch${String(c.index).padStart(4, '0')}`, pid);
        const info = readJson(join(dir, 'render.json'));
        /** @type {Record<string, unknown>} */
        const res = { caseId: info.caseId };
        if (!info.ok) {
          res.skipped = 'render-failed';
          writeJson(join(dir, 'baseline.json'), res);
          continue;
        }
        // 保真（只有分页参考组有）：定格页 vs 原注入页（Chromium 对两者的 L1 应一致）。
        if (existsSync(join(dir, 'live.json'))) {
          const fidelity = diffDumps(differ, join(dir, 'live.json'), join(dir, 'frozen.json'));
          res.fidelityMismatches = fidelity.length;
          res.fidelityKinds = countBy(fidelity.map((m) => m.kind));
        }
        // 严格基线：引擎渲染定格页，与 Chromium 渲染同一定格页的 L1 比对。
        res.strict = engineVsReference(engineBin, differ, hyphen, p, info.caseId, info.frozenFile, dir, 'frozen', 'features');
        // 诊断：去掉引擎加载不了的 @font-face 后的同一页（参考端同样重渲染）。
        if (info.diagFile) {
          res.diag = engineVsReference(engineBin, differ, hyphen, p, info.caseId, info.diagFile, dir, 'diag', 'diag.features');
        }
        writeJson(join(dir, 'baseline.json'), res);
        n++;
      }
    }
  }
  console.log(`baseline 完成：${n} 个用例`);
}

/**
 * 引擎渲染 [input]，与参考端 L1（[refName].json）比对并按机制归类。
 * @param {string} engineBin
 * @param {string} differ
 * @param {string | undefined} hyphen
 * @param {import('./profiles.mjs').Profile} p
 * @param {string} caseId
 * @param {string} input
 * @param {string} dir
 * @param {string} refName
 * @param {string} featuresName
 * @returns {Record<string, unknown>}
 */
function engineVsReference(engineBin, differ, hyphen, p, caseId, input, dir, refName, featuresName) {
  const actual = join(dir, `engine.${refName}.json`);
  const args = [
    input, '--case-id', caseId, '--viewport', `${p.width}x${p.height}`, '--dpr', String(p.dpr),
    '--font-size', '16', '--line-height', 'normal', '--matrix-injection', 'none', '--out', actual,
  ];
  if (hyphen) args.push('--hyphen-data', hyphen);
  const e = run(engineBin, args);
  if (e.status !== 0) {
    const kind = classifyEngineError(e.stderr);
    return { pass: false, primary: kind, mechanisms: [kind] };
  }
  const mism = diffDumps(differ, join(dir, `${refName}.json`), actual);
  writeJson(join(dir, `engine.${refName}.diff.json`), mism);
  return classifyDiff(mism, readJson(join(dir, `${featuresName}.json`)), readJson(join(dir, `${refName}.json`)).root);
}

/**
 * 不重跑引擎，按已保存的 diff 重新归类（改了归类规则时用）。
 * @param {string[]} argv
 * @returns {void}
 */
function classify(argv) {
  const { flags } = parseFlags(argv);
  const out = resolve(flags.out ?? usage('需要 --out'));
  const manifest = readJson(join(out, 'manifest.json'));
  let n = 0;
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const pid of Object.keys(c.served)) {
        const dir = join(out, 'cases', b.id, `ch${String(c.index).padStart(4, '0')}`, pid);
        const bp = join(dir, 'baseline.json');
        if (!existsSync(bp)) continue;
        const res = readJson(bp);
        for (const [key, ref, feat] of [['strict', 'frozen', 'features'], ['diag', 'diag', 'diag.features']]) {
          const df = join(dir, `engine.${ref}.diff.json`);
          if (!res[key] || !existsSync(df)) continue;
          res[key] = classifyDiff(readJson(df), readJson(join(dir, `${feat}.json`)), readJson(join(dir, `${ref}.json`)).root);
        }
        writeJson(bp, res);
        n++;
      }
    }
  }
  console.log(`classify 完成：${n} 个用例`);
}

/**
 * 引擎报错归类（只留错误类型，不留路径与内容）。
 * @param {string} stderr
 * @returns {string}
 */
function classifyEngineError(stderr) {
  if (/字体/.test(stderr)) return 'engine-error:font-face';
  if (/读不到|写不了/.test(stderr)) return 'engine-error:io';
  if (/panicked/.test(stderr)) return 'engine-error:panic';
  return 'engine-error:other';
}

/** @param {string[]} xs @returns {Record<string, number>} */
function countBy(xs) {
  /** @type {Record<string, number>} */
  const out = {};
  for (const x of xs) out[x] = (out[x] ?? 0) + 1;
  return out;
}

// ───────────────────────────── summary ─────────────────────────────

/** @param {string[]} argv @returns {void} */
function summary(argv) {
  const { flags } = parseFlags(argv);
  const out = resolve(flags.out ?? usage('需要 --out'));
  const manifest = readJson(join(out, 'manifest.json'));
  /** @type {any[]} */
  const rows = [];
  for (const b of manifest.books) {
    for (const c of b.chapters) {
      for (const pid of Object.keys(c.served)) {
        const dir = join(out, 'cases', b.id, `ch${String(c.index).padStart(4, '0')}`, pid);
        const info = readJson(join(dir, 'render.json'));
        const base = existsSync(join(dir, 'baseline.json')) ? readJson(join(dir, 'baseline.json')) : {};
        rows.push({
          group: manifest.profiles.find((x) => x.id === pid)?.group,
          book: b.id,
          language: (b.language ?? 'und').split('-')[0],
          chapter: c.index,
          profile: pid,
          writingMode: c.served[pid].writingMode,
          viewMode: c.served[pid].viewMode,
          spreadColumns: c.served[pid].spreadColumns,
          render: info.ok ? 'ok' : 'failed',
          renderError: info.ok ? undefined : String(info.error).replace(/[A-Za-z]:[\\/][^\s'"）)]+/g, '<path>').slice(0, 200),
          restored: info.restored,
          jsErrors: info.jsErrors,
          unlockedFontsLive: info.unlockedFontsLive,
          unlockedFontsFrozen: info.unlockedFontsFrozen,
          blockedLive: info.blockedLive,
          freezeNotes: info.freezeNotes,
          compatMode: info.compatMode,
          fidelityMismatches: base.fidelityMismatches,
          fidelityKinds: base.fidelityKinds,
          diagProblems: info.diagProblems,
          unlockedFontsDiag: info.unlockedFontsDiag,
          strict: base.strict,
          diag: base.diag,
        });
      }
    }
  }
  /** @type {Record<string, any>} */
  const byProfile = {};
  /** @param {Record<string, number>} o @param {string} k @returns {void} */
  const inc = (o, k) => {
    o[k] = (o[k] ?? 0) + 1;
  };
  for (const r of rows) {
    const s = (byProfile[r.profile] ??= {
      cases: 0,
      rendered: 0,
      fidelityOk: 0,
      strictPass: 0,
      strictPrimary: {},
      diagCases: 0,
      diagPass: 0,
      effectivePass: 0,
      effectivePrimary: {},
      effectiveAny: {},
    });
    s.cases++;
    if (r.render !== 'ok') continue;
    s.rendered++;
    if (r.fidelityMismatches === 0) s.fidelityOk++;
    if (r.strict?.pass) s.strictPass++;
    if (r.strict?.primary) inc(s.strictPrimary, r.strict.primary);
    if (r.diag) {
      s.diagCases++;
      if (r.diag.pass) s.diagPass++;
    }
    // 「有效」结果：严格结果因 @font-face 加载失败而整页报错时，取诊断变体的结果。
    const eff = r.diag && r.strict?.primary === 'engine-error:font-face' ? r.diag : r.strict;
    if (eff?.pass) s.effectivePass++;
    if (eff?.primary) inc(s.effectivePrimary, eff.primary);
    for (const m of eff?.mechanisms ?? []) inc(s.effectiveAny, m);
  }
  const result = {
    codehibiki: manifest.codehibiki,
    chromium: manifest.chromium,
    samplesPerBook: manifest.samples,
    books: manifest.books.map((b) => ({
      id: b.id,
      language: (b.language ?? 'und').split('-')[0],
      chapterCount: b.chapterCount,
      sampled: b.chapters.length,
      originalWritingMode: b.originalWritingMode,
      embeddedFontFamilies: b.embeddedFontFamilies,
    })),
    byProfile,
    byGroup: groupChapters(rows),
    rows,
  };
  writeJson(join(out, 'summary.json'), result);
  console.log(`summary → ${join(out, 'summary.json')}`);
}

/**
 * 按组汇总「受影响章节数」：一章在该组任一组合下命中即计（主因与出现过两种口径）。
 * @param {any[]} rows
 * @returns {Record<string, any>}
 */
function groupChapters(rows) {
  /** @type {Record<string, any>} */
  const out = {};
  for (const r of rows) {
    const g = (out[r.group] ??= { cases: 0, pass: 0, chapters: new Set(), passAllChapters: new Map(), primary: {}, any: {} });
    const key = `${r.book}/${r.chapter}`;
    g.cases++;
    g.chapters.add(key);
    const eff = r.diag && r.strict?.primary === 'engine-error:font-face' ? r.diag : r.strict;
    if (r.strict?.pass) g.pass++;
    g.passAllChapters.set(key, (g.passAllChapters.get(key) ?? true) && Boolean(r.strict?.pass));
    if (eff?.primary) (g.primary[eff.primary] ??= new Set()).add(key);
    for (const m of eff?.mechanisms ?? []) (g.any[m] ??= new Set()).add(key);
  }
  /** @param {Record<string, Set<string>>} o @returns {Record<string, number>} */
  const sizes = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, v.size]).sort((a, b) => b[1] - a[1]));
  return Object.fromEntries(
    Object.entries(out).map(([k, g]) => [
      k,
      {
        cases: g.cases,
        strictPass: g.pass,
        chapters: g.chapters.size,
        chaptersPassingAllProfiles: [...g.passAllChapters.values()].filter(Boolean).length,
        primaryChapters: sizes(g.primary),
        anyChapters: sizes(g.any),
      },
    ]),
  );
}

const [cmd, ...rest] = process.argv.slice(2);
if (cmd === 'prepare') prepare(rest);
else if (cmd === 'render') await render(rest);
else if (cmd === 'baseline') baseline(rest);
else if (cmd === 'classify') classify(rest);
else if (cmd === 'summary') summary(rest);
else usage('用法：host.mjs prepare|render|baseline|classify|summary …（见文件头）');

