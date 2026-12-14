// 矩阵维度注入公共模块：参考端（Chromium / WebKit）唯一的注入实现，契约见 docs/matrix-injection.md。

export const THEMES = Object.freeze({
  light: Object.freeze({
    colorScheme: 'light',
    bg: '#ffffff',
    fg: '#111111',
    muted: '#595959',
    border: '#d0d7de',
    accent: '#1d4e89',
  }),
  dark: Object.freeze({
    colorScheme: 'dark',
    bg: '#121212',
    fg: '#eaeaea',
    muted: '#a0a0a0',
    border: '#3a3a3a',
    accent: '#7cb7ff',
  }),
  sepia: Object.freeze({
    colorScheme: 'light',
    bg: '#f4ecd8',
    fg: '#3b2f1e',
    muted: '#6e5c45',
    border: '#d2c2a3',
    accent: '#7a4b1e',
  }),
});

/** writing_mode 取值 → variant id 里的短名。 */
export const WRITING_MODES = Object.freeze({
  'horizontal-tb': 'hor',
  'vertical-rl': 'vrl',
  'vertical-lr': 'vlr',
});

/** 注入层名。 */
export const MATRIX_LAYER = '__fl_matrix_base';

/**
 * 声明层顺序的标记 `<style>` 的属性名。参考端的 fl-tree 提取与字体守卫都跳过带此属性的元素，
 * 且不计入元素下标，因此 `BoxNode.path` 与原始文档一致。
 */
export const LAYER_ORDER_ATTR = 'data-fl-matrix-layer-order';

/** 不指定扩展维度时的取值（与 matrix.toml 第一个 [[core]] 组合一致）。 */
export const MATRIX_DEFAULTS = Object.freeze({
  viewport: '360x640',
  dpr: 2,
  fontSize: 16,
  lineHeight: 'normal',
  writingMode: 'horizontal-tb',
  theme: 'light',
  uiScale: 1,
});

const LINE_HEIGHT_RE = /^(normal|\d+(?:\.\d+)?(?:px|em|rem|%|lh|rlh)?)$/;

/**
 * @typedef {{
 *   fontSize: number,
 *   lineHeight: string,
 *   writingMode: string,
 *   theme: string,
 *   uiScale: number,
 * }} MatrixStyleOptions
 */

/**
 * @typedef {MatrixStyleOptions & { vw: number, vh: number, dpr: number }} MatrixVariantOptions
 */

/**
 * 行高是否合法：normal 或正数 / 正长度。
 * @param {string} v
 * @returns {boolean}
 */
export function isValidLineHeight(v) {
  if (!LINE_HEIGHT_RE.test(v)) return false;
  return v === 'normal' || Number.parseFloat(v) > 0;
}

/**
 * 校验注入用的矩阵维度，非法时抛出可读错误。
 * @param {MatrixStyleOptions} opt
 * @returns {void}
 */
export function validateMatrixOptions(opt) {
  if (!Number.isFinite(opt.fontSize) || !(opt.fontSize > 0)) {
    throw new Error(`--font-size 必须是有限正数：${opt.fontSize}`);
  }
  if (typeof opt.lineHeight !== 'string' || !isValidLineHeight(opt.lineHeight)) {
    throw new Error(`--line-height 非法：${opt.lineHeight}（应为 normal 或正数/合法长度值）`);
  }
  if (!Object.hasOwn(WRITING_MODES, opt.writingMode)) {
    throw new Error(`--writing-mode 非法：${opt.writingMode}（可选：${Object.keys(WRITING_MODES).join(', ')}）`);
  }
  if (!Object.hasOwn(THEMES, opt.theme)) {
    throw new Error(`--theme 非法：${opt.theme}（可选：${Object.keys(THEMES).join(', ')}）`);
  }
  if (!Number.isFinite(opt.uiScale) || !(opt.uiScale > 0)) {
    throw new Error(`--ui-scale 必须是有限正数：${opt.uiScale}`);
  }
}

/**
 * 构造 `@layer __fl_matrix_base` 基准 CSS（全部维度都有取值，主题始终注入）。
 * @param {MatrixStyleOptions} opt
 * @returns {string}
 */
