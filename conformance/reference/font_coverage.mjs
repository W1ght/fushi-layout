// 字体回退守卫（静态模型），供拿不到「实际用了哪些平台字体」的参考端使用（WebKit：WKWebView 宿主）。
//
// Chromium 参考端用 CSS.getPlatformFontsForNode 直接问排版引擎每个节点实际用了哪些字体，是精确的。
// WKWebView 没有等价接口，这里按 CSS 字体匹配规则做一个保守的静态判定：
// 1. 锁定字体 = fonts.json 登记且通过哈希校验的各样式表中的 @font-face（族名 → 文件 → cmap 覆盖 + unicode-range）；
// 2. 页面里每段会被渲染的文字（文本节点、::before / ::after 的 content、::marker、着重号、省略号、
//    自动断字连字符、表单控件的值与占位符）连同它的计算后 font-family 列表一起取出；
// 3. 逐个扩展字素簇按 font-family 顺序找第一个能覆盖它的族：
//    - 在找到之前先遇到非锁定族（通用族、系统字体名、用例自带 @font-face）→ 判失败；
//    - 列表里没有任何锁定族覆盖 → 会落到系统回退 → 判失败；
//    - 覆盖了首个字符却不覆盖簇内全部字符（组合附加符等）→ 浏览器可能整簇改用系统字体 → 判失败；
// 4. 用到的锁定族必须在 document.fonts 里有 status === 'loaded' 的 FontFace（没链接 fonts.css 时
//    同名族会被当成本地字体名去系统里找）。
// 宁可红：模型拿不准的情况（未知的 list-style-type 等）一律判失败。不等价之处见 docs/conformance.md。
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';

import { LAYER_ORDER_ATTR } from './matrix_inject.mjs';

/** @typedef {{ family: string, file: string, ranges: Array<[number, number]> | null }} LockedFace */
/** @typedef {{ families: string, text: string, where: string }} TextUsage */
/** @typedef {{ usages: TextUsage[], faces: Array<{ family: string, status: string }>, unknown: string[] }} PageFontReport */

/**
 * format 14 的 U+FE0F（VS16）记录。单色 cmap 命中 U+2764 并不能保证「❤️」不回退。
 * 默认映射仍须在主 cmap 命中，非默认映射须有非零字形；调用方会另查主 cmap 与 unicode-range。
 * @param {DataView} dv
 * @param {number} base
 * @param {Set<number>} out
 */
function collectEmojiVariants(dv, base, out) {
  const u24 = (p) => dv.getUint16(p) * 256 + dv.getUint8(p + 2);
  for (let i = 0; i < dv.getUint32(base + 6); i++) {
    const record = base + 10 + i * 11;
    if (u24(record) !== 0xfe0f) continue;
    const defaults = dv.getUint32(record + 3);
    const alternates = dv.getUint32(record + 7);
    if (defaults) {
      const start = base + defaults;
      for (let j = 0; j < dv.getUint32(start); j++) {
        const p = start + 4 + j * 4;
        const cp = u24(p);
        for (let k = 0; k <= dv.getUint8(p + 3); k++) out.add(cp + k);
      }
    }
    if (alternates) {
      const start = base + alternates;
      for (let j = 0; j < dv.getUint32(start); j++) {
        const p = start + 4 + j * 5;
        if (dv.getUint16(p + 3)) out.add(u24(p));
      }
    }
  }
}

/**
 * 解析 TrueType / OpenType 字体的 cmap，返回映射到非 0 字形的码位集合。
 * 支持 (3,10)/(0,4)/(0,6) 的 format 12 与 (3,1)/(0,3)/(0,*) 的 format 4。
 * @param {Uint8Array} buf
 * @param {Set<number>} [emojiVariants] 需要收集 VS16 记录时传入空集合
 * @returns {Set<number>}
 */
