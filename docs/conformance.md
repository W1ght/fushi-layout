# 对照标准

「完美实现」在本项目里只有一个含义：**全自动对照全部通过**。本文定义对照的三层标准、参考端、矩阵和流水线。

## 引擎复现

[对照脚本](../crates/fl_engine/README.md) 从 matrix.toml 读取真实组合，并执行引擎 L1、独立 CPU L2 与自绘 WPT L3。CI 将实际 L1 格子与已有 ratchet 比较。差异报告列出每项失败，任何输入或工具错误必须单独报错。CPU L2 用于发现绘制错误，不能代替切换门槛中的最终 Flutter 画面。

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

## L2 像素比对

实现：`crates/fl_conformance/src/pixel.rs`；命令 `cargo run -p fl_conformance -- pixel-diff <参考.png> <被测.png> --layout <参考.json> [--diff-out <差异.png>] [--mask-out <掩码.png>]`，退出码 0 = 通过。

判据（已于 2026-12-11 由 W1ght 裁定）：

1. **字形边缘掩码**：把 L1 转储里全部字素簇矩形按 `device_pixel_ratio` 换算为物理像素，向外扩展 `L2_AA_RADIUS` 作为候选区；候选区内参考图在该像素 `L2_AA_RADIUS` 邻域里出现两种以上颜色的，记为边缘。候选区外、邻域只有一种颜色的像素（空白、平色背景、粗笔画纯色内部）都不在掩码内。
2. **掩码外**：逐像素零差异。
3. **掩码内**：只放行「抗锯齿能解释」的差异——存在参考图邻域里的两种颜色 `c0`、`c1`，使参考像素与被测像素都落在 `c0 → c1` 混合线段上（逐通道残差 ≤ `L2_BLEND_QUANT_TOLERANCE`），且两者覆盖率之差 ≤ `L2_MAX_COVERAGE_DELTA`。颜色错误、缺字、缺装饰线即使整条落在掩码里也判失败；三色以上交界的像素只能完全相等。
4. 两张截图都必须与转储是同一用例、同一矩阵组合，否则直接报错（防止掩码静默错位）。

容差只有 `pixel.rs` 里的三个常量，是唯一来源，命令行不提供覆盖入口：

| 常量 | 值 | 含义 |
|---|---|---|
| `L2_AA_RADIUS` | `1`（物理像素，切比雪夫距离） | 抗锯齿邻域半径；参考图 3×3 邻域只有一种颜色的像素不可能是过渡带 |
| `L2_MAX_COVERAGE_DELTA` | `0.5` | 同一像素两端覆盖率之差上限；超过意味着墨迹移动或缺失半个像素以上 |
| `L2_BLEND_QUANT_TOLERANCE` | `2.0`（0–255 级，每通道） | 两端各自把混合色舍入到 8 位，每端最多 ±1 级 |

修改任一常量或判据都是容差变更，按 [GOVERNANCE.md](../GOVERNANCE.md) 走。L3 用 `--exact`，要求全部像素完全相等。

## 引擎自测与参考端自测

引擎在每个选定的矩阵组合上绘制 WPT 清单的全部测试页与参考页，直接比较每个像素。参考端的已知失败登记不改变引擎判定。

排查时需分别检查两页与浏览器的 L1，以及浏览器自行绘制的两页是否相同。Windows Chrome 158 本地观察到下列冲突。原始矩阵与隔离复核分别计分，保留全部失败项。

- [available-size-001](../conformance/corpus/wpt/css-writing-modes/available-size-001.html) 的参考页使用固定白色边框。深色与纸色背景下，白色边框和透出的画布颜色不同。
- [font-face-unicode-range-2](../conformance/corpus/wpt/css-fonts/font-face-unicode-range-2.html) 的测试页限制字体范围，参考页用独立 span 切换字体。指定数值行高后，行盒可能采用不同字体度量。两页单独对齐浏览器并不能保证彼此像素全等。
- [着重号字号裁定（2026-12-12）](wpt-emphasis-decision.md)保留 Chromium 逐页一致的字号处理，记录四项原始失败。另见 [WPT 隔离复核](../conformance/corpus/wpt/isolate_reftests.md)。

