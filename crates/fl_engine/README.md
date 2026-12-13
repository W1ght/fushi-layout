# fl_engine

fushi-layout 排版引擎原型：HTML 解析 → 级联 → 块 / 行内 / 基础 flex 布局 → `fl-tree/1` 转储与显示列表。
对照标准见 [docs/conformance.md](../../docs/conformance.md)。

## 复现对照

一条命令跑完「参考端提取 → 引擎渲染 → L1 比对 → 按格子汇总」，覆盖两组用例 × 三个 `[[core]]` 变体
（360×640@2x 16px normal、390×844@3x 20px 1.5、1920×1080@1x 14px 2.0）：

- **语料**：`conformance/corpus/smoke` 与 `conformance/corpus/features`，按用例的 `<meta name="fl-features">`
  计入 ratchet 格子（与 `fl-conformance batch` 同一套映射规则）；
- **引擎回归语料**：[tests/corpus](tests/corpus)，匿名块、外边距折叠、`<br>`、inline-block、flex 等引擎机制的最小用例，
  不对应任何「文字/特性」格子、不计入 ratchet。参考端用 `extract.mjs --case-root crates/fl_engine/tests/corpus` 提取，
  答案写在参考目录的 `fl_engine-regression/` 下。

```sh
node conformance/fonts/fetch_fonts.mjs          # 锁定字体（一次）
npx playwright install chromium-headless-shell  # 或任一 Chromium；本机系统 Chrome / Edge 的 headless 可能直接退出

node crates/fl_engine/scripts/conformance.mjs \
  --chrome <chrome-headless-shell 可执行文件> \
  --matrix-injection layer \
  --results conformance/out/engine-results.json
```

- 退出码 0 = 全部用例 L1 0 差异；不一致的 diff 写在 `conformance/out/engine/<用例>/<变体>.diff`
  （回归语料在 `conformance/out/engine-regression/`）。
- `--results` 是 ratchet 格式的结果（由 `fl-conformance batch` 按 `fl-features` 汇总，列出基线全部格子），
  `cargo run -p fl_conformance -- ratchet check|bump conformance/ratchet.json <结果>` 检查 / 抬基线。
- 参考端默认串行提取（`--concurrency 1`）：提取器多路并发时参考答案偶发不稳定，见下文「已知问题」。
- 冒烟用例与回归语料的严格对照也做成了测试（默认 `#[ignore]`，缺字体 / 参考答案 / 词典直接失败，不跳过）：

  ```sh
  FL_REFERENCE_DIR=conformance/out/reference FL_MATRIX_INJECTION=layer \
  FL_HYPHEN_DATA=<chrome 目录>/hyphen-data cargo test --release -p fl_engine -- --ignored
  ```

### 分开保存不同平台的对照产物

在同一提交上复用已生成的参考时，给每轮指定独立目录。比如已经准备好两套参考和同版断字词典时，可依次执行

```sh
node crates/fl_engine/scripts/conformance.mjs --skip-extract --reference conformance/out/ref-linux --output-dir conformance/out/run-linux --hyphen-data "$FL_HYPHEN_DATA"
node crates/fl_engine/scripts/conformance.mjs --skip-extract --reference conformance/out/ref-win --output-dir conformance/out/run-win --hyphen-data "$FL_HYPHEN_DATA"
```

每个目录各有 `engine/`、`engine-regression/`、`engine-results.json` 和 `engine-batch-report.json`。
未指定 `--reference` 时也在该目录的 `reference/` 写入或读取参考。显式 `--results` 只覆盖格子结果路径。
不传 `--output-dir` 保持原路径约定。重跑会替换当前用例和变体的旧转储与差异，保留其他变体。
平台标签由调用者按参考来源指定。脚本不会按运行 Node 的平台推断参考来源，也不会自动改动基线。

### 提取器版本与矩阵注入方式

引擎要和参考端用**同一种**方式注入矩阵的基准字号 / 行高，`--matrix-injection` 选择：

| 取值 | 对应提取器 | 注入内容 | 层叠位置 |
|---|---|---|---|
| `layer`（默认） | main 的 `conformance/reference/extract.mjs`（#22 合入后的写法） | adoptedStyleSheets：`@layer __fl_matrix_base { :where(html) { font-size; line-height } }` | 作者源、最先声明的层、特异性 0：用例自己的任何 `html` 规则都覆盖它 |
| `style-element` | #22 之前 main 的 `extract.mjs` 本意（`<head>` 最前插入普通 `<style>html{…}</style>`） | 普通 `<style>`，DOM 里多出一个 `head` 子元素 | 作者源、未分层、文档顺序最早、特异性 (0,0,1) |
| `none` | #22 之前 main 的 `extract.mjs` 在 Chromium 160 上的实际效果 | 无 | — |

引擎不假设某一种：注入的样式按 CSS Cascade 5 进入级联（`@layer` 声明顺序、未分层优先、`:where()` 特异性 0、文档顺序），
`style-element` 还会真的把 `<style>` 插到 `<head>` 首位，转储的 `head` 子树与参考端一致。

#22 之前 main 的提取器用 `Page.addScriptToEvaluateOnNewDocument` 注册 `DOMContentLoaded` 监听，在 Chrome for Testing
160.0.8195.19 的 headless shell 上该监听不触发，变体 2 / 3 实际按 16px / normal 渲染。#22 合入后 main 的提取器改用
`@layer` 注入，对照数字以 main 的 `extract.mjs`（`layer`）为准；
`style-element` 用在 `load` 之后经 `Runtime.evaluate` 插入同一段 `<style>` 的提取器验证过。

