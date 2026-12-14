// Fushi 宿主对照 · 宿主快照：在无头 Chromium 里按 Fushi（Windows 内联 HTML 路径）的方式加载弹窗页面，
// 注入 export.dart 导出的条目（与 DictionaryPopupWebView._pushResults 同一顺序：静态设置 → 词典 CSS →
// lookupEntries → renderPopup），等脚本、字体、图片、沙箱 iframe 都稳定后，把结果 DOM 定格成静态 HTML：
//
// - 元素一个不删（<script> 改成惰性的 type，内容清空；L1 不进 script），注释、文本节点原样保留，
//   所以快照与原页面的 BoxNode.path / node_index 一一对应；
// - <style> 用 CSSOM 当前规则重写（捕获 insertRule 之类的运行期修改），内联 style 属性随 DOM 带走；
// - 带脚本的 MDX 条目：沙箱 iframe 在页面里执行完后，经 CDP 进 iframe 定格其 DOM，写回 srcdoc，
//   去掉 sandbox / csp 属性（脚本已惰性化，去掉它们只为让定格文档能引用锁定字体）；
// - CSP <meta> 的 http-equiv 改名失效（属性不进 L1）。
//
// 宿主替身（与 Fushi 的差别，均不改布局语义，见报告「宿主替身」一节）：
// - 字体锁：Fushi 用系统字体（Hiragino / Yu Gothic / Meiryo…），对照只认 conformance/fonts 的锁定字体。
//   宿主样式表末尾加一条最高优先级的 font-family 覆盖（:is(*, #id) 取 ID 特异性 + !important），
//   原页面与快照同样生效，两端可比；
// - 动画 / 过渡时长归零：快照重新加载时不重放入场动画，与原页面停在同一终态；
// - image:// / dictmedia:// 自定义 scheme 由 Fushi 宿主取 media.bin 字节回应；这里改写成 export 导出的
//   data: URL（取不到的保持 image://，与 Fushi 取不到时一样是坏图）。
//
// 每个 case × 宿主产出：<work>/snapshots/<host>/<case>.html、<work>/live/<host>/<case>.json（原页面 L1）、
// <work>/features/<host>/<case>.json（每个元素的机制特征，供失败归类与 Yomitan CSS 特性统计）。

import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

import {
  Cdp,
  EXTRACT_JS,
  assertNativeMetrics,
  createPageTarget,
  evaluateString,
  launch,
  navigateAndWaitLoad,
  resolveCaseId,
} from '../../reference/extract.mjs';
import { SCHEMA } from '../../reference/common.mjs';
import { LAYER_ORDER_ATTR, MATRIX_DEFAULTS, buildMatrixInjectScript, formatVariantId } from '../../reference/matrix_inject.mjs';
import { OFFLINE_POLICY, isOfflineSnapshot } from './offline.mjs';
export { isOfflineSnapshot };
import { STANDARD_COUNTER_STYLES } from './classify.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..', '..');

/** 宿主定义：视口与渲染方式。 */
export const HOSTS = /** @type {const} */ ({
  // 查词弹窗：Fushi 默认 480×480（effective_lookup_size.dart kLookupPopupDefaultWidth/Height），界面缩放 1。
  popup: { viewport: '480x480', article: null },
  // 词典翻阅整条阅读（mdx-browse）：阅读区铺满页面，取 768×1024；scale 1；横排 / 竖排。
  'article-h': { viewport: '768x1024', article: { vertical: false } },
  'article-v': { viewport: '768x1024', article: { vertical: true } },
});

/**
 * 对照矩阵：除视口与 DPR 外取 matrix_inject 的默认值（横排、浅色、UI 缩放 1）。
 * 宿主自己的横竖排与主题由 Fushi 页面决定，不经矩阵注入。
 */
export const MATRIX = Object.freeze({ ...MATRIX_DEFAULTS, dpr: 1 });

/**
 * 与 extract.mjs / fl-engine 同口径的 8 段 variant id。
 * @param {string} viewport
 * @returns {string}
 */
export function variantOf(viewport) {
  const [vw, vh] = viewport.split('x').map(Number);
  return formatVariantId({ ...MATRIX, vw, vh });
}

/** 主文档与定格 iframe 共用同一套字体声明。 */
const FONT_HREFS = ['fonts.css', 'supplemental.css'].map((file) =>
  pathToFileURL(join(repo, 'conformance', 'fonts', file)).href,
);

/** 日中韩、拉丁、阿拉伯、泰文之后补表情、数学、符号和扩展 B–F/I，最后是 popup.css 内嵌的图标字体。 */
const LOCKED_STACK =
  '"FL Noto Sans JP", "FL Noto Sans SC", "FL Noto Sans HK", "FL Noto Sans KR", "FL Noto Naskh Arabic", "FL Noto Sans Thai", "FL Noto Serif", var(--fl-font-supplemental), "Hibiki Symbols"';

/** 宿主替身样式：字体锁 + 动画归零。 */
export const HOST_LOCK_CSS = [
  `:is(*, #fl-host-lock), :is(*, #fl-host-lock)::before, :is(*, #fl-host-lock)::after, :is(*, #fl-host-lock)::marker { font-family: ${LOCKED_STACK} !important; }`,
  ':is(*, #fl-host-lock), :is(*, #fl-host-lock)::before, :is(*, #fl-host-lock)::after { animation-duration: 0s !important; animation-delay: 0s !important; animation-iteration-count: 1 !important; transition-duration: 0s !important; transition-delay: 0s !important; }',
].join('\n');

/** 页面里的 callHandler 替身（Fushi 的 flutter_inappwebview 桥）。 */
const SHIM_JS = String.raw`
window.__flHost = { rendered: 0, lastToken: null, errors: 0, assets: {}, media: {} };
window.addEventListener('error', () => { window.__flHost.errors++; });
window.flutter_inappwebview = {
  callHandler(name, ...args) {
    const norm = (p) => String(p).trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '');
    switch (name) {
      case '_fushiLockBridge': return Promise.resolve('fushi-bridge-locked-v1');
      case 'getDictAsset': {
        const a = args[0] || {};
        const p = String(a.path || '');
        if (!p.toLowerCase().endsWith('.js')) return Promise.resolve(null);
        return Promise.resolve(window.__flHost.assets[a.dictionary + '\n' + norm(p)] ?? null);
      }
      case 'popupRendered':
        window.__flHost.rendered++;
        window.__flHost.lastToken = args[1];
        return Promise.resolve(null);
      default: return Promise.resolve(null);
    }
  },
};`;

/**
 * dict-media.js 之后：宿主 scheme handler 的替身。
 * - image://（图片）改成导出的 data: URL；
 * - dictmedia://（词典自带 .css）直接内联成 <style>：Fushi 由宿主按原字节回应样式表，内联后快照与活页面
 *   拿到的都是词典原始 CSS 文本，不会冒出宿主里不存在的 data: 样式表。取不到的样式表内联为空 <style>
 *   （Fushi 回 notFound，等价于没有规则）。
 */
