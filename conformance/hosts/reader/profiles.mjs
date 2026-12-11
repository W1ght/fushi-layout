// 阅读器宿主还原的矩阵：视口 × 阅读器设置。
//
// 正确性以规范 > Chromium 为准（GOVERNANCE 仲裁顺序）；Fushi 阅读器只提供真实输入：
// 它的设置（字号、行高、书写方向、主题色、字体链）与注入的样式表进入输入，
// 它的运行时脚本（分页引擎、DOM 改写，如把 <p> 内大图包进 div.block-img-wrapper）不进主对照。
//
// 视口：
// - desktop：Windows 默认窗口（fushi/windows/runner/main.cpp `Win32Window::Size size(1280, 720)`），
//   阅读器 WebView 铺满窗口，DPR 1；
// - phone：常见 Android 手机逻辑分辨率 412×915、DPR 2.625（mobile 视口，尊重 viewport meta）。
//
// 组（group）：
// - primary：连续（滚动）模式的静态页——Fushi 的 sanitize + 注入样式，不跑阅读器脚本、不带
//   FOUC cloak。比书本身的排版（竖排、ruby、行内盒、插图、字体回退等），计入通过率。
//   设置：horizontal（强制横排）、vertical（强制竖排）、dark（跟随原书 + dark-theme）。
// - paged-reference：Fushi 出厂设置（分页 multicol），按阅读器装配顺序注入脚本后定格，只作参考、
//   不计入通过率。分页将按 CSS Fragmentation / Paged Media 规范由引擎原生实现，不对齐 multicol 变通。
// chrome inset（顶栏 / 底栏 / 状态行预留）取 0。

/**
 * @typedef {{
 *   id: string,
 *   group: 'primary' | 'paged-reference',
 *   staticPage: boolean,
 *   platform: 'windows' | 'android',
 *   width: number,
 *   height: number,
 *   dpr: number,
 *   mobile: boolean,
 *   theme?: string,
 *   writingMode?: string,
 *   followBookLayout?: boolean,
 *   viewMode?: string,
 *   topInset: number,
 *   bottomInset: number,
 * }} Profile
 */

/** @type {ReadonlyArray<{ id: string, platform: 'windows' | 'android', width: number, height: number, dpr: number, mobile: boolean }>} */
const VIEWPORTS = [
  { id: 'desktop', platform: 'windows', width: 1280, height: 720, dpr: 1, mobile: false },
  { id: 'phone', platform: 'android', width: 412, height: 915, dpr: 2.625, mobile: true },
];

/** @type {ReadonlyArray<{ id: string, group: 'primary' | 'paged-reference', theme?: string, writingMode?: string, followBookLayout?: boolean, viewMode?: string }>} */
const SETTINGS = [
  { id: 'horizontal', group: 'primary', viewMode: 'continuous', writingMode: 'horizontal-tb', followBookLayout: false },
  { id: 'vertical', group: 'primary', viewMode: 'continuous', writingMode: 'vertical-rl', followBookLayout: false },
  { id: 'dark', group: 'primary', viewMode: 'continuous', theme: 'dark-theme' },
  { id: 'paged', group: 'paged-reference' },
];

/**
 * 展开全部组合；`only` 非空时只保留 id 在其中的组合。
 * @param {readonly string[]} only
 * @returns {Profile[]}
 */
export function expandProfiles(only) {
  /** @type {Profile[]} */
  const out = [];
  for (const v of VIEWPORTS) {
    for (const s of SETTINGS) {
      const id = `${v.id}-${s.id}`;
      if (only.length > 0 && !only.includes(id)) continue;
      out.push({
        id,
        group: s.group,
        staticPage: s.group === 'primary',
        platform: v.platform,
        width: v.width,
        height: v.height,
        dpr: v.dpr,
        mobile: v.mobile,
        theme: s.theme,
        writingMode: s.writingMode,
        followBookLayout: s.followBookLayout,
        viewMode: s.viewMode,
        topInset: 0,
        bottomInset: 0,
      });
    }
  }
  return out;
}

/**
 * 与 fl-engine `RenderOptions::variant_id` 同格式的变体 id（字号 / 行高取引擎默认；
 * 宿主还原不做矩阵注入，`--matrix-injection none`，横竖排 / 主题由 Fushi 的样式表决定，
 * 矩阵维度保持中性值 hor-light-s1）。
 * @param {Profile} p
 * @returns {string}
 */
export function variantId(p) {
  return `w${p.width}-h${p.height}-dpr${p.dpr}-f16-lhnormal-hor-light-s1`;
}