## 参考端

`conformance/reference/extract.mjs`：只用 Node 内置模块，经 `--remote-debugging-pipe` 直连 Chrome DevTools Protocol 驱动无头 Chromium（Chrome / Edge），输出 L1 JSON 和 L2 PNG。不用 WebSocket：Node 内置 WebSocket 对压缩消息解压后单条硬限 4 MiB，大页面的 `DOM.getDocument` 与提取结果会断连；管道没有这个上限。用例并发提取，每个用例页面用 `createPageTarget` 单独开窗口：同一窗口里的后台标签页 `visibilityState` 为 hidden，不跑 `requestAnimationFrame`，等两帧的稳定等待会挂到超时。宿主工具复用其导出的 `launch`（返回 `{ proc, transport, profile }`）、`Cdp.connect(transport)` 与 `evaluateString(cdp, sid, expr, { contextId, chunkChars, awaitPromise })`。参考端共用的部分（命令行矩阵参数、用例收集与 case_id、fl-tree 提取脚本、输出写出）在 `common.mjs`，矩阵注入在 `matrix_inject.mjs`，各参考端只实现自己的浏览器驱动。脚本用例可声明交互步骤，参考端逐步执行、每步后导出一次，见 [interaction-steps.md](interaction-steps.md)。

**锁定字体加载**：静态页面请求仓库的字体表时，先预热其直接引用的锁定字体文件。这个过程不向 DOM 或 document.fonts 注册新内容，作者样式表仍按原路径加载。包含脚本、iframe 或 object 的文档跳过预热。可用 conformance/reference/extract.stress.mjs 对比串行与并发的几何和截图。

**确定性保护**：页面里任何文字用到非 `@font-face` 锁定字体（`CSS.getPlatformFontsForNode` 报 `isCustomFont=false`），或字体加载失败，该用例直接判失败，不产出参考答案。

**参考答案以 CI 为准**：`reference` job 在 `ubuntu-latest` 上用锁定的 Linux x64 Chrome for Testing（`--headless=new`）生成参考答案。[工作流](../.github/workflows/ci.yml)记录版本与下载包的 SHA-256；校验通过后打印实际版本，两个浏览器测试和全部参考提取步骤使用同一个可执行文件。

Chromium 的字体后端随平台而变（Linux FreeType / Windows DirectWrite / macOS CoreText），同一锁定字体的字形前进宽度在 LayoutUnit（1/64 px）精度上不一致：例如 1000 upem 字体在 Linux 上经 FreeType 16.16 定点缩放，Ahem 20px 的 `1ch` 是 19.984375px、Noto Sans JP 16px 的全角宽在盒尺寸上取整为 16.015625px，而 Windows 上都是整数。所以本地 Windows / macOS 跑出的 L1 / L3 结果只作参考，与 CI 不一致时以 CI 为准；要在本地复现 CI，请在 Linux 上使用工作流锁定的同一 Chrome for Testing 版本。

引擎按字体后端模拟这条差异（`crates/fl_engine/src/glyph_metrics.rs`）：FreeType 模型按 Skia 无微调时的线性度量链计算标称前进——`FT_Set_Char_Size` 的 26.6 字号向零截断、`x_scale = FT_DivFix(字号, upem)`、`linearHoriAdvance = FT_MulDiv(设计前进, x_scale, 64)`；DirectWrite 模型按单精度线性缩放。GPOS 字距与锚点、竖排前进不经字体后端，两种模型相同。后端默认按编译目标选择（Linux 与 Android 构建为 `freetype`，其余为 `directwrite`；macOS / iOS 的 CoreText 未建模，按 `directwrite` 近似），与同一平台上生成的参考答案对照；嵌入宿主（如 Fushi）要对齐某个平台的 WebView 时应显式设置，不依赖编译目标；`fl-engine --glyph-metrics directwrite|freetype` 或环境变量 `FL_GLYPH_METRICS` 可以覆盖，例如在 Windows 上用 `FL_GLYPH_METRICS=freetype` 对照从 CI 下载的 Linux 参考答案。

