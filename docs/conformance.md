# 对照标准

「完美实现」在本项目里只有一个含义：**全自动对照全部通过**。本文定义对照的三层标准、参考端、矩阵和流水线。

## 三层标准

| 层 | 比什么 | 通过条件 | 为什么能严格 |
|---|---|---|---|
| **L1 布局几何** | 每个元素的 border box；每个文本节点里每个扩展字素簇（UAX #29）的矩形 | 四个分量与参考端相差都 ≤ 1/64 CSS px（Chromium `LayoutUnit` 精度） | 两端用同一批锁定字体、同源整形算法（HarfBuzz 系），字形前进宽度本应完全一致 |
| **L2 像素** | Fushi 里 Flutter（Impeller）最终画面 vs 参考端截图 | 非字形边缘像素零差异；只放宽字形边缘的抗锯齿 | Skia 与 Impeller 光栅化不同，逐像素全等做不到也没意义；但颜色、背景、装饰线、遮挡错误都在非边缘区 |
| **L3 规范自测** | W3C WPT reftest（测试页与参考页都由我们自己渲染） | 像素完全相等 | 同一个引擎画两遍，没有光栅化差异 |

不和浏览器做「整张截图逐像素全等」：那条标准永远是红的，也说明不了任何问题。

## L1 转储格式

格式定义在 `crates/fl_tree`（`fl-tree/1`），参考端和被测端都输出它：

- 元素路径 `path`：从 `<html>` 起每层取「在父元素的元素子节点里的下标」，用 `/` 连接，根为空串；
- 文本按 DOM 文本节点记录（`node_index` 是在父元素全部子节点里的下标），每个字素簇记 UTF-16 偏移和 `getClientRects()` 等价的矩形列表；
- `head` / `script` / `style` / `title` / `template` / `noscript` 内的文本不导出；
- 带脚本的用例：两端都执行脚本，导出的是 `load` 之后的布局（交互步骤见 [dictionaries.md](dictionaries.md#脚本)）。

比对：`cargo run -p fl_conformance -- diff <参考.json> <被测.json>`，输出全部不一致（JSON），退出码 0 = 通过。

## 参考端

`conformance/reference/extract.mjs`：只用 Node 内置模块，直连 Chrome DevTools Protocol 驱动无头 Chromium（Chrome / Edge），输出 L1 JSON 和 L2 PNG。

**确定性保护**：页面里任何文字用到非 `@font-face` 锁定字体（`CSS.getPlatformFontsForNode` 报 `isCustomFont=false`），或字体加载失败，该用例直接判失败，不产出参考答案。

第二参考端（WebKit，经 Playwright WebKit 或 WPE）待接入；两端不一致的点按 [GOVERNANCE.md](../GOVERNANCE.md) 的仲裁顺序登记进 `conformance/divergences.toml`。

## 锁定字体

`conformance/fonts/fonts.json` 固定到 google/fonts 的一个提交，逐文件校验 sha256。`fetch_fonts.mjs` 下载到 `conformance/fonts/files/`（不入库）。用例里用 `var(--fl-font-<文字>)`，不写通用族。

## 矩阵

`conformance/matrix.toml`：视口 × 设备像素比 × 基准字号 × 行高 × 横竖排 × 主题 × UI 缩放。`[[core]]` 组合每个用例必跑，其余维度用两两覆盖（pairwise）生成。现阶段提取器支持视口、设备像素比、基准字号、行高四个维度；横竖排与主题由用例自身决定，作为矩阵维度注入的方式待定（见 issue）。

## 语料

| 目录 | 内容 |
|---|---|
| `corpus/smoke/<文字>/` | 每个 T0 文字的冒烟用例（覆盖守卫要求至少一个） |
| `corpus/engine/` | 引擎机制的最小回归用例（匿名块、外边距折叠、`<br>`、inline-block、flex、断字等），对照方式同冒烟用例，见 [crates/fl_engine/README.md](../crates/fl_engine/README.md) |
| `corpus/wpt/` | 从 WPT 引入的 css-writing-modes / css-ruby / css-text / css-text-decor / css-fonts 子集（待接入） |
| `corpus/dict/<格式>/` | 词典条目冒烟用例（MDX / Yomitan / DSL / StarDict，原创内容，含带脚本的 MDX 条目）；真实词典只在本机对照，见 [dictionaries.md](dictionaries.md) |
| `corpus/fuzz/` | 按 CSS 子集随机生成的用例，失败的自动 delta 缩减后收进来：`fl-conformance fuzz run <工作目录> --engine-cmd <模板>` 串起「生成 → 参考端 `extract.mjs` 与被测端成对提取比对 → 失败自动缩减 → 按内容重推 `fl-features` 归档到 `corpus/fuzz/<文字>/`」；退出码约定见 `crates/fl_conformance/src/fuzz_run.rs` 与 `pair_run.rs` |

## 本地词典对照

真实词典受版权保护，不进语料。`fl-conformance local-dict <条目目录> --engine-cmd <模板> --name <词典名> --format <格式> [--sample N]`
在本机抽样 N 个条目，对每个抽中的条目自己调用参考端 `extract.mjs`（`--case-root` 指向条目目录，条目原地渲染）与被测端并比对：

- 条目目录放在仓库外，或放在已被 `.gitignore` 忽略的 `conformance/local-dict/`；工具拒绝 `conformance/corpus/` 下的条目目录。
- 条目按 BOM / `<meta charset>` 解码（GBK、Shift_JIS、UTF-16 等）；解不出来的记为单条失败，继续跑。
- 对外报告（stdout JSON、`--markdown-out`）只含通过数、差异类型计数、结构特征计数、匿名编号、大小分桶与差异的结构摘要，
  按白名单脱敏，不含任何来自条目内容的字符串；抽中了哪些条目只写进本机清单 `*.local.json`（已忽略，勿公开）。
- 参考端给不出可信答案（字体回退等）的条目单独计数，不计入通过率；命令崩溃等工具错误中止运行（退出码 2）。

## 守卫

- **只升不降**：`conformance/ratchet.json` 每个「文字/特性」格子的通过数，CI 里下降即红。
- **词典格式覆盖**：见 [dictionaries.md](dictionaries.md#守卫)。
- **语言覆盖**：`conformance/ui_locales.txt`（Fushi 界面语言）每个都映射到 T0 文字；每个 T0 文字有冒烟用例；每个 T0 特性有守卫格子。

## 切换门槛

见 [GOVERNANCE.md](../GOVERNANCE.md#切换门槛)：某类内容的语料 × 全矩阵 × 全 T0 格子三层 100% 才切换。