export function buildMatrixCss(opt) {
  validateMatrixOptions(opt);
  // ui_scale 的语义定为「基准字号 × 缩放」（W1ght，2026-12-11 裁定），见 docs/matrix-injection.md。
  const effectiveFontSize = Number((opt.fontSize * opt.uiScale).toFixed(6));
  const t = THEMES[/** @type {keyof typeof THEMES} */ (opt.theme)];
  const rules = [
    `:where(html) { font-size: ${effectiveFontSize}px; line-height: ${opt.lineHeight}; }`,
    `:where(html[data-fl-flow="neutral"]) { writing-mode: ${opt.writingMode}; }`,
    `:where(:root) { color-scheme: ${t.colorScheme}; --fl-bg: ${t.bg}; --fl-fg: ${t.fg}; --fl-muted: ${t.muted}; --fl-border: ${t.border}; --fl-accent: ${t.accent}; }`,
    `:where(html:not([data-fl-theme="fixed"]) body) { background-color: var(--fl-bg); color: var(--fl-fg); }`,
  ];
  return `@layer ${MATRIX_LAYER} {\n  ${rules.join('\n  ')}\n}`;
}

/**
 * 在页面里运行（新文档创建时、HTML 解析前）：注入矩阵样式，并让注入层成为最早声明的层。
 *
 * 层叠顺序按层名在样式表里「第一次出现」的先后决定，而 adoptedStyleSheets 排在文档全部样式表之后；
 * 只放在 adoptedStyleSheets 里的层会晚于作者 `@layer` 声明、优先级反而更高。所以另放一个只含
 * `@layer __fl_matrix_base;` 的标记 `<style>` 作为 `<head>` 的第一个子节点，它在树序上早于作者的全部
 * `<style>` / `<link>`，于是注入层排在所有作者层之前；作者未分层样式本来就高于任何层。
 * `<head>` 还没解析出来时用 MutationObserver 等它出现；MutationObserver 在解析器执行内联脚本前的
 * 微任务检查点送达，所以内联脚本读到的已是最终层序。
 * @param {string} css 规则（adoptedStyleSheets，从文档创建起就生效）
 * @param {string} orderCss 层顺序声明
 * @param {string} attr 标记属性名
 * @returns {void}
 */
function installMatrixStyles(css, orderCss, attr) {
  const sheet = new CSSStyleSheet();
  sheet.replaceSync(css);
  document.adoptedStyleSheets = [sheet, ...document.adoptedStyleSheets];
  const place = () => {
    const head = document.head;
    if (!head) return false;
    let marker = null;
    for (const c of head.children) {
      if (c.hasAttribute(attr)) marker = c;
    }
    if (!marker) {
      marker = document.createElement('style');
      marker.setAttribute(attr, '');
      marker.textContent = orderCss;
    }
    if (head.firstChild !== marker) head.insertBefore(marker, head.firstChild);
    return true;
  };
  if (place()) return;
  const mo = new MutationObserver(() => {
    if (place()) mo.disconnect();
  });
  mo.observe(document, { childList: true, subtree: true });
}

/**
 * 构造在新文档创建时执行的注入脚本（CDP `Page.addScriptToEvaluateOnNewDocument` /
 * WKWebView 宿主的 `WKUserScript`（文档开始时注入）共用）。
 * @param {MatrixStyleOptions} opt
 * @returns {string}
 */
export function buildMatrixInjectScript(opt) {
  const css = buildMatrixCss(opt);
  const args = [css, `@layer ${MATRIX_LAYER};`, LAYER_ORDER_ATTR].map((v) => JSON.stringify(v));
  return `(${installMatrixStyles.toString()})(${args.join(', ')});`;
}

/**
 * 生成规范 variant id：始终包含全部 7 个维度（与 matrix.toml 注释一致），同一渲染只有一个 id。
 * 形如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1`。
 * @param {MatrixVariantOptions} opt
 * @returns {string}
 */
export function formatVariantId(opt) {
  validateMatrixOptions(opt);
  const wm = WRITING_MODES[/** @type {keyof typeof WRITING_MODES} */ (opt.writingMode)];
  return `w${opt.vw}-h${opt.vh}-dpr${opt.dpr}-f${opt.fontSize}-lh${opt.lineHeight}-${wm}-${opt.theme}-s${opt.uiScale}`;
}