**升级 Chrome**：单独开 PR，在工作流里一起更新版本与对应 Linux x64 ZIP 的 SHA-256。用候选版本重新生成全部参考答案，跑完工作流中的两组 WPT 像素验证，并逐项复核 [wpt.toml](../conformance/corpus/wpt/wpt.toml) 里的 `reference_known_failure`。按下文的登记规则记录确认发生的变化，在 PR 里附旧版、新版和验证结果。

### 参考端已知失败

L3 要求同一引擎把 WPT 测试页和参考页画成像素全等。若 CI 参考端本身做不到（不是改编错误，而是 Chromium 在本仓库参考配置下的行为与规范不符），在 [wpt.toml](../conformance/corpus/wpt/wpt.toml) 该用例上登记 `reference_known_failure`（失败的 variant 列表）与 `reference_known_failure_reason`（机制、证据、wpt.fyi 上游结果）。`verify_reftests.mjs` 对这些 variant 断言「仍失败」：一旦像素全等就报红，提示删掉标记；截图缺失等「没比成」仍按失败处理。登记不得用来掩盖改编错误，也不放宽任何比对；每条登记由 Maintainer 裁定是否保留。

| 用例 | 失败 variant | 机制 | wpt.fyi（Chrome 159.0.8154.59 linux） | 裁定 |
|---|---|---|---|---|
| `css-writing-modes/available-size-001` | `w360-h640-dpr2`、`w800-h600-dpr1` | Ahem 20px 的 `1ch` 在 Linux 上为 19.984375px；参考页 `border-top: 1ch` 按边框宽度向下取整为 19px，测试页 `padding: 1ch` 不取整，绿块错开 1 CSS px | PASS（上游用系统 `monospace`、800x600@1） | 保留，W1ght，2026-12-11 |
| `css-text-decor/text-emphasis-position-property-001` | `w360-h640-dpr2` | Noto Sans JP 16px 全角宽在 Linux 上略大于 16px；参考页每个 ruby 基底盒宽上取整为 16.015625px 并逐字累积，测试页同一文本串内为整 16px，末字及其圈点在 dpr2 下亚像素错位、抗锯齿不同 | PASS（800x600@1，本仓库同 variant 也通过） | 保留，W1ght，2026-12-11 |

两条同属一个机制：Linux 参考端字形前进宽度的定点误差经 LayoutUnit 取整后，在测试页与参考页走了不同的取整路径。wpt.fyi 上游通过不构成「上游本就失败」的依据，失败只在本仓库的参考配置（锁定 1000 upem 字体、`--font-render-hinting=none`、dpr2）下出现，因此登记为参考端已知失败而非删用例或改参考页。

### 第二参考端：WebKit

`conformance/reference/extract_webkit.mjs`：经 Playwright WebKit（Apache-2.0，按需 `npm install --no-save playwright && npx playwright install webkit`，不写进仓库依赖）渲染同一批用例，输出同构的 `fl-tree/1` L1 JSON 与 L2 PNG（默认 `conformance/out/reference-webkit/`）。命令行参数、矩阵注入、case_id、fl-tree 提取脚本与输出写出和 Chromium 端共用 `common.mjs` / `matrix_inject.mjs`。

WebKit 经 Playwright 拿不到「实际用了哪些平台字体」，字体回退守卫改用 `font_coverage.mjs` 的**静态模型**：锁定字体 = `conformance/fonts/fonts.css` 的 `@font-face`（读字体文件 cmap + `unicode-range`）；页面里每段会渲染的文字（文本节点、`::before` / `::after` 的 `content`、`::marker`、着重号、省略号、自动断字连字符、表单控件的值与占位符）按计算后的 `font-family` 顺序逐个字素簇找第一个覆盖它的族——先遇到非锁定族、没有锁定族覆盖、或覆盖首字符却不覆盖簇内全部字符，都判失败；用到的锁定族还必须在 `document.fonts` 里已加载。与 Chromium 端的差别（都偏严或在文档里明示）：