const MEDIA_PATCH_JS = String.raw`
(() => {
  // 取不到的图片：Fushi 的 scheme handler 回 notFound（坏图）；这里用同样会加载失败的 data: URL，
  // 免得快照里留下自定义 scheme 请求。
  const MISSING_IMG = 'data:image/png;base64,';
  const orig = rewriteDictionaryMediaPath;
  window.rewriteDictionaryMediaPath = function (raw, dict) {
    const u = orig(raw, dict);
    if (u === null) return u;
    return window.__flHost.media[dict + '\n' + normalizeDictMediaPath(raw)] ?? MISSING_IMG;
  };
  // data:<mime>;base64,<字节> → UTF-8 文本（与 Fushi 回应的样式表字节同源）。
  const cssText = (path, dict) => {
    const url = window.__flHost.media[dict + '\n' + path];
    if (!url) return '';
    const comma = url.indexOf(',');
    const bin = atob(url.slice(comma + 1));
    const bytes = Uint8Array.from(bin, (c) => c.charCodeAt(0));
    return new TextDecoder().decode(bytes);
  };
  const LINK_RE = /^dictmedia:\/\/([^?]*)\?dictionary=(.*)$/;
  const fixLinks = (root) => {
    root.querySelectorAll('link[href^="dictmedia://"]').forEach((l) => {
      const m = LINK_RE.exec(l.getAttribute('href'));
      if (!m) return;
      const style = l.ownerDocument.createElement('style');
      style.setAttribute('data-fl-dictmedia', '');
      style.textContent = cssText(decodeURIComponent(m[1]), decodeURIComponent(m[2]));
      l.replaceWith(style);
    });
  };
  const origTree = rewriteDictLinksInTree;
  window.rewriteDictLinksInTree = function (root, dict) { origTree(root, dict); fixLinks(root); };
  const origStr = rewriteDictLinks;
  window.rewriteDictLinks = function (html, dict) {
    return origStr(html, dict).replace(
      /<link rel="stylesheet" href="dictmedia:\/\/([^?"]*)\?dictionary=([^"]*)">/g,
      (all, p, d) =>
        '<style data-fl-dictmedia="">' +
        cssText(decodeURIComponent(p), decodeURIComponent(d)).replace(/<\/style/gi, '<\\/style') +
        '</style>',
    );
  };
})();`;

/**
 * 宿主页面：对应 DictionaryPopupWebViewState._buildInlinePopupHtml（Windows 内联路径），
 * 多出字体表、宿主替身样式、桥替身与媒体补丁四个 head 元素。
 * @param {string} popupDir Fushi 的 fushi/assets/popup
 * @param {boolean} [offline] 离线抽样时只允许宿主自带的脚本
 * @returns {string}
 */
export function buildHostHtml(popupDir, offline = false) {
  // 与 Fushi 的内联路径同一转义：css 里 `</style`、js 里 `</script`。
  const read = (/** @type {string} */ f) =>
    readFileSync(join(popupDir, f), 'utf8').replaceAll(f.endsWith('.css') ? '</style' : '</script', f.endsWith('.css') ? '<\\/style' : '<\\/script');
  const scripts = [SHIM_JS, read('dict-media.js'), MEDIA_PATCH_JS, read('selection.js'), read('popup.js')];
  // 哈希只取自注入词典内容之前的宿主静态资源。浏览器解析 HTML 会统一换行。
  const hashes = scripts.map((src) => "'sha256-" +
    createHash('sha256').update(src.replace(/\r\n?/g, '\n')).digest('base64') + "'").join(' ');
  const policy = OFFLINE_POLICY + hashes;
  const guard = offline ? '<meta data-fl-local-only http-equiv="Content-Security-Policy" content="' + policy + '">' : '';
  return (
    '<!DOCTYPE html><html data-theme="light" style="--background-color:#fdf8fd"><head>' + guard +
    '<meta name="viewport" content="width=device-width,initial-scale=1.0,maximum-scale=1.0,user-scalable=no">' +
    FONT_HREFS.map((url) => `<link rel="stylesheet" href="${url}">`).join('') +
    `<style>${read('popup.css')}</style>` +
    `<style id="fl-host-lock">${HOST_LOCK_CSS}</style>` +
    scripts.map((src, i) => (i === 0 ? '<script data-fl-host-shim="">' : '<script>') + src + '</script>').join('') +
    '</head><body><div id="entries-container"></div></body></html>'
  );
}

/**
 * Fushi 默认设置下的静态设置段 + 词条段（buildPopupStaticSettingsJs / buildPopupEntriesJs 的默认值版本）。
 * @param {{ popupJson: string, kanjiResults: unknown[], styles: Record<string, string>, width: number, height: number,
 *   article: null | { dictionary: string, vertical: boolean } }} p
 * @returns {string}
 */
