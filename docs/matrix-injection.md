# 矩阵维度注入规范

本文件定义 `conformance/matrix.toml` 全部 7 个维度在参考端（Chromium / WebKit）与被测端（`fushi-layout` 引擎）的统一注入契约（Issue #2）。参考端唯一的注入实现是 `conformance/reference/matrix_inject.mjs`，`extract.mjs` 用 `--viewport` / `--dpr` / `--font-size` / `--line-height` / `--writing-mode` / `--theme` / `--ui-scale` 承接。

## 注入原则

1. **注入层排在所有作者层之前**：所有样式维度写在层 `@layer __fl_matrix_base` 里，且这个层必须是文档里**最早声明**的层。层叠顺序按层名在样式表里第一次出现的先后决定，而 `document.adoptedStyleSheets` 排在文档全部样式表之后——只放在 adoptedStyleSheets 里的层会晚于作者的 `@layer` 声明、优先级反而高于作者分层样式（实测作者 `@layer base { html { font-size: 12px } }` 会被注入的 20px 盖掉）。所以参考端：
   - 规则本身放在 adoptedStyleSheets 里（从文档创建起就生效）；
   - 另在 `<head>` 第一个子节点放一个只含 `@layer __fl_matrix_base;` 的标记 `<style data-fl-matrix-layer-order>`，它在树序上早于作者全部 `<style>` / `<link>`，于是注入层成为第一个层；作者未分层样式本来就高于任何层。
   - 引擎侧等价做法：把注入层当作作者来源里排第一的层（位于 UA 表之后、作者全部层之前）。
2. **不偏移 fl-tree 路径**：标记 `<style>` 不属于用例。参考端的 fl-tree 提取跳过带 `data-fl-matrix-layer-order` 属性的元素，且不计入元素下标，所以 `BoxNode.path` 与原始文档一致；字体守卫本来就不检查 `<style>`。除此之外不新增任何 DOM 节点。
   - **修订（2026-12-11，W1ght 裁定）**：原先「注入零 DOM 污染、只用 adoptedStyleSheets」的设想不再成立——为保证层序必须插入这一个标记 `<style data-fl-matrix-layer-order>`。该节点已被接受，前提是 fl-tree 提取排除它（不导出、不计入元素下标）；除它之外仍不允许注入其他 DOM 节点。
3. **早于脚本生效**：注入在新文档创建时（HTML 解析前）执行。`<head>` 还没解析出来时用 MutationObserver 等它出现；MutationObserver 在解析器执行内联 `<script>` 前的微任务检查点送达，所以内联脚本同步读 `getComputedStyle` 拿到的已是最终矩阵参数与层序。
4. **作者样式优先**：所有注入规则使用 `:where(...)`（零特异度）且位于最低的作者层，用例自身的未分层与分层样式始终优先。

## 各维度规则

| 维度 | 注入方式 | 生效条件 |
|---|---|---|
| `viewport` | 视口尺寸 `W × H`（CSS px） | 全部用例 |
| `device_pixel_ratio` | 设备像素比 `deviceScaleFactor` | 全部用例 |
| `font_size_px` + `ui_scale` | `:where(html) { font-size: <font_size_px * ui_scale>px; }` | 全部用例 |
| `line_height` | `:where(html) { line-height: <line_height>; }` | 全部用例 |
| `writing_mode` | `:where(html[data-fl-flow="neutral"]) { writing-mode: <writing_mode>; }` | 仅在 `<html>` 显式声明 `data-fl-flow="neutral"` 时生效，不破坏专项横排/竖排用例；冒烟用例见 `corpus/smoke/japanese/neutral.html` |
| `theme` | `:where(:root)` 注入主题变量与 `color-scheme`，并对 `:where(body)` 设置默认 `background-color: var(--fl-bg); color: var(--fl-fg);` | 全部用例（不传 `--theme` 时取 `light`）；若 `<html>` 声明 `data-fl-theme="fixed"` 则仅提供变量、不改写 `body` 默认前背景色 |

> **`ui_scale` 的语义（2026-12-11 由 W1ght 裁定）：基准字号 × 缩放。** 根字号 = `font_size_px × ui_scale`，即 UI 缩放只放大基准字号，不缩放视口、`px` 长度或设备像素比；不采用整页缩放（等价于浏览器缩放、所有 CSS px 都放大）的语义。之后再改这一语义属于 GOVERNANCE.md 规定的矩阵维度变更。

## 主题变量表

| 主题 | `color-scheme` | `--fl-bg` | `--fl-fg` | `--fl-muted` | `--fl-border` | `--fl-accent` |
|---|---|---|---|---|---|---|
| `light` | `light` | `#ffffff` | `#111111` | `#595959` | `#d0d7de` | `#1d4e89` |
| `dark` | `dark` | `#121212` | `#eaeaea` | `#a0a0a0` | `#3a3a3a` | `#7cb7ff` |
| `sepia` | `light` | `#f4ecd8` | `#3b2f1e` | `#6e5c45` | `#d2c2a3` | `#7a4b1e` |

主题经根元素的 `color-scheme` 进入级联：后代继承使用配色，CSS 系统颜色（`Canvas`、`CanvasText`、`LinkText` 等）与 `light-dark()` 按它取浅色或深色值，根元素 `color` 的初值和画布底色（深色为 `#121212`）也随之变化。`sepia` 的配色是 `light`。参考端不模拟用户偏好，`prefers-color-scheme` 始终为 `light`，`forced-colors` 始终为 `none`。系统颜色的具体值随参考端平台变化：Linux 取 Chrome 的默认表，Windows 浅色模式取系统原生颜色，引擎按字形度量后端（`--glyph-metrics`）选择。

## Variant ID 格式

variant id **始终包含全部 7 个维度**，未指定的维度取默认值（`horizontal-tb` / `light` / `1`），同一次渲染只有一个 id：

```
w<宽>-h<高>-dpr<dpr>-f<字号>-lh<行高>-<hor|vrl|vlr>-<theme>-s<ui_scale>
```

例如 `w360-h640-dpr2-f16-lhnormal-hor-light-s1`、`w390-h844-dpr3-f20-lh1.5-vrl-dark-s1`。数值按 JavaScript `String(Number)` 输出（`2.0` 写作 `2`）。`fl-tree/1` 的 `meta.variant` 与输出文件名都用它。