- 只认 `fonts.css` 里的 `@font-face`；用例自带的 `@font-face` 在 Chromium 端算自定义字体，在这里判失败；
- 按「一簇一个字体」建模；浏览器实际可能给组合附加符单独找字体，这里一律判失败（宁可红）；
- 计数器只按十进制 / 拉丁 / 罗马数字近似，未知的 `list-style-type` 判失败；`::first-letter` / `::first-line` 单独指定的 `font-family`、`<img alt>` 替代文字、表单控件 UA 内部文字（除值与占位符外）不检查；
- cmap 里有映射即视为可渲染；OpenType 整形（合字、`font-feature-settings` 等）引入的字形不单独检查——它们来自同一个字体文件，不会引入系统字体。

这套静态守卫比 Chromium 端偏严（宁可误红、不可误绿），已于 2026-12-11 由 W1ght 裁定接受：WebKit 端因此多判失败的用例按「补锁定字体覆盖 / 改用例」处理，不为放行而放宽守卫。

两端比对：`node conformance/reference/compare_refs.mjs`（默认读 `conformance/out/reference` 与 `conformance/out/reference-webkit`）对两边都有的转储逐个调 `fl-conformance diff`，只有一端有的分别列为缺 WebKit / 缺 Chromium；`fl-conformance diff` 自身出错（退出码 2）单列为工具错误，退出码 2，不会被当成分歧或已裁定。两端不一致的点按 [GOVERNANCE.md](../GOVERNANCE.md) 的仲裁顺序登记进 `conformance/divergences.toml`：裁定表由 `fl-conformance divergences`（Rust `toml` crate，与覆盖守卫同一份校验）解析，只有全部字段齐全、不是 `TODO` 占位、`ruling` 属于 `chromium` / `webkit` / `spec` 的条目才算已裁定并自动沿用；工具为新分歧生成的模板里待填项都是 `TODO`，原样贴进去不算裁定，覆盖守卫也会判红。分歧条目必须人工裁定、工具不代填的这条校验保留（2026-12-11 由 W1ght 裁定）。

## 锁定字体

`conformance/fonts/fonts.json` 固定到 google/fonts 的一个提交，逐文件校验 sha256。`fetch_fonts.mjs` 下载到 `conformance/fonts/files/`（不入库）。用例里用 `var(--fl-font-<文字>)`，不写通用族。

## 矩阵

`conformance/matrix.toml`：视口 × 设备像素比 × 基准字号 × 行高 × 横竖排 × 主题 × UI 缩放。`[[core]]` 组合每个用例必跑，其余维度用两两覆盖（pairwise）生成。参考端提取器支持全部 7 个维度（`--viewport` / `--dpr` / `--font-size` / `--line-height` / `--writing-mode` / `--theme` / `--ui-scale`），注入方式、用例声明契约（`data-fl-flow="neutral"`、`data-fl-theme="fixed"`）与 variant id 格式见 [matrix-injection.md](matrix-injection.md)。UI 缩放的语义是「基准字号 × 缩放」。矩阵注入不是零 DOM 改动：参考端会在 `<head>` 首位插入一个标记 `<style data-fl-matrix-layer-order>` 以固定层序，fl-tree 提取排除它（不导出、不计入元素下标），除此之外不注入任何 DOM 节点（2026-12-11 由 W1ght 裁定）。

## 语料

| 目录 | 内容 |
|---|---|
| `corpus/smoke/<文字>/` | 每个 T0 文字的冒烟用例（覆盖守卫要求至少一个） |
| `corpus/wpt/` | 从 WPT 固定提交引入的 css-writing-modes / css-ruby / css-text / css-text-decor / css-fonts 子集（见 [wpt.toml](../conformance/corpus/wpt/wpt.toml)，含锁定 `Ahem.ttf` 与 L3 像素校验脚本 `verify_reftests.mjs`） |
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

## Fushi 宿主对照（本机）

`conformance/hosts/fushi/`：用本机 Fushi 已导入的真实词典，按 Fushi 弹窗 WebView 的真实方式（popup.html / popup.css / popup.js、注入顺序、默认设置、桥接替身）渲染查词弹窗与翻阅整条阅读（横排 / 竖排），定格成静态快照，再跑参考端与引擎 L1 对照。

```
node conformance/hosts/fushi/run.mjs all --fushi-repo <Fushi 仓库> --article-repo <带翻阅模式的 Fushi 工作树> \
  --data <Fushi 用户数据根> --fushidicts-lib <同版本 fushidicts_ffi> --chrome <chrome-headless-shell>
```

