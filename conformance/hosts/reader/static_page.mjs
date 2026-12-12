// 主对照静态页的输入整理：只做「不改元素结构」的改写，让输入与 Fushi 的真实样式组合一致、
// 又不继承 Fushi 偏离规范的部分。只用 Node 内置模块。
//
// - 文档模式：EPUB 3 的 XHTML 内容文档按规范走 XML 解析（XML 文档没有怪异模式）；本工具用
//   HTML 解析器 + 标准模式近似 XML 解析：去掉 XML 声明、doctype 统一换成 `<!DOCTYPE html>`。
//   原始 doctype 在 HTML 解析下会落入哪种模式（quirks / limited-quirks / no-quirks）照 HTML 规范的
//   判定表算出来另记，供 Fushi 问题清单用（Fushi 以 text/html 下发章节）。
// - 大图分类：Fushi 分页脚本给大于 256px 的 <img> / <svg><image> 加 class `block-img`（并包一层
//   div.block-img-wrapper）。主对照只加 class、不包 wrapper（包 wrapper 会把 <p> 拆开，破坏内容结构），
//   这样命中的是 Fushi 实际生效的 `img.block-img` 规则而不是 `img:not(.block-img)`。

import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

/** @typedef {'quirks' | 'limited-quirks' | 'no-quirks'} DocumentMode */

// HTML 规范 §13.2.6.4.1「initial」插入模式：公共标识符以这些前缀开头即为 quirks（不区分大小写）。
const QUIRKS_PUBLIC_PREFIXES = [
  '+//silmaril//dtd html pro v0r11 19970101//',
  '-//as//dtd html 3.0 aswedit + extensions//',
  '-//advasoft ltd//dtd html 3.0 aswedit + extensions//',
  '-//ietf//dtd html 2.0 level 1//',
  '-//ietf//dtd html 2.0 level 2//',
  '-//ietf//dtd html 2.0 strict level 1//',
  '-//ietf//dtd html 2.0 strict level 2//',
  '-//ietf//dtd html 2.0 strict//',
  '-//ietf//dtd html 2.0//',
  '-//ietf//dtd html 2.1e//',
  '-//ietf//dtd html 3.0//',
  '-//ietf//dtd html 3.2 final//',
  '-//ietf//dtd html 3.2//',
  '-//ietf//dtd html 3//',
  '-//ietf//dtd html level 0//',
  '-//ietf//dtd html level 1//',
  '-//ietf//dtd html level 2//',
  '-//ietf//dtd html level 3//',
  '-//ietf//dtd html strict level 0//',
  '-//ietf//dtd html strict level 1//',
  '-//ietf//dtd html strict level 2//',
  '-//ietf//dtd html strict level 3//',
  '-//ietf//dtd html strict//',
  '-//ietf//dtd html//',
  '-//metrius//dtd metrius presentational//',
  '-//microsoft//dtd internet explorer 2.0 html strict//',
  '-//microsoft//dtd internet explorer 2.0 html//',
  '-//microsoft//dtd internet explorer 2.0 tables//',
  '-//microsoft//dtd internet explorer 3.0 html strict//',
  '-//microsoft//dtd internet explorer 3.0 html//',
  '-//microsoft//dtd internet explorer 3.0 tables//',
  '-//netscape comm. corp.//dtd html//',
  '-//netscape comm. corp.//dtd strict html//',
  "-//o'reilly and associates//dtd html 2.0//",
  "-//o'reilly and associates//dtd html extended 1.0//",
  "-//o'reilly and associates//dtd html extended relaxed 1.0//",
  '-//sq//dtd html 2.0 hotmetal + extensions//',
  '-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//',
  '-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//',
  '-//spyglass//dtd html 2.0 extended//',
  '-//sun microsystems corp.//dtd hotjava html//',
  '-//sun microsystems corp.//dtd hotjava strict html//',
  '-//w3c//dtd html 3 1995-03-24//',
  '-//w3c//dtd html 3.2 draft//',
  '-//w3c//dtd html 3.2 final//',
  '-//w3c//dtd html 3.2//',
  '-//w3c//dtd html 3.2s draft//',
  '-//w3c//dtd html 4.0 frameset//',
  '-//w3c//dtd html 4.0 transitional//',
  '-//w3c//dtd html experimental 19960712//',
  '-//w3c//dtd html experimental 970421//',
  '-//w3c//dtd w3 html//',
  '-//w3o//dtd w3 html 3.0//',
  '-//webtechs//dtd mozilla html 2.0//',
  '-//webtechs//dtd mozilla html//',
];
const QUIRKS_PUBLIC_EXACT = new Set(['-//w3o//dtd w3 html strict 3.0//en//', '-/w3c/dtd html 4.0 transitional/en', 'html']);
// 规范里唯一的 quirks 系统标识符是 IBM 的一个 http 地址；这里拆成协议与其余部分比较，它只是标识符，不会被访问。
const QUIRKS_SYSTEM_ID = { scheme: 'http', rest: 'www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd' };
const HTML401_FRAMESET_TRANSITIONAL = ['-//w3c//dtd html 4.01 frameset//', '-//w3c//dtd html 4.01 transitional//'];
const XHTML10_FRAMESET_TRANSITIONAL = ['-//w3c//dtd xhtml 1.0 frameset//', '-//w3c//dtd xhtml 1.0 transitional//'];