### 自动断字（`hyphens: auto`）

Chromium 在 Windows / Linux 上按 `lang` 读取自带组件 `hyphen-data/hyph-<locale>.hyb`（Android minikin 格式，
源自 TeX hyph-utf8 的 Liang 断字模式）。引擎读取**同一批文件**（`--hyphen-data`，脚本默认取 `<chrome 目录>/hyphen-data`），
算法与 Blink 逐项对应，见 [src/hyphenation.rs](src/hyphenation.rs) 头注释。仓库不分发词典。

参考端是否断字取决于环境：没有 `hyphen-data` 的 Chromium（或 macOS 上走系统断字的 Chrome / Safari）结果不同。
对照时引擎必须指向参考端那份 Chromium 的 `hyphen-data`；不给 `--hyphen-data` 时引擎不做自动断字，
对应「参考端没有词典」的环境，而不是把断字差异当成通过。

## 断行与排版探针

- `scripts/line_break_probe.mjs`（断点层）：文本 × lang × `line-break` × `word-break` 矩阵，Chromium 在 `width: 0`
  下逐标量取行位置，与 `fl-engine line-breaks` 比对。`--set dev`（开发集，调规则只看它）、`--set holdout`
  （留出集，只在最终验证时跑）、`--set white-space`（`line-break: anywhere` × `white-space` 子矩阵）；
  `--baseline-engine <支持 line-breaks 的旧版引擎>` 统计相对基线的断点退步，退步边界再做定宽复测，区分断点层退步与
  `width: 0` 才出现的排版层差异。
- `scripts/layout_probe.mjs`（排版层）：锁定字体的用例走 extract.mjs + L1 比对（泰文、U+3000 悬挂、正交流），
  另用 `width: 0` 比较泰文及缺锁定字体的文字（天城文、希伯来文、emoji）的行结构。输出中的
  `8+1` 表示 UTF-16 偏移 8 处的字素簇从第二个矩形起换行。

在仓库根目录运行（先下载锁定字体）：

```sh
cargo build --release -p fl_engine -p fl_conformance
node crates/fl_engine/scripts/line_break_probe.mjs --chrome "$CHROME" --set dev --verbose
node crates/fl_engine/scripts/line_break_probe.mjs --chrome "$CHROME" --set white-space
node crates/fl_engine/scripts/layout_probe.mjs --chrome "$CHROME"
```

断点探针未给基线时只汇报匹配数。有基线时，开发集和留出集分别传入同一份旧版引擎；
如需比对没有 `line-breaks` 命令的旧版，可在旧版的独立副本中仅移植 TSV 读取与输出代码，
调用其三参数 `line_break_opportunities`，忽略语言列；旧版不支持的 `anywhere` 按其默认值 `auto` 处理。
也可用 `--baseline` 读取对应集合的旧版输出。先冻结规则，再运行一次 `--set holdout`。

## 已知问题

- 参考端 `extract.mjs` 默认 4 路并发提取时，`smoke/japanese/vertical` 在 390×844@3x 20px 1.5 变体下偶发与
  串行提取结果相差 3.5px（`1/1/0`、`1/1/1` 的字素簇 x 坐标），单独提取稳定，见 issue #41。对照脚本因此默认 `--concurrency 1`。
  矩阵入口 `conformance/reference/batch.mjs` 也默认串行，CI 采集参考时显式指定单并发。
  要复查并发差异，可对同一组用例分别执行默认配置和 `--concurrency 4`，用不同的 `--out` 保留两批结果。
  单独调用 `extract.mjs` 的默认并发度不变。

## 已知限制

- 行内非替换元素（如 `<span>`）的 margin / border / padding 既不参与行内排布，也不计入它的盒矩形。
- flex 只实现单行 / 多行的基础算法：`order`、`align-content`、`flex-flow` 简写、基线对齐、竖排 flex 未实现。
- 竖排里不支持 inline-block 原子盒；`hyphens: auto` 只在横排生效。
- `white-space` 未进级联，排版一律按 `normal` 折叠空白；断点函数
  `line_break_opportunities_with_white_space`（及 `line-breaks --with-white-space`）已按 `white-space` 处理
  `line-break: anywhere` 的悬挂空白与 `nowrap` / `pre`。
- 横排 `word-break: break-all` 支持在泰文等 `SA` 字素簇的末标量前换行（如 `น้|ำ`、`ข|ี`），
  同一簇跨行时保留多个矩形。竖排仍以整个扩展字素簇为最小单位。
- break-all 下 SA 簇的边界按 UAX #29 计算，与 Chromium 不完全一致（Chrome 160 width:0 实测）：
  高棉文 Chromium 把 coeng 与后一辅音并入同一簇（`ក្|ក|ខ្ម|ែ|រ`），引擎多出 `ខ្|ម`；
  缅文 Chromium 不在前置元音 `ေ` 两侧断（`တော|်`），引擎断成 `တ|ေ|ာ|်`。
  两者都不会让行首出现孤立的隐形叠加符。高棉文在 normal / keep-all / anywhere 下同样因簇划分与
  词典切词和 Chromium 不同（`scripts/layout_probe.mjs` 行结构用例保留失败输出）。
- 泰文按 ICU4X 词典切词，个别词界与 Chromium（ICU4C 词典）不同（如 `ดี|มาก` 与 `ดีม|า|ก`）。