- **export**：Dart 脚本复用 Fushi 工作区的 `fushi_dictionary`（FushiDicts FFI + `buildPopupJsonFromLookup`，与 app 同一条查词链）。每部词典确定性抽样 `--per-dict` 条（默认 20），另抽 `--queries` 个正常查词（默认 50：常用词、活用形、英文），全部启用词典按 Fushi 顺序混排。查询词的来源词典默认按格式与频度自动选（日文取抽样词头里常用词占比最高的 Yomitan 词典，英文取小写拉丁词头过半的词典），可用 `--query-ja-dict` / `--query-en-dict` 指定；`--only-dicts` 限定逐条抽样的词典。来源格式按条目形态判（Yomitan structured-content / MDX HTML）。
- **snapshot**：chrome-headless-shell 加载与 Fushi 同构的弹窗页，等脚本、字体、图片与动画稳定后，把 DOM 与沙箱 iframe 内部定格成无脚本静态 HTML，同时取原页面 L1。`<style>` 保留原始 CSS 文本（只有被页面脚本经 CSSOM 改过的才退回 CSSOM 序列化，报告里计数）；词典自带的 `dictmedia://` 样式表内联成 `<style>`。iframe 内部不参与 L1 比对（提取只走主文档），报告里统计带 iframe 的用例数。
- **engine**：参考端提取快照 L1，先和原页面 L1 比对（快照保真），保真的用例再跑本仓库的 `crates/fl_engine` 并按差异起因节点的计算样式特征归机制。有快照却静默缺参考答案（variant / case_id 口径不一致）时直接报红。
- **report**：脱敏 Markdown，只含计数、机制名、匿名词典编号（`dNN`）与 CSS 属性名。

导出物、快照、结果与报告草稿只写 `conformance/local-dict/`（已 gitignore）或仓库外，不入库、不进 PR；`--work` / `--report-out` 指向仓库里已跟踪的位置（含 `conformance/corpus/`）时拒绝运行。快照、参考端或 diff 出错时退出码为 1。

## Fushi 阅读器宿主对照（本机）

`conformance/hosts/reader/`：用本机的 EPUB，按 Fushi 阅读器的真实输入（设置、原生 sanitize、注入样式表）还原章节页，跑参考端与引擎 L1 对照。正确性以规范 > Chromium 为准，Fushi 只提供输入。

```
node conformance/hosts/reader/host.mjs prepare --codehibiki <codehibiki 检出> [--fushi-compute-lib <库>] <a.epub | 目录> ...
node conformance/hosts/reader/host.mjs render --chrome <chrome-headless-shell>
node conformance/hosts/reader/host.mjs baseline --engine <fl-engine> --differ <fl-conformance>
node conformance/hosts/reader/host.mjs summary
```

- **prepare**：把 `dart/fushi_reader_host_dump_test.dart` 临时复制进 codehibiki 的 `fushi/test/` 用 `flutter test` 运行，直接调用 Fushi 自己的 EPUB 解析、原生 sanitize、`ReaderContentStyles.css` 与阅读器引擎脚本，不手抄 CSS / JS；再做字体锁定（`fontlock.mjs`）与静态页整理（`static_page.mjs`），记录 codehibiki 提交号。这份 Dart 脚本用的是 `package:fushi/src/...` 内部 API，本仓库 CI 不覆盖：codehibiki 一改名就会编译失败，届时按报错同步脚本。
- **组合**（`profiles.mjs`）：primary 主对照是连续模式静态页（横排 / 竖排 / 深色 × 桌面 / 手机），不跑阅读器脚本、不带 FOUC cloak，统一标准模式；Fushi 运行时脚本的 DOM 改写（分页、大图 `block-img` 等）不进主对照，也不在静态页里手写复刻。paged-reference 分页参考组按阅读器装配顺序注入脚本、跑完后定格成静态页，只作参考、不计入通过率，并统计定格保真。
- **render**：参考端渲染。字体回退到锁定字体之外、加载失败或有外网请求的用例记为「参考端无法判定」，不计入通过率；页面里有引擎加载不了的 `@font-face` 时，另渲染一份去掉它们的诊断变体。
- **baseline**：引擎渲染同一输入，与参考端 L1 比对并按差异起因节点的计算样式特征归机制。引擎整页报错时，只有诊断变体能跑通才归为 `engine-error:font-face`，否则记 `engine-error:other`（退出码 101 记 panic）。
- **summary**：`summary.json` 只含通过数与脱敏后的失败结构（无正文、书名、文件名；书与章节用本次运行内的匿名编号，计数分桶）。