// 文档开头可以出现在 doctype 之前、不影响模式判定的部分：BOM、空白、XML 声明（HTML 解析下是注释）、注释。
const LEADING_RE = /^(?:﻿|\s+|<\?[^>]*>|<!--[\s\S]*?-->)*/;
// PUBLIC / SYSTEM 关键字与标识符之间缺空白只是解析错误，标识符照样生效（HTML 规范「after DOCTYPE
// public keyword」等状态），所以这里用 `\s*`。
const DOCTYPE_RE =
  /^<!DOCTYPE\s+([^\s>\[]+)(?:\s+PUBLIC\s*("[^"]*"|'[^']*')(?:\s*("[^"]*"|'[^']*'))?|\s+SYSTEM\s*("[^"]*"|'[^']*'))?\s*>/i;
// 任意 doctype（含 XML 内部子集 `<!DOCTYPE html [<!ENTITY ...>]>`），用于整体剥掉。
const ANY_DOCTYPE_RE = /^<!DOCTYPE\b[^>\[]*(?:\[[\s\S]*?\]\s*)?>/i;

/**
 * 按 HTML 规范的 doctype 判定表，算出这份文本被 HTML 解析器解析时的文档模式。
 * 带内部子集的 doctype（部分 EPUB2 用来声明 `&nbsp;`）在 HTML 解析下进入 bogus DOCTYPE 状态并置
 * force-quirks，判 quirks。其余畸形写法不细分。
 * @param {string} html
 * @returns {DocumentMode}
 */
export function htmlDocumentMode(html) {
  const rest = html.slice((html.match(LEADING_RE)?.[0] ?? '').length);
  if (/^<!DOCTYPE\s+[^\s>\[]*\s*\[/i.test(rest)) return 'quirks';
  const m = rest.match(DOCTYPE_RE);
  if (!m) return 'quirks';
  const unq = (/** @type {string | undefined} */ v) => (v === undefined ? null : v.slice(1, -1).toLowerCase());
  const name = m[1].toLowerCase();
  const pub = unq(m[2]);
  const sys = unq(m[3] ?? m[4]);
  if (name !== 'html') return 'quirks';
  if (pub !== null) {
    if (QUIRKS_PUBLIC_EXACT.has(pub) || QUIRKS_PUBLIC_PREFIXES.some((p) => pub.startsWith(p))) return 'quirks';
    if (sys === null && HTML401_FRAMESET_TRANSITIONAL.some((p) => pub.startsWith(p))) return 'quirks';
  }
  if (sys !== null) {
    const [scheme, rest] = sys.split('://');
    if (scheme === QUIRKS_SYSTEM_ID.scheme && rest === QUIRKS_SYSTEM_ID.rest) return 'quirks';
  }
  if (pub !== null) {
    if (XHTML10_FRAMESET_TRANSITIONAL.some((p) => pub.startsWith(p))) return 'limited-quirks';
    if (sys !== null && HTML401_FRAMESET_TRANSITIONAL.some((p) => pub.startsWith(p))) return 'limited-quirks';
  }
  return 'no-quirks';
}

/**
 * 用 HTML 解析器 + 标准模式近似 XML 解析：去掉开头的 XML 声明与原 doctype，统一换成 `<!DOCTYPE html>`。
 * 开头的注释保留（不是元素，不影响 L1 路径）。
 * @param {string} html
 * @returns {string}
 */
export function toStandardsMode(html) {
  const lead = html.match(LEADING_RE)?.[0] ?? '';
  const keptLead = lead.replace(/^﻿/, '').replace(/<\?[^>]*>/g, '');
  const rest = html.slice(lead.length).replace(ANY_DOCTYPE_RE, '');
  return `<!DOCTYPE html>\n${keptLead.trimStart()}${rest.replace(/^\s+/, '')}`;
}

/**
 * 读位图的固有尺寸（PNG / JPEG / GIF / WebP）；读不出时返回 null。
 * @param {Buffer} b
 * @returns {{ width: number, height: number } | null}
 */
export function imageSize(b) {
  if (b.length >= 24 && b.readUInt32BE(0) === 0x89504e47) return { width: b.readUInt32BE(16), height: b.readUInt32BE(20) };
  if (b.length >= 10 && b.toString('latin1', 0, 3) === 'GIF') return { width: b.readUInt16LE(6), height: b.readUInt16LE(8) };
  if (b.length >= 30 && b.toString('latin1', 0, 4) === 'RIFF' && b.toString('latin1', 8, 12) === 'WEBP') {
    const kind = b.toString('latin1', 12, 16);
    if (kind === 'VP8X') return { width: 1 + b.readUIntLE(24, 3), height: 1 + b.readUIntLE(27, 3) };
    if (kind === 'VP8 ') return { width: b.readUInt16LE(26) & 0x3fff, height: b.readUInt16LE(28) & 0x3fff };
    if (kind === 'VP8L') {
      const v = b.readUInt32LE(21);
      return { width: 1 + (v & 0x3fff), height: 1 + ((v >> 14) & 0x3fff) };
    }
    return null;
  }
  if (b.length >= 4 && b[0] === 0xff && b[1] === 0xd8) {
    let i = 2;
    while (i + 9 < b.length) {
      if (b[i] !== 0xff) {
        i++;
        continue;
      }
      const marker = b[i + 1];
      // SOF0–SOF15，除去 DHT(C4)、JPG(C8)、DAC(CC)。
      if (marker >= 0xc0 && marker <= 0xcf && ![0xc4, 0xc8, 0xcc].includes(marker)) {
        return { width: b.readUInt16BE(i + 7), height: b.readUInt16BE(i + 5) };
      }
      i += 2 + b.readUInt16BE(i + 2);
    }
  }
  return null;
}

/**
 * 读一个属性值（双 / 单引号或无引号）。
 * @param {string} tag
 * @param {string} name
 * @returns {string | null}
 */
function attr(tag, name) {
  const m = tag.match(new RegExp(`\\s${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)'|([^\\s>]+))`, 'i'));
  return m ? (m[1] ?? m[2] ?? m[3] ?? '') : null;
}

/**
 * 给开始标签加一个 class（已有则不重复）。
 * @param {string} tag
 * @param {string} cls
 * @returns {string}
 */
function addClass(tag, cls) {
  const cur = attr(tag, 'class');
  if (cur === null) return tag.replace(/^<([a-z0-9:-]+)/i, `<$1 class="${cls}"`);
  if (cur.split(/\s+/).includes(cls)) return tag;
  return tag.replace(/(\sclass\s*=\s*)(?:"[^"]*"|'[^']*'|[^\s>]+)/i, `$1"${`${cur} ${cls}`.trim()}"`);
}

/** @param {string} tag @returns {boolean} */
function isGaiji(tag) {
  const c = (attr(tag, 'class') ?? '').split(/\s+/);
  return c.includes('gaiji') || c.includes('gaiji-line');
}

/**
 * 与 Fushi `_sharedInitImages` 同口径给大图加 class `block-img`（不包 wrapper、不改结构）：
 * - `<img>`：固有宽或高 > 256（读图片文件头）；
 * - `<svg>` 内含 `<image>`：`<image>` 的 width / height 属性，都不超过 256 时改取 viewBox 的宽高；
 *   同时照 Fushi 把 `preserveAspectRatio="none"` 改成 `xMidYMid meet`。
 * gaiji / gaiji-line 不动。返回改写后的文本与命中数。
 * @param {string} html
 * @param {string} dir 章节文件所在目录（解析相对 src）
 * @returns {{ html: string, images: number }}
 */
export function markBlockImages(html, dir) {
  let images = 0;
  let out = html.replace(/<img\b[^>]*>/gi, (tag) => {
    if (isGaiji(tag)) return tag;
    const src = attr(tag, 'src');
    if (!src || /^[a-z][a-z0-9+.-]*:/i.test(src)) return tag;
    let file;
    try {
      file = join(dir, decodeURIComponent(src.split(/[?#]/)[0]));
    } catch {
      return tag;
    }
    if (!existsSync(file)) return tag;
    const size = imageSize(readFileSync(file));
    if (!size || (size.width <= 256 && size.height <= 256)) return tag;
    images++;
    return addClass(tag, 'block-img');
  });
  out = out.replace(/(<svg\b[^>]*>)([\s\S]*?<\/svg>)/gi, (whole, open, body) => {
    const image = body.match(/<image\b[^>]*>/i)?.[0];
    if (!image) return whole;
    let tag = open;
    if (attr(tag, 'preserveAspectRatio') === 'none') {
      tag = tag.replace(/(\spreserveAspectRatio\s*=\s*)(["']?)none\2/i, '$1"xMidYMid meet"');
    }
    if (isGaiji(open)) return tag + body;
    let w = Number.parseFloat(attr(image, 'width') ?? '') || 0;
    let h = Number.parseFloat(attr(image, 'height') ?? '') || 0;
    if (w <= 256 && h <= 256) {
      const vb = (attr(open, 'viewBox') ?? '').trim().split(/[\s,]+/);
      w = Number.parseFloat(vb[2] ?? '') || w;
      h = Number.parseFloat(vb[3] ?? '') || h;
    }
    if (w > 256 || h > 256) {
      images++;
      tag = addClass(tag, 'block-img');
    }
    return tag + body;
  });
  return { html: out, images };
}