export function buildInjectJs(p) {
  // 主题：浅色、Material 3 Expressive（fushi-m3e）、app 内玻璃宿主（fushi-glass-host）；列数默认 3。
  const vars = {
    '--text-color': 'rgb(29, 27, 32)',
    '--background-color': 'rgb(253, 248, 253)',
    '--fushi-card-bg-rgb': '253, 248, 253',
    '--fushi-primary-highlight': 'rgba(103, 80, 164, 0.35)',
    '--md-primary': 'rgb(103, 80, 164)',
    '--md-on-primary': 'rgb(255, 255, 255)',
    '--md-on-surface': 'rgb(29, 27, 32)',
    '--md-on-surface-variant': 'rgb(73, 69, 79)',
    '--md-outline': 'rgb(121, 116, 126)',
    '--md-outline-variant': 'rgb(202, 196, 208)',
    '--md-surface-container': 'rgb(243, 237, 247)',
    '--md-surface-container-high': 'rgb(236, 230, 240)',
    '--md-surface-container-low': 'rgb(247, 242, 250)',
    '--md-surface-container-highest': 'rgb(230, 224, 233)',
    '--md-primary-container': 'rgb(234, 221, 255)',
    '--md-on-primary-container': 'rgb(33, 0, 93)',
    '--md-secondary-container': 'rgb(232, 222, 248)',
    '--md-on-secondary-container': 'rgb(29, 25, 43)',
    '--md-tertiary': 'rgb(125, 82, 96)',
    '--md-on-tertiary': 'rgb(255, 255, 255)',
    '--md-tertiary-container': 'rgb(255, 216, 228)',
    '--md-on-tertiary-container': 'rgb(49, 17, 29)',
    '--md-inverse-surface': 'rgb(50, 47, 53)',
    '--md-inverse-on-surface': 'rgb(245, 239, 247)',
    '--md-error': 'rgb(179, 38, 30)',
    '--fushi-radius-card': '12px',
    '--dict-columns': '3',
  };
  const setVars = Object.entries(vars)
    .map(([k, v]) => `document.documentElement.style.setProperty(${JSON.stringify(k)}, ${JSON.stringify(v)});`)
    .join('\n');
  const article = p.article
    ? `if (typeof window.__fushiSetArticle !== 'function') throw new Error('翻阅宿主缺少 __fushiSetArticle'); window.__fushiSetArticle(${JSON.stringify({ dictionary: p.article.dictionary, vertical: p.article.vertical, scale: 1, emptyLabel: '' })});`
    : '';
  return `
(function(){
  var w = ${p.width}, h = ${p.height};
  document.documentElement.style.setProperty('--fushi-popup-viewport-width', w + 'px');
  if (h > 0) document.documentElement.style.setProperty('--fushi-popup-viewport-height', h + 'px');
  window.__fushiPopupViewportWidth = w;
  window.__fushiPopupViewportHeight = h;
  window.__fushiApplyPopupViewport = function(){
    var width = Number(window.__fushiPopupViewportWidth) || 0;
    var z = parseFloat(document.documentElement.style.zoom);
    if (!(z > 0) || !isFinite(z)) z = 1;
    var container = document.getElementById('entries-container');
    var iw = window.innerWidth || 0, cw = document.documentElement.clientWidth || 0;
    var gutter = (iw > 0 && cw > 0) ? Math.max(0, iw - cw) : 0;
    window.__fushiPopupScrollbarGutter = gutter;
    if (container && width > 0) {
      var bodyStyle = getComputedStyle(document.body);
      var leftInset = parseFloat(bodyStyle.paddingLeft) || 0;
      var rightInset = parseFloat(bodyStyle.paddingRight) || 0;
      var layoutWidth = Math.max(0, (width - gutter) / z - leftInset - rightInset);
      container.style.width = layoutWidth + 'px';
      container.style.maxWidth = layoutWidth + 'px';
    }
    window.__fushiRelayoutPopupColumns && window.__fushiRelayoutPopupColumns();
  };
})();
document.documentElement.classList.toggle('eink', false);
document.documentElement.classList.toggle('fushi-glass-host', true);
document.documentElement.classList.toggle('fushi-solid-backdrop', false);
document.documentElement.classList.toggle('fushi-apple', false);
document.documentElement.classList.toggle('fushi-m3e', true);
document.documentElement.classList.toggle('fushi-reduced-motion', false);
document.documentElement.setAttribute('data-theme', 'light');
${setVars}
window.__fushiDictionaryLanguages = {};
window.__fushiLookupLanguage = 'ja';
window.__fushiDictionaryFontsConfigured = false;
document.documentElement.style.zoom = '1.0000';
window.__fushiApplyPopupViewport?.();
window.__fushiPopupUiScale = 1;
window.__fushiPopupFontSize = 16;
window.__fushiPopupWheelSpeed = 1;
window.__fushiPopupInstantScroll = false;
window.audioSources = ['fushi-default-audio'];
window.needsAudio = true;
window.lookupAudioVolume = 1;
window.__fushiWordAudioViaHost = false;
window.__fushiMinedCardActionNative = true;
window.__fushiMiningEnabled = true;
window.__fushiSrsEnabled = false;
window.__fushiSrsMiningTarget = false;
window.sentenceDraftEnabled = false;
window.embedMedia = true;
window.deduplicatePitchAccents = true;
window.__fushiUiLanguage = 'ja';
window.harmonicFrequency = true;
window.showExpressionTags = false;
window.collapseDictionaries = true;
window.compactGlossaries = false;
if (window.__fushiDictUnifiedStyle !== false) { window.__fushiDictUnifiedStyle = false; window.__fushiApplyDictUnifiedStyle?.(); }
window.autoExpandRows = 1;
window.collapsedDictionaryNames = [];
window.expandedDictionaryNames = [];
window.kanjiCollapsedDictionaryNames = [];
window.kanjiExpandedDictionaryNames = [];
window.hiddenDictionaryNames = [];
window.dictionaryDisplayNames = {};
window.dictionaryStyles = ${JSON.stringify(p.styles)};
window.globalDictCSS = "";
window.customDictCSS = {};
${article}
try { window.lookupEntries = JSON.parse(${JSON.stringify(p.popupJson)}); } catch (e) { window.lookupEntries = []; }
window.kanjiResults = ${JSON.stringify(p.kanjiResults)};
window.lookupPending = false;
window.lookupIdle = false;
window.__fushiRenderToken = 1;
window.__fushiResetPopupScroll?.();
window.__fushiPendingScrollTop = 0;
window.resetSentenceContextMirror?.();
window.resetSelectedDictionaries?.();
window.renderPopup();
true;`;
}

/** 页面里：等渲染稳定（popupRendered 已报、字体就绪、图片加载完、DOM 400ms 无变化、无运行中的有限动画）。 */
const WAIT_STABLE_JS = String.raw`(async () => {
  const t0 = performance.now();
  let last = performance.now();
  const mo = new MutationObserver(() => { last = performance.now(); });
  mo.observe(document, { subtree: true, childList: true, attributes: true, characterData: true });
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  while (performance.now() - t0 < 20000) {
    await sleep(50);
    if (window.__flHost.rendered === 0) continue;
    if (performance.now() - last < 400) continue;
    if (document.fonts.status !== 'loaded') continue;
    if ([...document.images].some((i) => !i.complete)) continue;
    if (document.getAnimations().some((a) => a.playState === 'running' && a.effect?.getTiming().iterations !== Infinity)) continue;
    break;
  }
  mo.disconnect();
  await document.fonts.ready;
  await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  return { rendered: window.__flHost.rendered, errors: window.__flHost.errors, timedOut: performance.now() - t0 >= 20000,
    adopted: document.adoptedStyleSheets.length };
})()`;

/**
 * 页面里执行的定格序列化器（主文档与 iframe 文档共用）。frames：data-fl-frame-idx → 已定格的 iframe 文档。
 * @param {Record<string, string>} frames
 * @param {string} lockCss
 * @param {string[]} fontHrefs
 * @param {boolean} isFrame
 * @param {string} skipAttr 带这个属性的元素（矩阵层序标记）不写进快照
 * @returns {string}
 */