export function parseCmap(buf, emojiVariants) {
  const dv = new DataView(buf.buffer, buf.byteOffset, buf.byteLength);
  const numTables = dv.getUint16(4);
  let cmapOffset = -1;
  for (let i = 0; i < numTables; i++) {
    const rec = 12 + i * 16;
    const tag = String.fromCharCode(buf[rec], buf[rec + 1], buf[rec + 2], buf[rec + 3]);
    if (tag === 'cmap') cmapOffset = dv.getUint32(rec + 8);
  }
  if (cmapOffset < 0) throw new Error('字体没有 cmap 表');
  const n = dv.getUint16(cmapOffset + 2);
  /** @type {Array<{ score: number, offset: number }>} */
  const subtables = [];
  for (let i = 0; i < n; i++) {
    const rec = cmapOffset + 4 + i * 8;
    const platform = dv.getUint16(rec);
    const encoding = dv.getUint16(rec + 2);
    const offset = cmapOffset + dv.getUint32(rec + 4);
    const format = dv.getUint16(offset);
    if (emojiVariants && platform === 0 && encoding === 5 && format === 14) {
      collectEmojiVariants(dv, offset, emojiVariants);
    }
    let score = 0;
    if (format === 12 && (platform === 0 || (platform === 3 && encoding === 10))) score = 2;
    else if (format === 4 && (platform === 0 || (platform === 3 && encoding === 1))) score = 1;
    if (score > 0) subtables.push({ score, offset });
  }
  subtables.sort((a, b) => b.score - a.score);
  if (subtables.length === 0) throw new Error('字体没有可用的 Unicode cmap 子表（format 4 / 12）');
  const { score, offset } = subtables[0];
  /** @type {Set<number>} */
  const out = new Set();
  if (score === 2) {
    const groups = dv.getUint32(offset + 12);
    for (let g = 0; g < groups; g++) {
      const p = offset + 16 + g * 12;
      const start = dv.getUint32(p);
      const end = dv.getUint32(p + 4);
      const glyph = dv.getUint32(p + 8);
      for (let cp = start; cp <= end; cp++) {
        if (glyph + (cp - start) !== 0) out.add(cp);
      }
    }
    return out;
  }
  const segX2 = dv.getUint16(offset + 6);
  const ends = offset + 14;
  const starts = ends + segX2 + 2;
  const deltas = starts + segX2;
  const rangeOffsets = deltas + segX2;
  for (let s = 0; s < segX2 / 2; s++) {
    const end = dv.getUint16(ends + s * 2);
    const start = dv.getUint16(starts + s * 2);
    const delta = dv.getInt16(deltas + s * 2);
    const ro = dv.getUint16(rangeOffsets + s * 2);
    for (let cp = start; cp <= end && cp !== 0xffff; cp++) {
      let glyph;
      if (ro === 0) {
        glyph = (cp + delta) & 0xffff;
      } else {
        const at = rangeOffsets + s * 2 + ro + (cp - start) * 2;
        glyph = dv.getUint16(at);
        if (glyph !== 0) glyph = (glyph + delta) & 0xffff;
      }
      if (glyph !== 0) out.add(cp);
    }
  }
  return out;
}

/**
 * 解析 unicode-range 描述符（如 `U+0000-00FF, U+4??`）。
 * @param {string} v
 * @returns {Array<[number, number]>}
 */
export function parseUnicodeRange(v) {
  return v.split(',').map((part) => {
    const m = /^u\+([0-9a-f]{1,6})(?:-([0-9a-f]{1,6}))?$/i.exec(part.trim());
    const wildcard = /^u\+([0-9a-f]*\?{1,5})$/i.exec(part.trim())?.[1];
    if (!m && (!wildcard || wildcard.length > 6)) throw new Error('非法 unicode-range：' + part);
    const lo = Number.parseInt(m ? m[1] : wildcard.replaceAll('?', '0'), 16);
    const hi = Number.parseInt(m ? (m[2] ?? m[1]) : wildcard.replaceAll('?', 'F'), 16);
    if (lo > hi || hi > 0x10ffff) throw new Error('非法 unicode-range：' + part);
    return /** @type {[number, number]} */ ([lo, hi]);
  });
}

