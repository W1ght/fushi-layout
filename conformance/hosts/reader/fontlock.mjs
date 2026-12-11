// 字体锁定变换：让参考端与引擎用同一批确定的字体文件排版。
//
// 阅读器真实环境里正文字体链是平台字体（Windows 的 Yu Mincho / Android 的 Noto Serif CJK 等）
// 加上通用族（serif / sans-serif），书里的样式表也常写平台字体名。这些在不同机器上解析成
// 不同文件，引擎也拿不到——L1 对照没有意义。所以在宿主还原之后、渲染之前，对**所有**
// `font-family` / `font` 声明（书的样式表、章节内 <style> 与 style 属性、Fushi 注入的
// <style id="fushi-reader-style">）做同一个改写：
//   - 书自带的 @font-face 字体（src 指向书内文件）原样保留；
//   - 其余族名（平台字体、通用族、Fushi 指向 fushi.local 的竖排标点子集、local() 别名）全部去掉；
//   - 末尾补上按书语言选的锁定字体栈（conformance/fonts 的 Noto 系列）。
// 锁定字体的 @font-face 追加在 Fushi 注入的 <style id="fushi-reader-style"> 末尾，不新增元素，
// 元素路径与真实阅读器逐一相同。这是唯一偏离真实阅读器的地方，报告里单列。
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join, relative, resolve, sep } from 'node:path';

/** 锁定字体文件（conformance/fonts/files 下）与族名。 */
const LOCKED = [
  { family: 'FL Noto Serif', file: 'NotoSerif.ttf', weight: '100 900' },
  { family: 'FL Noto Sans JP', file: 'NotoSansJP.ttf', weight: '100 900' },
  { family: 'FL Noto Sans SC', file: 'NotoSansSC.ttf', weight: '100 900' },
  { family: 'FL Noto Sans HK', file: 'NotoSansHK.ttf', weight: '100 900' },
  { family: 'FL Noto Sans KR', file: 'NotoSansKR.ttf', weight: '100 900' },
];

/** 锁定字体在解包目录里的子目录名。 */
export const LOCK_DIR = '__fl_fonts';

/**
 * 按书的 dc:language 选锁定字体栈（CJK 字体在前，拉丁后备在后；西文书反之）。
 * @param {string | null | undefined} language
 * @returns {string[]}
 */
export function lockStack(language) {
  const tag = (language ?? '').toLowerCase();
  if (tag.startsWith('ja')) return ['FL Noto Sans JP', 'FL Noto Serif'];
  if (tag.startsWith('ko')) return ['FL Noto Sans KR', 'FL Noto Sans JP', 'FL Noto Serif'];
  if (/^zh(-(hant|tw|hk|mo))/.test(tag)) return ['FL Noto Sans HK', 'FL Noto Serif'];
  if (tag.startsWith('zh')) return ['FL Noto Sans SC', 'FL Noto Serif'];
  return ['FL Noto Serif', 'FL Noto Sans JP'];
}

/**
 * 把锁定字体复制进解包目录，返回相对 [fromDir] 的 @font-face 规则文本。
 * @param {string} fontsDir conformance/fonts/files
 * @param {string} extractDir
 * @param {string} fromDir 引用这些规则的文档所在目录
 * @returns {string}
 */
export function lockedFontFaces(fontsDir, extractDir, fromDir) {
  const dest = join(extractDir, LOCK_DIR);
  mkdirSync(dest, { recursive: true });
  return LOCKED.map((f) => {
    const target = join(dest, f.file);
    if (!existsSync(target)) copyFileSync(join(fontsDir, f.file), target);
    const url = relative(fromDir, target).split(sep).join('/');
    return `@font-face { font-family: "${f.family}"; src: url("${url}"); font-weight: ${f.weight}; }`;
  }).join('\n');
}

/**
 * 按逗号切分 font-family 列表（尊重引号）。
 * @param {string} list
 * @returns {string[]}
 */
function splitFamilies(list) {
  /** @type {string[]} */
  const out = [];
  let cur = '';
  /** @type {string | null} */
  let quote = null;
  for (const ch of list) {
    if (quote) {
      cur += ch;
      if (ch === quote) quote = null;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
      cur += ch;
    } else if (ch === ',') {
      out.push(cur.trim());
      cur = '';
    } else {
      cur += ch;
    }
  }
  if (cur.trim()) out.push(cur.trim());
  return out;
}

/** @param {string} f @returns {string} */
function unquote(f) {
  const t = f.trim();
  if ((t.startsWith('"') && t.endsWith('"')) || (t.startsWith("'") && t.endsWith("'"))) {
    return t.slice(1, -1);
  }
  return t.replace(/\s+/g, ' ');
}