export function freezeDocument(frames, lockCss, fontHrefs, isFrame, skipAttr) {
  // HTML 解析器遇到第二个 a 时会提前关闭前一个。只给主文档里动态嵌套的 HTML 锚点用占位标签。
  // 复用原宿主桥所在的 script 节点重建链接，不改变元素路径，不执行原页面的脚本或拼接词典内容。
  const nested = new Set(isFrame ? [] : [...document.querySelectorAll('a a')].filter((el) => el instanceof HTMLAnchorElement));
  const shim = document.head.querySelector('script[data-fl-host-shim]');
  if (nested.size && (!shim || document.querySelector('fl-frozen-anchor'))) {
    throw new Error('无法无歧义地保存嵌套链接');
  }
  function restoreAnchors() {
    document.addEventListener('DOMContentLoaded', () => {
      for (const placeholder of document.querySelectorAll('fl-frozen-anchor')) {
        const a = document.createElement('a');
        for (const attr of placeholder.attributes) a.setAttributeNode(attr.cloneNode());
        while (placeholder.firstChild) a.appendChild(placeholder.firstChild);
        placeholder.replaceWith(a);
      }
    }, { once: true });
  }
  const VOID = new Set(['area', 'base', 'br', 'col', 'embed', 'hr', 'img', 'input', 'link', 'meta', 'source', 'track', 'wbr']);
  const RAW = new Set(['style', 'script', 'xmp', 'iframe', 'noembed', 'noframes', 'plaintext', 'noscript']);
  const escText = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/ /g, '&nbsp;');
  const escAttr = (s) => s.replace(/&/g, '&amp;').replace(/"/g, '&quot;').replace(/ /g, '&nbsp;');
  // <style> 一律保留原始文本（引擎要测的正是对原始 CSS 的解析容错）。只有页面脚本经 CSSOM
  // （insertRule / deleteRule）改过、原文本已经表达不了当前规则时，才退回 CSSOM 序列化并计数。
  const stats = (window.__flFreezeStats = { cssom: 0, restoredAnchors: nested.size });
  const cssOf = (styleEl) => {
    const text = styleEl.textContent;
    const sheet = styleEl.sheet;
    if (!sheet) return text;
    try {
      // 构造样式表的 replaceSync 会静默丢弃 @import 规则（不抛错），所以比对时把活样式表里的
      // @import 也去掉，只比其余规则；@import 本身照原文本保留。
      const probe = new CSSStyleSheet();
      probe.replaceSync(text);
      const a = [...sheet.cssRules].filter((r) => !(r instanceof CSSImportRule)).map((r) => r.cssText);
      const b = [...probe.cssRules].map((r) => r.cssText);
      if (a.length === b.length && a.every((x, i) => x === b[i])) return text;
    } catch {
      // replaceSync 抛错（语法上无法构造）：无从比对，保守按原文本处理。
      return text;
    }
    stats.cssom++;
    return [...sheet.cssRules].map((r) => r.cssText).join('\n');
  };
  const out = [];
  const attrs = (el, drop, extra) => {
    let s = '';
    for (const a of el.attributes) {
      if (drop.has(a.name) || (/^on/i.test(a.name) && a.name.toLowerCase() in el)) {
        s += ` data-fl-frozen-${a.name}="${escAttr(a.value)}"`;
        continue;
      }
      s += ` ${a.name}="${escAttr(a.value)}"`;
    }
    for (const [k, v] of extra) s += ` ${k}="${escAttr(v)}"`;
    return s;
  };
  const NONE = new Set();
  const walk = (node, inRaw) => {
    if (node.nodeType === Node.TEXT_NODE) {
      out.push(inRaw ? node.data : escText(node.data));
      return;
    }
    if (node.nodeType === Node.COMMENT_NODE) {
      out.push(`<!--${node.data.replace(/--/g, '- -')}-->`);
      return;
    }
    if (node.nodeType !== Node.ELEMENT_NODE) return;
    const el = node;
    // 对照工具自己注入的矩阵层序标记（参考端会重新注入，且提取时跳过）不属于 Fushi 页面，不进快照。
    if (el.hasAttribute(skipAttr)) return;
    const tag = nested.has(el) ? 'fl-frozen-anchor'
      : el.namespaceURI === 'http://www.w3.org/1999/xhtml' ? el.localName : el.tagName;
    if (nested.size && el === shim) {
      out.push('<script data-fl-host-shim="">(' + restoreAnchors.toString() + ')();</script>');
      return;
    }
    const lower = el.localName;
    if (lower === 'script') {
      out.push(`<script${attrs(el, new Set(['type', 'src']), [['type', 'text/x-fl-frozen']])}></script>`);
      return;
    }
    if (lower === 'meta' && el.hasAttribute('data-fl-local-only')) {
      // 离线快照连宿主脚本也禁用；不能还原的动态 DOM 由原页面保真对照排除。
      const original = el.getAttribute('content') ?? '';
      const policy = original.replace(/script-src .*/, "script-src 'none'");
      out.push('<meta data-fl-local-only http-equiv="Content-Security-Policy" content="' + escAttr(policy) + '">');
      return;
    }
    if (lower === 'meta' && (el.getAttribute('http-equiv') || '').toLowerCase() === 'content-security-policy') {
      out.push(`<meta${attrs(el, new Set(['http-equiv']), [])}>`);
      return;
    }
    if (lower === 'style') {
      out.push(`<style${attrs(el, NONE, [])}>${cssOf(el).replace(/<\/style/gi, '<\\/style')}</style>`);
      return;
    }
    if (lower === 'iframe') {
      const idx = el.getAttribute('data-fl-frame-idx');
      const frozen = idx !== null && frames[idx] !== undefined ? frames[idx] : null;
      const drop = new Set(['sandbox', 'csp', 'srcdoc', 'src']);
      const extra = frozen !== null ? [['srcdoc', frozen]] : [];
      out.push(`<iframe${attrs(el, drop, extra)}></iframe>`);
      return;
    }
    out.push(`<${tag}${attrs(el, NONE, [])}>`);
    if (lower === 'template') {
      for (const c of el.content.childNodes) walk(c, false);
    } else if (!VOID.has(lower)) {
      if (el.shadowRoot && el.shadowRoot.mode === 'open') {
        out.push('<template shadowrootmode="open">');
        for (const c of el.shadowRoot.childNodes) walk(c, false);
        out.push('</template>');
      }
      for (const c of el.childNodes) walk(c, RAW.has(lower));
    }
    // iframe 文档：在 head 末尾补锁定字体与宿主替身样式（快照里没有沙箱 CSP，可直接引用本机字体）。
    // 只写进序列化结果，不动活页面（改活页面会让沙箱里的高度回报再触发一轮重排）。
    if (isFrame && lower === 'head') {
      for (const href of fontHrefs) out.push(`<link rel="stylesheet" data-fl-host="" href="${escAttr(href)}">`);
      out.push(`<style data-fl-host="">${lockCss}</style>`);
    }
    if (!VOID.has(lower)) out.push(`</${tag}>`);
  };
  const root = document.documentElement;
  out.push('<!DOCTYPE html>');
  walk(root, false);
  return out.join('');
}