书的内容（解包、章节、L1、diff）只写 `--out`（默认 `conformance/out/reader`，已 gitignore）或仓库外；`--out` 指向仓库里其余位置时拒绝运行。

## L1 差异自动跟踪

CI 的「引擎核心矩阵 L1、CPU L2 与引擎 WPT L3」一步在锁定的 Linux Chrome 下跑完核心矩阵后，
`conformance_report.mjs` 从同一轮的 `engine-checks.json`、`engine-batch-report.json` 和逐项 `.diff`
生成 L1 差异摘要 `engine-l1-issues.json`（只含用例路径、组合与各差异类型的条数），不另跑对照。
范围是 `smoke/`、`features/`、`dict/`（含交互步，记作 `用例#stepN`）与引擎回归页；不含 L2、WPT L3 和本地书籍。
附件 `engine-conformance` 里有摘要和逐项 `.diff`。

- 摘要生成即校验：对照未完整结束、有引擎错误、漏跑页面、通过的组合留有旧 `.diff`、出现 `meta`（环境错配）或未知差异类型、与批量报告计数不符，都令 `reference` job 失败，本轮不建单。
- 只有本仓库推送到 `main` 且 `rust`、`reference` 均成功后，`sync-l1-issues` 才带 `issues: write` 运行；写前确认 `main` 仍指向本次提交，同步串行执行。PR 上由 `l1-issues-dry-run` 用同一份摘要只读演练，在作业摘要里列出将要执行的操作。
- 按 fl-conformance 的差异类型（如 `cluster_rect`、`box_rect`）去重：每类一个 Issue，表格按页面和组合列出条数，计数不变时不重复写入。
- 连续 2 轮完整复测都不再出现该类差异，才关闭该类机器人工单，避免偶发不稳定的用例反复开关；再次出现时重开原单。手工锁定或标记为不计划处理的工单不再改动。删除或改名的页面标为「未复测」，留给维护者确认后从表格删去。
- 单轮写入至多每类一次、每张人工单一次（共 11 次），写请求之间间隔 1 秒。
- 已有工单在 `crates/fl_engine/scripts/conformance_issues.mjs` 的 `existing` 中按用例路径登记。机器人只更新自己的单条评论，不改人工工单正文或状态。首次登记前请核对工单范围。
- 机器人管理的正文区块以 `<!-- /fl-l1 -->` 结束，人工补充请写在其后。运行链接指向最近一次差异计数变化，附件保留 14 天。

本机复现（只读现有工单，不写入）：

```sh
node crates/fl_engine/scripts/conformance.mjs --chrome "$CHROME" --output-dir conformance/out/l1-local
node crates/fl_engine/scripts/conformance_report.mjs conformance/out/l1-local conformance/out/l1-local/engine-l1-issues.json
GITHUB_REPOSITORY=hajisensai/fushi-layout node crates/fl_engine/scripts/conformance_issues.mjs --dry-run --report conformance/out/l1-local/engine-l1-issues.json
```

## 守卫

- **只升不降**：`conformance/ratchet.json` 每个「文字/特性」格子的通过数，CI 里下降即红。
- **词典格式覆盖**：见 [dictionaries.md](dictionaries.md#守卫)。
- **语言覆盖**：`conformance/ui_locales.txt`（Fushi 界面语言）每个都映射到 T0 文字；每个 T0 文字有冒烟用例；每个 T0 特性有守卫格子。

## 切换门槛

见 [GOVERNANCE.md](../GOVERNANCE.md#切换门槛)：某类内容的语料 × 全矩阵 × 全 T0 格子三层 100% 才切换。