/**
 * 从 CSS 文本收集「书自带字体」族名：@font-face 的 src 含指向本地文件的 url()（非 http(s)）。
 * @param {string} css
 * @returns {Set<string>} 小写族名
 */
export function embeddedFamilies(css) {
  const out = new Set();
  for (const m of css.matchAll(/@font-face\s*{([^}]*)}/gi)) {
    const body = m[1];
    const fam = body.match(/font-family\s*:\s*([^;]+)/i);
    const src = body.match(/src\s*:\s*([^;]+)/i);
    if (!fam || !src) continue;
    const urls = [...src[1].matchAll(/url\(\s*(['"]?)([^'")]+)\1\s*\)/gi)].map((u) => u[2]);
    if (urls.some((u) => !/^(https?:|\/\/)/i.test(u))) out.add(unquote(fam[1]).toLowerCase());
  }
  return out;
}

/**
 * 改写一个 family 列表：保留书自带字体，其余去掉，末尾补锁定栈。
 * @param {string} value 声明值（可带 !important）
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} quote 给锁定族名加的引号（style 属性里要避开属性自己的引号）
 * @returns {string}
 */
function rewriteFamilyList(value, embedded, stack, quote) {
  const important = /!\s*important\s*$/i.test(value);
  const bare = value.replace(/!\s*important\s*$/i, '').trim();
  if (/^(inherit|initial|unset|revert|revert-layer|var\()/i.test(bare)) return value;
  const kept = splitFamilies(bare).filter((f) => embedded.has(unquote(f).toLowerCase()));
  const lockedNames = stack.map((s) => `${quote}${s}${quote}`);
  const merged = [...kept, ...lockedNames.filter((n) => !kept.includes(n))];
  return `${merged.join(', ')}${important ? ' !important' : ''}`;
}

/**
 * 改写一段 CSS 文本里的所有 font-family 与 font 简写（@font-face 块内部不动）。
 * @param {string} css
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} [quote]
 * @returns {string}
 */
export function lockCss(css, embedded, stack, quote = '"') {
  // 先把 @font-face 块挖出来，避免改到它们的 font-family 描述符。
  /** @type {string[]} */
  const faces = [];
  const masked = css.replace(/@font-face\s*{[^}]*}/gi, (m) => {
    faces.push(m);
    return `\u0000FACE${faces.length - 1}\u0000`;
  });
  let out = masked.replace(
    /(^|[;{\s])(font-family\s*:\s*)([^;{}]+)/gi,
    (_m, pre, head, value) => `${pre}${head}${rewriteFamilyList(value, embedded, stack, quote)}`,
  );
  // font 简写：<…> <size>[/<line-height>] <family-list>
  out = out.replace(
    /(^|[;{\s])(font\s*:\s*)([^;{}]*?(?:\d|\))(?:[a-z%]*)(?:\s*\/\s*[^\s;{}]+)?\s+)([^;{}]+)/gi,
    (_m, pre, head, lead, value) => `${pre}${head}${lead}${rewriteFamilyList(value, embedded, stack, quote)}`,
  );
  return out.replace(/\u0000FACE(\d+)\u0000/g, (_m, i) => faces[Number(i)]);
}

/**
 * 改写 HTML 文本里的 <style> 块与 style 属性；在 Fushi 的 reader style 末尾追加锁定 @font-face。
 * @param {string} html
 * @param {Set<string>} embedded
 * @param {readonly string[]} stack
 * @param {string} faces 锁定字体 @font-face 文本
 * @returns {string}
 */
export function lockHtml(html, embedded, stack, faces) {
  let out = html.replace(
    /(<style\b[^>]*>)([\s\S]*?)(<\/style>)/gi,
    (_m, open, body, close) => `${open}${lockCss(body, embedded, stack)}${close}`,
  );
  out = out.replace(/(\sstyle\s*=\s*)(["'])([\s\S]*?)\2/gi, (_m, head, q, body) => {
    return `${head}${q}${lockCss(body, embedded, stack, q === '"' ? "'" : '"')}${q}`;
  });
  // 阅读器下发章节时 HTTP 头声明 UTF-8（原生 sanitize 输出恒为 UTF-8），优先于文档内声明；
  // file:// 没有响应头，把文档内的编码声明改成 utf-8 等效还原（只动 <head> 里不可见的属性）。
  out = out
    .replace(/(<\?xml[^>]*?encoding\s*=\s*)(["'])[^"']*\2/i, '$1$2UTF-8$2')
    .replace(/(<meta\b[^>]*?\bcharset\s*=\s*)(["']?)[^"'\s/>;]+/gi, '$1$2utf-8');
  const marker = /(<style id="fushi-reader-style">[\s\S]*?)(<\/style>)/;
  if (!marker.test(out)) throw new Error('served 章节里找不到 <style id="fushi-reader-style">');
  return out.replace(marker, (_m, body, close) => `${body}\n${faces}\n${close}`);
}

/**
 * 对整个解包目录的 .css 做锁定改写（就地），返回全书书自带字体族名集合。
 * @param {string[]} cssFiles
 * @param {readonly string[]} stack
 * @param {Set<string>} embedded
 * @returns {void}
 */
export function lockCssFiles(cssFiles, stack, embedded) {
  for (const f of cssFiles) {
    writeFileSync(f, lockCss(readFileSync(f, 'utf8'), embedded, stack));
  }
}

/**
 * 收集全书（样式表 + 章节 <style>）的书自带字体族名。
 * @param {string[]} cssFiles
 * @param {string[]} htmlFiles
 * @returns {Set<string>}
 */
export function collectEmbedded(cssFiles, htmlFiles) {
  const out = new Set();
  for (const f of cssFiles) for (const n of embeddedFamilies(readFileSync(f, 'utf8'))) out.add(n);
  for (const f of htmlFiles) {
    const html = readFileSync(f, 'utf8');
    for (const m of html.matchAll(/<style\b[^>]*>([\s\S]*?)<\/style>/gi)) {
      for (const n of embeddedFamilies(m[1])) out.add(n);
    }
  }
  return out;
}

/** @param {string} p @returns {string} */
export function dirOf(p) {
  return dirname(resolve(p));
}

/**
 * fl-engine 能否加载这条 @font-face：与引擎同口径——只看 src 里第一个 url()，按样式表所在目录拼路径
 * （不做百分号解码），文件存在且是 TrueType / OpenType（含 TTC）才算能加载。
 * @param {string} block 整个 @font-face {…} 文本
 * @param {string} cssDir
 * @returns {null | 'remote' | 'missing' | 'format'} null = 能加载（或引擎会跳过：src 里没有 url()，如只有 local()）
 */
export function engineFontFaceProblem(block, cssDir) {
  const src = block.match(/src\s*:\s*([^;}]+)/i);
  if (!src) return null;
  const m = src[1].match(/url\(\s*(['"]?)([^'")]+)\1\s*\)/i);
  if (!m) return null;
  const href = m[2].trim();
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(href) && !/^file:\/\/\//i.test(href)) return 'remote';
  if (/^data:/i.test(href)) return 'format';
  const file = /^file:\/\/\//i.test(href) ? href.slice(8) : join(cssDir, href);
  if (!existsSync(file)) return 'missing';
  const head = readFileSync(file).subarray(0, 4).toString('latin1');
  return ['\u0000\u0001\u0000\u0000', 'OTTO', 'true', 'ttcf'].includes(head) ? null : 'format';
}

/**
 * 去掉 fl-engine 加载不了的 @font-face 块（诊断用：浏览器对加载失败的字体只是回退，
 * 这些规则在字体锁定后也不再被任何元素引用）。返回改写后的文本与各原因计数。
 * @param {string} css
 * @param {string} cssDir
 * @returns {{ css: string, problems: Record<string, number> }}
 */
export function stripEngineUnloadableFontFaces(css, cssDir) {
  /** @type {Record<string, number>} */
  const problems = {};
  const out = css.replace(/@font-face\s*{[^}]*}/gi, (block) => {
    const p = engineFontFaceProblem(block, cssDir);
    if (!p) return block;
    problems[p] = (problems[p] ?? 0) + 1;
    return '';
  });
  return { css: out, problems };
}

/**
 * 让静态页按标准模式（no-quirks）渲染：EPUB 3 的 XHTML 内容文档按规范走 XML 解析，XML 文档没有
 * 怪异模式；Fushi 为容错一律以 text/html 下发，缺 doctype 的章节在 WebView 里落入怪异模式。
 * 主对照不继承这一偏差：去掉 XML 声明（text/html 下它只是一个注释），补 `<!DOCTYPE html>`。
 * 已有 doctype 的文档只去掉 XML 声明。不改元素结构。
 * @param {string} html
 * @returns {string}
 */
export function standardsModeHtml(html) {
  const body = html.replace(/^\uFEFF?\s*<\?xml[^>]*\?>\s*/i, '');
  return /^\s*<!DOCTYPE/i.test(body) ? body : `<!DOCTYPE html>\n${body}`;
}