/**
 * 页面里：解析器等价化——把脚本直接挂在 <table> 下的 <tr> 包进 <tbody>（HTML 解析器重新解析时本来就会补；
 * 在 CSS 表格模型里它原本就是匿名行组）。返回补出的 <tbody> 的元素路径（与 BoxNode.path 同口径，补完后的树）。
 * @param {string} skipAttr 路径计数时跳过带这个属性的元素（与 extract.mjs 同口径）
 * @param {boolean} [detached] 在副本中提取行组路径，不触发宿主监听器
 * @returns {string[]}
 */
export function parserNormalize(skipAttr, detached = false) {
  // 离线模式在非活跃文档中模拟重新解析会创建的行组，既不影响原页面 CSS，
  // 也不会触发 ResizeObserver 再把临时高度写入要冻结的快照。
  const root = detached
    ? document.implementation.createHTMLDocument('').importNode(document.documentElement, true)
    : document.documentElement;
  const added = [];
  for (const table of root.querySelectorAll('table')) {
    let run = null;
    for (const c of [...table.childNodes]) {
      if (c.nodeType === Node.ELEMENT_NODE && c.localName === 'tr') {
        if (!run) {
          run = root.ownerDocument.createElement('tbody');
          table.insertBefore(run, c);
          added.push(run);
        }
        run.appendChild(c);
      } else if (c.nodeType === Node.ELEMENT_NODE) {
        run = null;
      } else if (run && c.nodeType === Node.TEXT_NODE && /^[ \t\n\f\r]*$/.test(c.data)) {
        run.appendChild(c);
      } else if (run && c.nodeType === Node.COMMENT_NODE) {
        run.appendChild(c);
      } else {
        run = null;
      }
    }
  }
  const pathOf = (el) => {
    const parts = [];
    while (el && el !== root) {
      parts.unshift([...el.parentElement.children].filter((c) => !c.hasAttribute(skipAttr)).indexOf(el));
      el = el.parentElement;
    }
    return parts.join('/');
  };
  return added.map(pathOf);
}

/**
 * 页面里：每个元素的机制特征（路径与 extract.mjs 的 BoxNode.path 同口径）。
 * @param {Record<string, string>} dictAnon 词典名 → 匿名编号
 * @param {string[]} yomitanDicts Yomitan 来源词典的匿名编号
 * @param {string} skipAttr 跳过带这个属性的元素（矩阵层序标记）
 * @returns {Array<{ path: string, mechs: string[], dict: string | null, sc: boolean, display: string }>}
 */
function collectFeatures(dictAnon, yomitanDicts, skipAttr) {
  const res = [];
  const px = (v) => parseFloat(v) || 0;
  const hasBox = (cs, side) => px(cs[`padding${side}`]) || px(cs[`border${side}Width`]) || px(cs[`margin${side}`]);
  const REPLACED = new Set(['img', 'video', 'canvas', 'object', 'embed', 'picture']);
  const FORM = new Set(['input', 'button', 'select', 'textarea']);
  const walk = (el, path, inheritedSc) => {
    const cs = getComputedStyle(el);
    const tag = el.localName;
    const m = [];
    const d = cs.display;
    if (tag === 'iframe') m.push('iframe');
    if (tag === 'svg' || el.namespaceURI === 'http://www.w3.org/2000/svg') m.push('svg');
    if (REPLACED.has(tag)) m.push('replaced-img');
    if (FORM.has(tag)) m.push('form-control');
    if (d.includes('table') || tag === 'table') m.push('table');
    if (d.includes('grid')) m.push('grid');
    if (d.includes('flex')) m.push('flex');
    const parentDisplay = el.parentElement ? getComputedStyle(el.parentElement).display : '';
    if (parentDisplay.includes('flex')) m.push('flex');
    if (parentDisplay.includes('grid')) m.push('grid');
    if (cs.columnCount !== 'auto' || cs.columnWidth !== 'auto') m.push('multicol');
    if (cs.float !== 'none') m.push('float');
    if (cs.position === 'absolute' || cs.position === 'fixed') m.push('position-abs');
    if (cs.position === 'sticky') m.push('position-sticky');
    if (cs.position === 'relative' && (cs.top !== 'auto' || cs.left !== 'auto' || cs.right !== 'auto' || cs.bottom !== 'auto')) m.push('position-relative-offset');
    if (cs.transform !== 'none') m.push('transform');
    if (cs.zoom && cs.zoom !== '1' && cs.zoom !== 'normal') m.push('zoom');
    if (cs.writingMode !== 'horizontal-tb') m.push('vertical-writing');
    if (cs.textCombineUpright && cs.textCombineUpright !== 'none') m.push('text-combine');
    if (tag === 'ruby' || tag === 'rt' || tag === 'rp' || d.startsWith('ruby')) m.push('ruby');
    if (d === 'list-item') m.push('list-marker');
    for (const pseudo of ['::before', '::after']) {
      const pc = getComputedStyle(el, pseudo).content;
      if (pc && pc !== 'none' && pc !== 'normal') { m.push('pseudo-content'); break; }
    }
    if (d === 'inline' && (hasBox(cs, 'Left') || hasBox(cs, 'Right') || hasBox(cs, 'Top') || hasBox(cs, 'Bottom'))) m.push('inline-box-model');
    if (d === 'inline-block' || d === 'inline-flex' || d === 'inline-grid' || d === 'inline-table') m.push('inline-block');
    if (cs.verticalAlign !== 'baseline' && d.startsWith('inline')) m.push('vertical-align');
    if (tag === 'details' || tag === 'summary') m.push('details-summary');
    if (cs.overflowX !== 'visible' || cs.overflowY !== 'visible') m.push('overflow-clip');
    if (d === 'none') m.push('display-none');
    if (d === 'contents') m.push('display-contents');
    if (cs.webkitLineClamp && cs.webkitLineClamp !== 'none') m.push('line-clamp');
    if (cs.textOverflow === 'ellipsis') m.push('text-overflow');
    if (cs.whiteSpace !== 'normal' && cs.whiteSpace !== 'nowrap') m.push('white-space-pre');
    if (cs.whiteSpace === 'nowrap' || cs.textWrapMode === 'nowrap') m.push('nowrap');
    if (cs.letterSpacing !== 'normal' || cs.wordSpacing !== '0px') m.push('spacing');
    if (px(cs.textIndent)) m.push('text-indent');
    if (cs.textAlign === 'justify') m.push('justify');
    if (cs.boxSizing === 'border-box') m.push('border-box');
    if (cs.aspectRatio && cs.aspectRatio !== 'auto') m.push('aspect-ratio');
    if (cs.minWidth !== '0px' && cs.minWidth !== 'auto') m.push('min-max-size');
    if (cs.maxWidth !== 'none' || cs.maxHeight !== 'none') m.push('min-max-size');
    if (cs.wordBreak !== 'normal' || cs.overflowWrap !== 'normal' || cs.lineBreak !== 'auto') m.push('line-breaking');
    const dictEl = el.closest('[data-dictionary]');
    const dict = dictEl ? dictAnon[dictEl.getAttribute('data-dictionary')] ?? 'other' : null;
    const cls = typeof el.className === 'string' ? el.className : '';
    const isSc = inheritedSc || /(^|\s)(gloss-sc-|structured-content)/.test(cls) || [...el.attributes].some((a) => a.name.startsWith('data-sc'));
    const sc = isSc && dict !== null && yomitanDicts.includes(dict);
    res.push({ path, mechs: [...new Set(m)], dict, sc, display: d });
    let i = 0;
    for (const c of el.children) {
      if (c.hasAttribute(skipAttr)) continue;
      walk(c, path === '' ? String(i) : `${path}/${i}`, isSc);
      i++;
    }
  };
  walk(document.documentElement, '', false);
  return res;
}

