// #41：首次布局若用了回退字体，Chromium 在 web font 到达后可能保留旧的行内定位。
// 仅在锁定的外链样式表放行前预热其文件。既不注册新字体，也不改 DOM、CSS 或视口。
import { readFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';

export const LOCKED_STYLESHEET = new URL('../fonts/fonts.css', import.meta.url).href;
const css = readFileSync(new URL(LOCKED_STYLESHEET), 'utf8');
const families = JSON.parse(readFileSync(new URL('fonts.json', LOCKED_STYLESHEET), 'utf8')).files
  .filter((face) => (face.stylesheet ?? 'fonts.css') === 'fonts.css');
const aliases = new Map([...css.matchAll(/(--fl-font-[\w-]+)\s*:\s*([^;]+);/g)].map((m) => [m[1], m[2]]));

/**
 * 仅给静态页预热其直接引用的锁定字体栈。任意输入路径、URL 都不能成为预热的请求源。
 * 未在 HTML 里声明的其它字体仍由浏览器按需获取，照常接受平台字体守卫检查。
 * @param {string} html
 * @returns {string[]}
 */
export function lockedFontHints(html) {
  if (/<(?:script|iframe|object)\b/i.test(html)) return [];
  const stacks = [...html.matchAll(/var\(\s*(--fl-font-[\w-]+)/gi)].map((m) => aliases.get(m[1]) ?? '');
  return families
    .filter(({ family }) => html.includes(family) || stacks.some((value) => value.includes('"' + family + '"')))
    .map(({ file }) => new URL('files/' + file, LOCKED_STYLESHEET).href);
}

/**
 * 必须用当前文档的主世界。隔离世界的 file: 字体不会与作者样式共享资源缓存。
 * @param {string} file
 * @returns {Promise<string | null>}
 */
export async function preloadExpression(file) {
  const urls = lockedFontHints(await readFile(file, 'utf8'));
  if (!urls.length) return null;
  const sources = urls.map((url) => 'url(' + JSON.stringify(url) + ')');
  return 'Promise.all(' + JSON.stringify(sources) +
    '.map(src => new FontFace("fl-preload", src).load())).then(() => true)';
}
