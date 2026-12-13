// 主对照静态页的输入整理：只做「不改元素结构」的改写，让输入与 Fushi 的真实样式组合一致、
// 又不继承 Fushi 偏离规范的部分。只用 Node 内置模块。
//
// - 文档模式：EPUB 3 的 XHTML 内容文档按规范走 XML 解析（XML 文档没有怪异模式）；本工具用
//   HTML 解析器 + 标准模式近似 XML 解析：去掉 XML 声明、doctype 统一换成 `<!DOCTYPE html>`。
//   原始 doctype 在 HTML 解析下会落入哪种模式（quirks / limited-quirks / no-quirks）照 HTML 规范的
//   判定表算出来另记，供 Fushi 问题清单用（Fushi 以 text/html 下发章节）。
// - 不做大图分类：`block-img` class 由 Fushi 运行时脚本（`_sharedInitImages`）添加，属于运行时
//   DOM 改写，与分页脚本一样不进主对照；这里不手写复刻它的阈值。它的效果只在分页参考组里
//   （跑真实脚本后定格）出现。

/** @typedef {'quirks' | 'limited-quirks' | 'no-quirks'} DocumentMode */

// HTML 规范 §13.2.6.4.1 的标识符表仅用于字符串比较，不作为资源地址。
import ids from './doctype_ids.json' with { type: 'json' };

const { QUIRKS_PUBLIC_PREFIXES, QUIRKS_SYSTEM_ID, HTML401_FRAMESET_TRANSITIONAL, XHTML10_FRAMESET_TRANSITIONAL } = ids;
const QUIRKS_PUBLIC_EXACT = new Set(ids.QUIRKS_PUBLIC_EXACT);

// 文档开头可以出现在 doctype 之前、不影响模式判定的部分：BOM、空白、XML 声明（HTML 解析下是注释）、注释。
// 空白只认 HTML 的 ASCII 空白（U+00A0 等是文本，会让文档落入 quirks）。
const LEADING_RE = /^(?:﻿|[\t\n\f\r ]+|<\?[^>]*>|<!--[\s\S]*?-->)*/;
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
  if (sys === QUIRKS_SYSTEM_ID) return 'quirks';
  if (pub !== null) {
    if (XHTML10_FRAMESET_TRANSITIONAL.some((p) => pub.startsWith(p))) return 'limited-quirks';
    if (sys !== null && HTML401_FRAMESET_TRANSITIONAL.some((p) => pub.startsWith(p))) return 'limited-quirks';
  }
  return 'no-quirks';
}

/**
 * 用 HTML 解析器 + 标准模式近似 XML 解析：去掉开头的 XML 声明与原 doctype（含内部子集），统一换成
 * `<!DOCTYPE html>`。开头的注释保留（不是元素，不影响 L1 路径）。
 * @param {string} html
 * @returns {string}
 */
export function toStandardsMode(html) {
  const lead = html.match(LEADING_RE)?.[0] ?? '';
  const keptLead = lead.replace(/^﻿/, '').replace(/<\?[^>]*>/g, '');
  const rest = html.slice(lead.length).replace(ANY_DOCTYPE_RE, '');
  return `<!DOCTYPE html>\n${keptLead.trimStart()}${rest.replace(/^\s+/, '')}`;
}