/**
 * 页面里：Yomitan structured-content 用到的 CSS 特性（只取标准属性名与标准关键字取值类，不含内容）。
 * @param {string[]} yomitanDicts Yomitan 来源词典的匿名编号
 * @param {Record<string, string>} dictAnon 词典名 → 匿名编号
 * @param {string[]} counterStyles 标准计数样式名白名单
 * @returns {Record<string, number>}
 */
function collectScCss(yomitanDicts, dictAnon, counterStyles) {
  const counts = {};
  const bump = (k) => { counts[k] = (counts[k] || 0) + 1; };
  const els = document.querySelectorAll('[data-dictionary] *');
  for (const el of els) {
    const dictEl = el.closest('[data-dictionary]');
    const dict = dictAnon[dictEl.getAttribute('data-dictionary')];
    if (!yomitanDicts.includes(dict)) continue;
    const cls = typeof el.className === 'string' ? el.className : '';
    if (!/(^|\s)gloss-sc-/.test(cls) && !el.closest('[class*="gloss-sc-"]')) continue;
    // 只记标准属性名：--* 自定义属性名由词典作者命名，可能带出内容，丢弃。
    const std = (p) => !p.startsWith('--') && p in document.documentElement.style;
    for (let i = 0; i < el.style.length; i++) if (std(el.style[i])) bump(`inline:${el.style[i]}`);
    const cs = getComputedStyle(el);
    bump(`display:${cs.display}`);
    if (cs.float !== 'none') bump('float');
    if (cs.position !== 'static') bump(`position:${cs.position}`);
    if (cs.verticalAlign !== 'baseline') bump(`vertical-align:${/^-?[\d.]/.test(cs.verticalAlign) ? '<length>' : cs.verticalAlign}`);
    if (cs.writingMode !== 'horizontal-tb') bump(`writing-mode:${cs.writingMode}`);
    if (cs.listStyleType !== 'disc' && cs.display === 'list-item') {
      const t = cs.listStyleType.startsWith('"') ? '<string>' : cs.listStyleType;
      // 自定义 @counter-style 名由词典作者命名，只记标准计数样式。
      if (t === '<string>' || counterStyles.includes(t)) bump(`list-style-type:${t}`);
    }
    if (cs.whiteSpace !== 'normal') bump(`white-space:${cs.whiteSpace}`);
    if (cs.borderTopStyle !== 'none' || cs.borderLeftStyle !== 'none' || cs.borderBottomStyle !== 'none' || cs.borderRightStyle !== 'none') bump('border');
    if (cs.borderTopLeftRadius !== '0px') bump('border-radius');
    if (cs.backgroundImage !== 'none') bump('background-image');
    if (cs.textDecorationLine !== 'none') bump(`text-decoration:${cs.textDecorationLine}`);
    for (const pseudo of ['::before', '::after']) {
      const pc = getComputedStyle(el, pseudo).content;
      if (pc && pc !== 'none' && pc !== 'normal') bump(`pseudo${pseudo}`);
    }
    if (cs.display === 'inline' && (parseFloat(cs.paddingLeft) || parseFloat(cs.borderLeftWidth) || parseFloat(cs.marginLeft))) bump('inline-box-model');
    if (el.localName === 'img') bump('img');
    if (el.localName === 'ruby') bump('ruby');
    if (cs.fontSize !== getComputedStyle(el.parentElement).fontSize) bump('font-size-change');
    if (cs.fontWeight !== getComputedStyle(el.parentElement).fontWeight) bump('font-weight-change');
  }
  // 词典 styles.css 里出现的属性名（经 popup 作用域化后的样式表）。
  for (const st of document.querySelectorAll('style.fushi-dict-style')) {
    const dict = dictAnon[st.getAttribute('data-dictionary')];
    if (!yomitanDicts.includes(dict)) continue;
    const visit = (rules) => {
      for (const r of rules) {
        if (r.style) for (let i = 0; i < r.style.length; i++) if (!r.style[i].startsWith('--')) bump(`styles.css:${r.style[i]}`);
        if (r.cssRules) visit(r.cssRules);
        if (r.constructor.name === 'CSSMediaRule') bump('styles.css:@media');
      }
    };
    try { visit(st.sheet.cssRules); } catch { /* 跨源样式表不可读 */ }
  }
  return counts;
}

/**
 * 渲染一个 case × 宿主：原页面 L1、快照 HTML、特征。
 * @param {Cdp} cdp
 * @param {{ hostFile: string, hostKey: keyof typeof HOSTS, payload: any, styles: Record<string,string>,
 *   dictAnon: Record<string,string>, yomitanDicts: string[], outSnapshot: string, outLive: string, outFeatures: string,
 *   offline?: boolean, timeout: number }} job
 * @returns {Promise<{ ok: boolean, note?: string }>}
 */