/**
 * 从 fonts.css 文本解析锁定的 @font-face（族名、文件路径、unicode-range）。
 * @param {string} css
 * @param {string} baseDir fonts.css 所在目录（解析 url()）
 * @returns {LockedFace[]}
 */
export function parseLockedFaces(css, baseDir) {
  const text = css.replace(/\/\*[\s\S]*?\*\//g, '');
  /** @type {LockedFace[]} */
  const faces = [];
  for (const m of text.matchAll(/@font-face\s*\{([^}]*)\}/g)) {
    const body = m[1];
    const family = /font-family\s*:\s*(["'])(.*?)\1/.exec(body)?.[2];
    const url = /src\s*:\s*url\(\s*(["']?)(.*?)\1\s*\)/.exec(body)?.[2];
    const range = /unicode-range\s*:\s*([^;]+)/.exec(body)?.[1];
    if (!family || !url) throw new Error(`fonts.css 的 @font-face 缺少 font-family 或 src：${body.trim()}`);
    faces.push({ family, file: resolve(baseDir, url), ranges: range ? parseUnicodeRange(range) : null });
  }
  return faces;
}

/**
 * 锁定字体覆盖表：族名（小写）→ 若干 { cmap, ranges }。
 * @typedef {Map<string, Array<{ cmap: Set<number>, emojiVariants?: Set<number>, ranges: Array<[number, number]> | null }>>} Coverage
 */

/**
 * 读取主样式表与清单登记的宿主附加样式表。浏览器只加载页面实际需要的字体；
 * 这里校验每个文件的族名、来源样式表和哈希，实际使用的族还须通过页面加载状态检查。
 * @param {string} fontsCssPath
 * @returns {Coverage}
 */
export function loadLockedCoverage(fontsCssPath) {
  const dir = dirname(fontsCssPath);
  const manifest = JSON.parse(readFileSync(resolve(dir, 'fonts.json'), 'utf8'));
  const entries = new Map();
  const sheets = new Map([['fonts.css', fontsCssPath]]);
  for (const f of manifest.files) {
    if (f.stylesheet === 'supplemental.css') sheets.set(f.stylesheet, resolve(dir, f.stylesheet));
    const path = resolve(dir, 'files', f.file);
    if (entries.has(path)) throw new Error(`重复登记字体：${f.file}`);
    entries.set(path, f);
  }
  /** @type {Coverage} */
  const cov = new Map();
  for (const [sheet, path] of sheets) {
    for (const f of parseLockedFaces(readFileSync(path, 'utf8'), dir)) {
      const entry = entries.get(f.file);
      if (!entry || entry.family !== f.family || (entry.stylesheet ?? 'fonts.css') !== sheet) {
        throw new Error(`${sheet} 字体声明与 fonts.json 不符：${f.family} ${f.file}`);
      }
      entries.delete(f.file);
      let buf;
      try {
        buf = readFileSync(f.file);
      } catch {
        throw new Error(`锁定字体文件不存在：${f.file}（先跑 node conformance/fonts/fetch_fonts.mjs）`);
      }
      if (createHash('sha256').update(buf).digest('hex') !== entry.sha256) {
        throw new Error(`锁定字体哈希不符：${f.file}（请重跑 node conformance/fonts/fetch_fonts.mjs）`);
      }
      const key = f.family.toLowerCase();
      const list = cov.get(key) ?? [];
      const emojiVariants = new Set();
      list.push({ cmap: parseCmap(buf, emojiVariants), emojiVariants, ranges: f.ranges });
      cov.set(key, list);
    }
  }
  if (entries.size) throw new Error(`缺少锁定字体声明：${[...entries.keys()].join('、')}`);
  return cov;
}

/**
 * 拆计算后的 font-family 列表（处理引号与转义）。
 * @param {string} v
 * @returns {string[]}
 */
export function splitFontFamilies(v) {
  /** @type {string[]} */
  const out = [];
  for (const m of v.matchAll(/\s*(?:"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|([^,]+))\s*(?:,|$)/g)) {
    const name = (m[1] ?? m[2] ?? m[3] ?? '').replace(/\\(.)/g, '$1').trim();
    if (name) out.push(name);
  }
  return out;
}

// 不需要字形的码位：控制字符、默认可忽略字符（ZWJ / ZWNJ / 变体选择符 / 双向控制符等）、软连字符。
// 按单个标量判断，组合附标与变体选择符在相邻码位之外也独立生效。
const ignorableRanges = [
  [0, 0x1f], [0x7f, 0x9f], [0xad, 0xad], [0x34f, 0x34f], [0x61c, 0x61c],
  [0x115f, 0x1160], [0x17b4, 0x17b5], [0x180b, 0x180f], [0x200b, 0x200f],
  [0x202a, 0x202e], [0x2060, 0x206f], [0x3164, 0x3164], [0xfe00, 0xfe0f],
  [0xfeff, 0xfeff], [0xffa0, 0xffa0], [0xfff0, 0xfff8], [0x1bca0, 0x1bca3],
  [0xe0000, 0xe0fff],
];

/** @param {number} cp @returns {boolean} */
function isIgnorable(cp) {
  return ignorableRanges.some(([lo, hi]) => cp >= lo && cp <= hi);
}

/**
 * @param {Array<{ cmap: Set<number>, emojiVariants?: Set<number>, ranges: Array<[number, number]> | null }>} faces
 * @param {number} cp
 * @returns {boolean}
 */
function familyCovers(faces, cp) {
  return faces.some((f) => (f.ranges === null || f.ranges.some(([a, b]) => cp >= a && cp <= b)) && f.cmap.has(cp));
}

/**
 * 按静态模型找出会落到非锁定字体的字素簇；返回问题列表（空 = 通过）。
 * @param {PageFontReport} report 页面侧 PAGE_FONT_REPORT_JS 的结果
 * @param {Coverage} cov
 * @returns {string[]}
 */
export function findFontProblems(report, cov) {
  const seg = new Intl.Segmenter('und', { granularity: 'grapheme' });
  /** @type {Set<string>} */
  const problems = new Set(report.unknown.map((u) => `无法判定的生成内容：${u}`));
  /** @type {Set<string>} */
  const usedLocked = new Set();
  for (const u of report.usages) {
    const families = splitFontFamilies(u.families);
    for (const { segment } of seg.segment(u.text)) {
      const cps = [...segment]
        .map((ch) => (ch === ' ' ? 0x20 : /** @type {number} */ (ch.codePointAt(0))))
        .filter((cp) => !isIgnorable(cp));
      if (cps.length === 0) continue;
      // 默认文本呈现的符号后接 VS16 时，需要字体显式提供相应变体。原本以 emoji 呈现的字符不强制。
      const variants = [...segment.matchAll(/(\p{Emoji})\uFE0F/gu)]
        .filter((m) => !/\p{Emoji_Presentation}/u.test(m[1]))
        .map((m) => m[1].codePointAt(0));
      const shown = JSON.stringify(segment);
      let resolved = false;
      for (const name of families) {
        const faces = cov.get(name.toLowerCase());
        if (!faces) {
          problems.add(`${u.where}：${shown} 先遇到非锁定字体「${name}」（font-family: ${u.families}）`);
          resolved = true;
          break;
        }
        if (!familyCovers(faces, cps[0])) continue;
        if (variants.some((cp) => !faces.some((f) => f.emojiVariants?.has(cp) && familyCovers([f], cp)))) continue;
        usedLocked.add(name.toLowerCase());
        const missing = cps.filter((cp) => !familyCovers(faces, cp));
        if (missing.length > 0) {
          const hex = missing.map((cp) => `U+${cp.toString(16).toUpperCase().padStart(4, '0')}`).join(' ');
          problems.add(`${u.where}：${shown} 的 ${hex} 不在「${name}」里，整簇可能回退到系统字体`);
        }
        resolved = true;
        break;
      }
      if (!resolved) {
        problems.add(`${u.where}：${shown} 不在任何锁定字体里，会回退到系统字体（font-family: ${u.families}）`);
      }
    }
  }
  for (const fam of usedLocked) {
    const faces = report.faces.filter((f) => f.family.replace(/^["']|["']$/g, '').toLowerCase() === fam);
    if (!faces.some((f) => f.status === 'loaded')) {
      problems.add(`锁定字体「${fam}」没有以 @font-face 加载（status: ${faces.map((f) => f.status).join('/') || '未声明'}），会被当作本地字体名查找`);
    }
  }
  return [...problems].sort((a, b) => a.localeCompare(b, 'en'));
}

// 在页面里执行（document.fonts.ready 之后）：收集每段会被渲染的文字及其计算后 font-family。
// 规则与 common.mjs 的 EXTRACT_JS 一致：跳过 head / script / style / title / template / noscript
// 与矩阵注入标记；文本节点没有任何矩形（display:none 等）即视为未渲染。
export const PAGE_FONT_REPORT_JS = String.raw`(() => {
  const SKIP = new Set(['head', 'script', 'style', 'title', 'template', 'noscript']);
  const INJECTED_ATTR = ${JSON.stringify(LAYER_ORDER_ATTR)};
  const usages = [];
  const unknown = [];
  const EMPHASIS = {
    dot: ['•', '◦'], circle: ['●', '○'], 'double-circle': ['◉', '◎'],
    triangle: ['▲', '△'], sesame: ['﹅', '﹆'],
  };
  const MARKERS = {
    disc: '•', circle: '◦', square: '▪', 'disclosure-open': '▾', 'disclosure-closed': '▸',
    decimal: '0123456789.', 'decimal-leading-zero': '0123456789.',
    'lower-alpha': 'abcdefghijklmnopqrstuvwxyz.', 'lower-latin': 'abcdefghijklmnopqrstuvwxyz.',
    'upper-alpha': 'ABCDEFGHIJKLMNOPQRSTUVWXYZ.', 'upper-latin': 'ABCDEFGHIJKLMNOPQRSTUVWXYZ.',
    'lower-roman': 'ivxlcdm.', 'upper-roman': 'IVXLCDM.',
    'lower-greek': 'αβγδεζηθικλμνξοπρστυφχψω.',
    // CJK 计数器样式：符号 + 后缀 + 负号 + 回退样式（cjk-decimal）的字符，见 fl_engine counter_style.rs。
    'cjk-decimal': '〇一二三四五六七八九、',
    hiragana: 'あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわをん、',
    katakana: 'アイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワヲン、',
    'hiragana-iroha': 'いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす、',
    'katakana-iroha': 'イロハニホヘトチリヌルヲワカヨタレソツネナラムウヰノオクヤマケフコエテアサキユメミシヱヒモセス、',
    'cjk-earthly-branch': '子丑寅卯辰巳午未申酉戌亥、〇一二三四五六七八九',
    'cjk-heavenly-stem': '甲乙丙丁戊己庚辛壬癸、〇一二三四五六七八九',
    'simp-chinese-informal': '零一二三四五六七八九十百千负、〇',
    'simp-chinese-formal': '零壹贰叁肆伍陆柒捌玖拾佰仟负、〇一二三四五六七八九',
    'trad-chinese-informal': '零一二三四五六七八九十百千負、〇',
    'cjk-ideographic': '零一二三四五六七八九十百千負、〇',
    'trad-chinese-formal': '零壹貳參肆伍陸柒捌玖拾佰仟負、〇一二三四五六七八九',
    'japanese-informal': '〇一二三四五六七八九十百千マイナス、',
    'japanese-formal': '零壱弐参四伍六七八九拾百阡マイナス、〇一二三四五六七八九',
    'korean-hangul-formal': '영일이삼사오육칠팔구십백천마이너스, 〇一二三四五六七八九',
    'korean-hanja-informal': '零一二三四五六七八九十百千마이너스, 〇',
    'korean-hanja-formal': '零壹貳參四五六七八九拾百仟마이너스, 〇',
  };
  // quotes: auto 的 CLDR 引号（与 fl_engine quotes.rs 同表的子集），逐段截断语言标签查表。
  const QUOTES = {
    ja: '「」『』', zh: '“”‘’', zh_hant: '「」『』', ko: '“”‘’', en: '“”‘’',
    fr: '«»«»', de: '„“‚‘', de_ch: '«»‹›', ru: '«»„“', es: '«»“”', it: '«»“”',
  };
  const autoQuotes = (lang) => {
    let key = (lang || '').replace(/-/g, '_').toLowerCase();
    while (key) {
      if (QUOTES[key]) return QUOTES[key];
      const at = key.lastIndexOf('_');
      key = at < 0 ? '' : key.slice(0, at);
    }
    return '“”‘’';
  };
  const unescapeCss = (s) => s.replace(/\\([0-9a-fA-F]{1,6})\s?|\\(.)/g, (_, hex, ch) => hex ? String.fromCodePoint(parseInt(hex, 16)) : ch);
  const langOf = (el) => (el.closest('[lang]')?.getAttribute('lang')) || undefined;
  const transform = (text, cs, el) => {
    const t = cs.textTransform;
    const lang = langOf(el);
    if (t === 'uppercase') return text.toLocaleUpperCase(lang);
    if (t === 'lowercase') return text.toLocaleLowerCase(lang);
    if (t === 'capitalize') return text + text.toLocaleUpperCase(lang);
    if (t === 'full-width') return text.replace(/[!-~]/g, (c) => String.fromCharCode(c.charCodeAt(0) + 0xFEE0)).replace(/ /g, '　');
    return text;
  };
  const where = (el) => {
    const parts = [];
    for (let e = el; e && e !== document.documentElement; e = e.parentElement) parts.unshift(e.tagName.toLowerCase());
    return parts.join('>') || 'html';
  };
  const extras = (cs) => {
    let s = '';
    const em = (cs.textEmphasisStyle || cs.webkitTextEmphasisStyle || 'none').trim();
    if (em !== 'none' && em !== '') {
      const q = /^["'](.*)["']$/.exec(em);
      if (q) s += unescapeCss(q[1]);
      else {
        const shape = Object.keys(EMPHASIS).find((k) => em.split(/\s+/).includes(k)) || 'circle';
        s += EMPHASIS[shape][em.includes('open') ? 1 : 0];
      }
    }
    if (cs.textOverflow === 'ellipsis') s += '…';
    if ((cs.hyphens || cs.webkitHyphens) === 'auto') {
      // hyphenate-character 给了字符串时断字处插入的是它（Blink ComputedStyle::HyphenString）。
      const hc = (cs.hyphenateCharacter || cs.webkitHyphenateCharacter || 'auto').trim();
      const q = /^["'](.*)["']$/.exec(hc);
      s += q ? unescapeCss(q[1]) : '-‐';
    }
    return s;
  };
  const contentText = (cs, el, label) => {
    const c = cs.content;
    if (!c || c === 'none' || c === 'normal') return null;
    let s = '';
    const re = /(counters?)\(\s*[^,)\s]+\s*(?:,\s*("(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*')\s*)?(?:,\s*([\w-]+)\s*)?\)|"((?:[^"\\]|\\.)*)"|'((?:[^'\\]|\\.)*)'|attr\(\s*([^)\s]+)\s*\)|(open-quote|close-quote)|(counters?\()|(url\(|image-set\(|-webkit-image-set\(|(?:linear|radial|conic)-gradient\()/g;
    let m;
    while ((m = re.exec(c))) {
      if (m[1]) {
        // counter(name, style) / counters(name, "sep", style)：按计数器样式取可能出现的字符。
        const style = m[3] || 'decimal';
        const t = style === 'none' ? '' : MARKERS[style];
        if (t === undefined) unknown.push(where(el) + label + ' counter style: ' + style);
        else s += t;
        if (m[2]) s += unescapeCss(m[2].slice(1, -1));
      } else if (m[4] !== undefined || m[5] !== undefined) s += unescapeCss(m[4] ?? m[5]);
      else if (m[6]) s += el.getAttribute(m[6]) ?? '';
      else if (m[7]) s += cs.quotes && cs.quotes !== 'auto' && cs.quotes !== 'none' ? (cs.quotes.match(/"((?:[^"\\]|\\.)*)"/g) || []).map((x) => unescapeCss(x.slice(1, -1))).join('') : (cs.quotes === 'none' ? '' : autoQuotes(langOf(el)));
      else if (m[8]) s += '0123456789.';
    }
    if (s === '' && !/url\(|gradient|image-set/.test(c)) unknown.push(where(el) + label + ' content: ' + c);
    return s;
  };
  const visit = (el) => {
    const tag = el.tagName.toLowerCase();
    if (SKIP.has(tag) || el.hasAttribute(INJECTED_ATTR)) return;
    const cs = getComputedStyle(el);
    const extra = extras(cs);
    let hasText = false;
    for (const c of el.childNodes) {
      if (c.nodeType !== Node.TEXT_NODE || c.data.length === 0) continue;
      const range = document.createRange();
      range.selectNodeContents(c);
      if (range.getClientRects().length === 0) continue;
      hasText = true;
      usages.push({ families: cs.fontFamily, text: transform(c.data, cs, el) + extra, where: where(el) });
    }
    if (!hasText && extra && el.getClientRects().length > 0 && el.textContent.trim() !== '') {
      usages.push({ families: cs.fontFamily, text: extra, where: where(el) });
    }
    if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
      const t = el.value || el.placeholder || '';
      if (t && el.getClientRects().length > 0) usages.push({ families: cs.fontFamily, text: t, where: where(el) + '[value]' });
    }
    if (el instanceof HTMLSelectElement && el.getClientRects().length > 0) {
      const t = el.selectedOptions[0]?.text ?? '';
      if (t) usages.push({ families: cs.fontFamily, text: t, where: where(el) + '[selected]' });
    }
    for (const pseudo of ['::before', '::after']) {
      const pcs = getComputedStyle(el, pseudo);
      if (pcs.display === 'none') continue;
      const t = contentText(pcs, el, pseudo);
      if (t) usages.push({ families: pcs.fontFamily, text: transform(t, pcs, el) + extras(pcs), where: where(el) + pseudo });
    }
    if (cs.display.includes('list-item') && el.getClientRects().length > 0) {
      const mcs = getComputedStyle(el, '::marker');
      const fam = mcs.fontFamily || cs.fontFamily;
      const mc = contentText(mcs, el, '::marker');
      if (mc) usages.push({ families: fam, text: mc, where: where(el) + '::marker' });
      else if (cs.listStyleImage === 'none' && cs.listStyleType !== 'none') {
        const lst = cs.listStyleType;
        const q = /^["'](.*)["']$/.exec(lst);
        const t = q ? unescapeCss(q[1]) : MARKERS[lst];
        if (t === undefined) unknown.push(where(el) + '::marker list-style-type: ' + lst);
        else usages.push({ families: fam, text: t, where: where(el) + '::marker' });
      }
    }
    for (const child of el.children) visit(child);
  };
  visit(document.documentElement);
  const faces = [...document.fonts].map((f) => ({ family: f.family, status: f.status }));
  return { usages, faces, unknown };
})()`;