async function renderOne(cdp, job) {
  const host = HOSTS[job.hostKey];
  const [vw, vh] = host.viewport.split('x').map(Number);
  // #41：窗口按宿主视口创建、浏览器以矩阵 DPR 启动（见 main），原生度量从第一帧起就是矩阵取值。
  const targetId = await createPageTarget(cdp, { width: vw, height: vh });
  let offFetch = () => {};
  try {
    const { sessionId: sid } = await cdp.send('Target.attachToTarget', { targetId, flatten: true });
    // #41：设备模拟对导航后的新文档异步补发；原生度量与矩阵不同则首次布局之后才落地、引出样式重算。
    // 先确认原生度量已等于矩阵取值，下面的设备模拟才是空操作。
    await assertNativeMetrics(cdp, sid, { vw, vh, dpr: MATRIX.dpr });
    await Promise.all([
      cdp.send('Page.enable', {}, sid),
      cdp.send('DOM.enable', {}, sid),
      cdp.send('Runtime.enable', {}, sid),
      cdp.send('Fetch.enable', { patterns: [{ urlPattern: '*://*' }] }, sid),
      // #41：并发时别的页面开关窗口会改变本窗口的激活 / 焦点状态；焦点模拟让每个页面始终聚焦且激活。
      cdp.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sid),
      cdp.send('Emulation.setDeviceMetricsOverride', { width: vw, height: vh, deviceScaleFactor: MATRIX.dpr, mobile: false }, sid),
      cdp.send('Page.addScriptToEvaluateOnNewDocument', { source: buildMatrixInjectScript(MATRIX) }, sid),
    ]);
    if (job.offline) {
      await cdp.send('Network.enable', {}, sid);
      await cdp.send('Network.emulateNetworkConditions', {
        offline: true, latency: 0, downloadThroughput: 0, uploadThroughput: 0,
      }, sid);
    }
    let blocked = 0;
    offFetch = cdp.on('Fetch.requestPaused', sid, (params) => {
      const url = params.request?.url ?? '';
      if (/^(file:|data:|about:|blob:)/i.test(url)) {
        cdp.send('Fetch.continueRequest', { requestId: params.requestId }, sid).catch(() => {});
        return;
      }
      blocked++;
      cdp.send('Fetch.failRequest', { requestId: params.requestId, errorReason: 'BlockedByClient' }, sid).catch(() => {});
    });
    await navigateAndWaitLoad(cdp, sid, pathToFileURL(job.hostFile).href);
    const p = job.payload;
    const dictNames = p.dictionaries;
    const styles = Object.fromEntries(dictNames.filter((n) => job.styles[n] !== undefined).map((n) => [n, job.styles[n]]));
    let popupJson = p.popupJson;
    let article = null;
    if (host.article) {
      // 翻阅整条阅读：DictionarySearchResult(entries: 每条记录一个 DictionaryEntry(meaning: html))，popupJson 为空，
      // 走 buildLookupEntriesJson：按 word + 读音（空→word）分组、content = jsonEncode(html)。
      const groups = JSON.parse(p.popupJson);
      const g0 = groups[0];
      const word = g0.expression;
      const glossaries = groups
        .filter((g) => g.expression === word)
        .flatMap((g) => g.glossaries.filter((x) => x.dictionary === dictNames[0]))
        .map((x) => ({ dictionary: x.dictionary, content: x.content, definitionTags: '', termTags: '' }));
      popupJson = JSON.stringify([{ expression: word, reading: '', matched: word, rules: [], deinflectionTrace: [], glossaries, frequencies: [], pitches: [] }]);
      article = { dictionary: dictNames[0], vertical: host.article.vertical };
    }
    const setData = `window.__flHost.media = ${JSON.stringify(p.media)}; window.__flHost.assets = ${JSON.stringify(p.assets)}; true;`;
    const ev = async (/** @type {string} */ expression, awaitPromise = false) => {
      const r = await cdp.send('Runtime.evaluate', { expression, awaitPromise, returnByValue: true }, sid, job.timeout);
      if (r.exceptionDetails) throw new Error(`页面脚本异常：${r.exceptionDetails.exception?.description?.split('\n')[0] ?? r.exceptionDetails.text}`);
      return r.result?.value;
    };
    if (job.offline && !(await ev("Boolean(document.head.querySelector('meta[data-fl-local-only]'))"))) {
      throw new Error('未能验证离线策略，拒绝加载样本');
    }
    await ev(setData);
    await ev(buildInjectJs({ popupJson, kanjiResults: p.kanjiResults ?? [], styles, width: vw, height: vh, article }));
    const stable = await ev(WAIT_STABLE_JS, true);
    if (stable.timedOut) throw new Error('宿主渲染未在时限内稳定，拒绝生成快照');
    // 合并相邻文本节点、删空文本节点：重新解析时本来就会合并，不改布局。
    await ev('document.documentElement.normalize(); true;');

    // 沙箱 iframe：逐个进 frame 定格。
    const frames = {};
    const { frameTree } = await cdp.send('Page.getFrameTree', {}, sid);
    let frameIdx = 0;
    let cssomStyles = 0;
    for (const child of frameTree.childFrames ?? []) {
      const frameId = child.frame.id;
      const owner = await cdp.send('DOM.getFrameOwner', { frameId }, sid).catch(() => null);
      if (!owner) continue;
      const { object } = await cdp.send('DOM.resolveNode', { backendNodeId: owner.backendNodeId }, sid);
      const idx = String(frameIdx++);
      await cdp.send('Runtime.callFunctionOn', { objectId: object.objectId, functionDeclaration: `function(){ this.setAttribute('data-fl-frame-idx', ${JSON.stringify(idx)}); }` }, sid);
      const world = await cdp.send('Page.createIsolatedWorld', { frameId, worldName: 'fl-freeze' }, sid);
      frames[idx] = await evaluateString(
        cdp,
        sid,
        `(${freezeDocument.toString()})({}, ${JSON.stringify(HOST_LOCK_CSS)}, ${JSON.stringify(FONT_HREFS)}, true, ${JSON.stringify(LAYER_ORDER_ATTR)})`,
        { contextId: world.executionContextId },
      );
      const fs = await cdp.send('Runtime.evaluate', { expression: 'window.__flFreezeStats?.cssom ?? 0', returnByValue: true, contextId: world.executionContextId }, sid);
      cssomStyles += Number(fs.result?.value ?? 0);
    }
    await ev('new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(() => r(true))))', true);

    // 原页面 L1（与参考端同一个提取脚本），取在 Fushi 真实 DOM 上。
    const tree = await evaluateString(cdp, sid, EXTRACT_JS);
    // 之后才做解析器等价化（补 <tbody>）。补出来的元素在 Fushi DOM 里没有对应，保真比对时从快照 L1 里
    // 摘掉（子节点上提）再比；补完不在活页面上重新取几何（Blink 对动态插入的行组不重算折叠边框几何）。
    const parserFixes = await ev(`(${parserNormalize.toString()})(${JSON.stringify(LAYER_ORDER_ATTR)}, ${Boolean(job.offline)})`);
    // 记录动态链接数量；恢复后仍需与未改写的原始 DOM 逐项核对。
    const nestedAnchors = await ev(`document.querySelectorAll('a a').length`);
    const features = JSON.parse(
      await evaluateString(cdp, sid, `JSON.stringify((${collectFeatures.toString()})(${JSON.stringify(job.dictAnon)}, ${JSON.stringify(job.yomitanDicts)}, ${JSON.stringify(LAYER_ORDER_ATTR)}))`),
    );
    const scCss = await ev(
      `(${collectScCss.toString()})(${JSON.stringify(job.yomitanDicts)}, ${JSON.stringify(job.dictAnon)}, ${JSON.stringify([...STANDARD_COUNTER_STYLES])})`,
    );
    const html = await evaluateString(cdp, sid, `(${freezeDocument.toString()})(${JSON.stringify(frames)}, '', [], false, ${JSON.stringify(LAYER_ORDER_ATTR)})`);
    cssomStyles += Number(await ev('window.__flFreezeStats?.cssom ?? 0'));
    const restoredAnchors = Number(await ev('window.__flFreezeStats.restoredAnchors'));
    if (job.offline && !isOfflineSnapshot(html)) throw new Error('快照未满足离线限制，拒绝写出');
    mkdirSync(dirname(job.outSnapshot), { recursive: true });
    writeFileSync(job.outSnapshot, html);
    const variant = variantOf(host.viewport);
    const dump = {
      schema: SCHEMA,
      meta: { engine: 'live-host', case_id: resolveCaseId(job.outSnapshot), variant, viewport: { width: vw, height: vh }, device_pixel_ratio: MATRIX.dpr },
      root: JSON.parse(tree),
    };
    mkdirSync(dirname(job.outLive), { recursive: true });
    writeFileSync(job.outLive, JSON.stringify(dump));
    mkdirSync(dirname(job.outFeatures), { recursive: true });
    writeFileSync(job.outFeatures, JSON.stringify({ stable: { ...stable, offline: Boolean(job.offline), blocked, frames: frameIdx, parserFixes, nestedAnchors, restoredAnchors, cssomStyles }, features, scCss }));
    return { ok: true };
  } finally {
    offFetch();
    await cdp.send('Target.closeTarget', { targetId }).catch(() => {});
  }
}

/**
 * 读导出物，返回 (case, 宿主) 任务清单。
 * @param {{ work: string, only: string[] }} opt
 */
export function loadJobs(opt) {
  const exportDir = join(opt.work, 'export');
  const meta = JSON.parse(readFileSync(join(exportDir, 'dictionaries.local.json'), 'utf8'));
  /** @type {Record<string, string>} */
  const formatOf = {};
  /** @type {Record<string, string>} */
  const dictAnon = {};
  for (const d of meta.dictionaries) {
    formatOf[d.anon] = d.format;
    dictAnon[d.name] = d.anon;
  }
  const yomitanDicts = meta.dictionaries.filter((d) => d.format === 'yomitan').map((d) => d.anon);
  // 老导出没有本轮清单；新导出不能混进之前抽样留下的条目。
  const manifest = meta.caseIds ?? readdirSync(join(exportDir, 'cases'))
    .filter((f) => f.endsWith('.json'))
    .map((f) => f.replace(/\.json$/, ''));
  if (!Array.isArray(manifest) || manifest.some((id) => typeof id !== 'string' || !/^(d\d+-e|q)\d+$/.test(id))) {
    throw new Error('非法词典抽样编号');
  }
  const cases = manifest
    .filter((id) => opt.only.length === 0 || opt.only.includes(id))
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  /** @type {Array<{ id: string, hostKey: keyof typeof HOSTS, format: string }>} */
  const jobs = [];
  for (const id of cases) {
    const dict = id.startsWith('q') ? null : id.split('-')[0];
    const format = dict ? formatOf[dict] : 'lookup';
    jobs.push({ id, hostKey: 'popup', format });
    if (format === 'mdx') {
      jobs.push({ id, hostKey: 'article-h', format });
      jobs.push({ id, hostKey: 'article-v', format });
    }
  }
  if (jobs.length === 0) throw new Error('没有可用词典样本，请检查导出和 --only');
  return { jobs, dictAnon, yomitanDicts, formatOf };
}

/**
 * snapshot 步骤：全部 case × 宿主渲染定格。
 * @param {{ work: string, only: string[], chrome: string, offline?: boolean, fushiRepo: string, articleRepo: string, concurrency: number }} opt
 * @returns {Promise<number>} 失败的 case × 宿主数
 */
export async function runSnapshots(opt) {
  if (!opt.chrome || !existsSync(opt.chrome)) throw new Error('snapshot 需要 --chrome（chrome-headless-shell）');
  const { jobs, dictAnon, yomitanDicts } = loadJobs(opt);
  const styles = JSON.parse(readFileSync(join(opt.work, 'export', 'styles.json'), 'utf8'));
  const hostDir = join(opt.work, 'host');
  mkdirSync(hostDir, { recursive: true });
  const popupHost = join(hostDir, 'popup-host.html');
  const articleHost = join(hostDir, 'article-host.html');
  writeFileSync(popupHost, buildHostHtml(join(opt.fushiRepo, 'fushi', 'assets', 'popup'), opt.offline));
  if (jobs.some((j) => j.hostKey !== 'popup')) {
    if (!opt.articleRepo) throw new Error('MDX 翻阅样本需要 --article-repo');
    writeFileSync(articleHost, buildHostHtml(join(opt.articleRepo, 'fushi', 'assets', 'popup'), opt.offline));
  }
  const timeout = 60000;
  // #41：以矩阵 DPR 固定浏览器原生设备像素比，设备模拟不再改变缩放。
  const { proc, transport, profile } = await launch(opt.chrome, timeout, { deviceScaleFactor: MATRIX.dpr });
  let failures = 0;
  let done = 0;
  try {
    const cdp = await Cdp.connect(transport, timeout);
    let next = 0;
    const worker = async () => {
      while (next < jobs.length) {
        const j = jobs[next++];
        const payload = JSON.parse(readFileSync(join(opt.work, 'export', 'cases', `${j.id}.json`), 'utf8'));
        try {
          if (opt.offline) payload.assets = {};
          const r = await renderOne(cdp, {
            offline: opt.offline,
            hostFile: j.hostKey === 'popup' ? popupHost : articleHost,
            hostKey: j.hostKey,
            payload,
            styles,
            dictAnon,
            yomitanDicts,
            outSnapshot: join(opt.work, 'snapshots', j.hostKey, `${j.id}.html`),
            outLive: join(opt.work, 'live', j.hostKey, `${j.id}.json`),
            outFeatures: join(opt.work, 'features', j.hostKey, `${j.id}.json`),
            timeout,
          });
          if (r.note) console.log(`[snapshot] ${j.hostKey}/${j.id}：${r.note}`);
        } catch (e) {
          failures++;
          console.error(`[snapshot] ✗ ${j.hostKey}/${j.id}：${e instanceof Error ? e.message : String(e)}`);
        }
        done++;
        if (done % 50 === 0) console.log(`[snapshot] ${done}/${jobs.length}`);
      }
    };
    await Promise.all(Array.from({ length: Math.min(opt.concurrency, jobs.length) }, worker));
    cdp.ws.close();
  } finally {
    proc.kill();
    await new Promise((ok) => (proc.exitCode !== null ? ok(undefined) : proc.once('exit', ok)));
    try {
      rmSync(profile, { recursive: true, force: true });
    } catch {
      // Windows 上 Chromium 子进程偶尔晚一点释放文件锁；临时目录留给系统清理。
    }
  }
  console.log(`[snapshot] 完成 ${jobs.length - failures}/${jobs.length}`);
  return failures;
}
