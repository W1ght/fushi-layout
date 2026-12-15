# 路线图：目标重定与可并行执行计划

状态：**提案**，2026-12-15 起草，待 Maintainer 裁定[第 3 节](#3-待裁定事项)。裁定前，标了「可先做」的工作包不依赖裁定结果，可以直接开工。

本文是执行清单：每个工作包写明做什么、动哪些文件、依赖什么、怎样算完成。认领方式沿用 [CONTRIBUTING.md](../CONTRIBUTING.md)，一个工作包同时只有一个认领人。

## 1. 目标

把 Fushi 里渲染「自己可控内容」的 WebView 全部换成本引擎，终态是这些界面不再创建 WebView。

1. 日文、中文排版质量不低于 WebView。
2. 之后所有登记文字的排版质量不低于 WebView。
3. 绝大多数排版能渲染（定义见[第 4 节](#4-验收标准)）。
4. 带脚本的 MDX 词典和 Anki 卡片模板也在替换范围内，不留在 WebView。

### 范围内（Fushi 现有 WebView 使用点）

| 内容 | Fushi 侧入口（相对 `fushi/lib/`） | 现在的实现 |
|---|---|---|
| 查词弹窗、全局查词 | `src/pages/implementations/dictionary_popup_webview.dart`、`src/lookup/global_lookup_*` | `assets/popup/*.js` 是一个 JS 应用，约 46 个桥接 handler |
| 歌词 / 有声书 | `reader_fushi/lyrics.part.dart`、`src/media/audiobook/lyrics_mode_html.dart` | Dart 拼 HTML |
| EPUB / 小说阅读器 | `reader_fushi/webview.part.dart`、`src/reader/*` | `assets/reader_engine/*.js` + CSS 多栏分页，宿主约 100 处注入脚本 |
| Anki / SRS 卡面 | `src/pages/implementations/srs/srs_card_face.dart` | 用户的 Anki 模板 HTML + JS，约 16 个 handler |
| 漫画阅读器的叠加层 | `src/media/manga/reader/manga_fushi_page.dart` | Dart 拼 HTML，图片 + OCR 气泡 |
| 小工具页 | 词典样式预览、Anki 字段预览、Anki 视频模板、有声书剪辑渲染 | Dart 拼 HTML |

### 范围外

加载任意网站的界面继续用 WebView：内置浏览器、Web 视频、各类登录与过验证页、无头抓取（网页小说、网页漫画扫描、Apple Music 桥、LNReader 运行时）。Lapis 样式编辑器涉及富文本编辑，本路线图不覆盖。

## 2. 现状

- 2026-12-11 至 12-15 共 605 个提交，约 21 万行。交付进度 0/4 类内容，Flutter 接入未开始，Fushi 仓库里没有任何对本引擎的引用。
- 引擎已有：HTML 解析、自研级联、块 / 行内 / 弹性 / 网格 / 表格 / 浮动 / 定位 / 多栏 / 原生分页、竖排、ruby、[fl-display/2 帧](display.md)、CPU 绘制、[QuickJS 脚本会话](script-engine.md)。主线 L1 为 1619/1713。
- 引擎没有：宿主会话接口（现在只有一次性的 `render_html` / `render_html_paged`）、命中测试、选区、C ABI、Flutter 绘制端、设备字体回退、实时时钟下的动画、性能基准。
- 累计新增行数里，绘制 / 像素 / 图片解码约 8.4 万，文本 / 字体约 2.4 万。前者主要用于和 Chrome 逐像素一致。
- 外部轮子（2026-12-15 核实）：Blitz、Parley、Servo 都没有 ruby，竖排都只到盒级或草案阶段，Parley 的标点挤压是未合并的 PR。所以**不整体迁移到 Blitz 栈**，文本与东亚排版继续自研。rustybuzz 已归档，官方建议迁到 HarfRust。

## 3. 待裁定事项

每项给出建议值。Maintainer 裁定后由 G1 落到 [GOVERNANCE.md](../GOVERNANCE.md)、README、[conformance.md](conformance.md)。

| 编号 | 事项 | 建议 |
|---|---|---|
| D1 | 切换门槛 | 从「全矩阵、全 T0、L1/L2/L3 100%」改为[第 4 节](#4-验收标准)的按内容类型门槛 |
| D2 | 过渡期混合模式 | 允许按内容类型逐个切换；每类达标后删除该类的 WebView 实现。终态不变 |
| D3 | 与 Chrome 的像素对照（L2）和 WPT（L3） | 降为诊断，不挡合并、不挡切换；不再为逐像素一致移植 Skia / Blink 绘制代码 |
| D4 | 结构层容差 | 新增一层「结构一致 + 几何 ≤ 1 CSS px」作为切换判据。现有 1/64 px 的 L1 判据和 ratchet 原样保留，只升不降 |
| D5 | C ABI 的 `unsafe` 边界 | 新建 `crates/fl_ffi`，只在这个 crate 放开 `unsafe_code`，接口只收发字节缓冲和句柄；其余 crate 继续 `deny` |
| D6 | Dart 包放哪 | 放本仓库 `bindings/flutter/`，和 fl-display 版本一起演进；动态库加载沿用 Fushi 的 `packages/fushi_ffi_view` |
| D7 | 「绝大多数」的阈值 | 每类内容的真实语料里，100% 文档不崩溃、不丢正文；≥ 95% 文档通过结构层 |

## 4. 验收标准

### 三层判据

| 层 | 比什么 | 用途 |
|---|---|---|
| Q0 可渲染 | 不 panic、不超时、正文文本全部出现在布局结果里；不支持的 CSS 属性和 DOM API 计数上报 | 「绝大多数能渲染」的底线，要求 100% |
| Q1 结构一致 | 与 Chromium 相比：元素与文本节点一致、字素簇切分一致、分段数一致（即断行点、断栏点相同）、盒与字素矩形各分量相差 ≤ 1 CSS px | 「不低于 WebView」的自动判据，切换门槛看它 |
| Q2 精确一致 | 现有 L1：相差 ≤ 1/64 CSS px | ratchet，只升不降，不挡切换 |

Q1 不是放宽 Q2：两层并存，分别计数。修 Q1 失败时仍然按类修机制，不写特例。

### 每类内容的切换门槛

1. 该类真实语料上 Q0 为 100%，Q1 达到 D7 的阈值，未通过的文档逐个登记原因。
2. Fushi 里并排对比工具（C0-5）人工走查过：日文、中文各一组代表内容，横排、竖排各一遍。
3. 该类的交互功能清单（C0 产出）逐项在引擎路径上可用。
4. 性能不差于 WebView：首次出字时间、翻页 / 滚动帧时间，按 P1 的基准测。

达标后默认走引擎，保留一个发布周期的开关，随后删除该类的 WebView 实现。

### 真实语料

受版权保护的内容只在本机跑，仓库里只存清单和脱敏的通过数，做法沿用 [conformance/hosts/reader](../conformance/hosts/reader/README.md) 和 `dictionaries.toml` 的 `[[targets]]`。

| 内容类型 | 语料 |
|---|---|
| Yomitan 弹窗 | 维护者本机已登记的 26 本词典，每本抽样词条 |
| MDX | 至少 10 本带样式的 MDX，其中至少 5 本带脚本（含 jQuery） |
| 阅读器 | W3C EPUB 测试集 + 至少 20 本真实 EPUB（日文竖排、日文横排、中文、英文各若干） |
| Anki | AnkiWeb 下载量靠前的共享牌组模板至少 30 套，加 Fushi 内置模板 |
| 歌词 | Fushi 生成的歌词页样本，各语言 |

## 5. 目标结构

```
Fushi (Dart)                        fushi-layout (Rust)
┌──────────────────────┐            ┌─────────────────────────────────────┐
│ bindings/flutter     │  dart:ffi  │ fl_ffi   C ABI，字节进、字节出      │
│  FlView 组件         │ ─────────▶ │ fl_host  文档会话：加载、视口、帧、 │
│  帧绘制、手势、语义树 │ ◀───────── │          命中测试、选区、分页、事件 │
└──────────────────────┘   帧/事件  │ fl_engine 排版  fl_script 脚本      │
                                    └─────────────────────────────────────┘
```

- **`fl_host`（新 crate）**：有状态的文档会话。解析一次，视口或字号变化时重排，脚本改动 DOM 后重排。对外是粗粒度命令加快照，不逐元素跨边界。
- **`fl_ffi`（新 crate）**：`fl_host` 的 C ABI 包装，产出 `cdylib` / `staticlib`。
- **`bindings/flutter`（新 Dart 包）**：FFI 绑定、帧绘制、手势转发、无障碍语义树。
- 第一方交互逻辑（弹窗的 `popup.js`、阅读器的 `reader_engine/*.js`）**不在 `fl_script` 里跑**，改写成 Dart 调 `fl_host` 接口。`fl_script` 只跑第三方内容自带的脚本（MDX、Anki 模板）。

## 6. 工作包

字段说明：**依赖**写工作包编号；**可先做**表示不依赖第 3 节裁定；**代理**是建议的子代理类型（按任务难度定，见[第 8 节](#8-派发与并发规则)）。

### G 泳道：治理与度量

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| G1 | 按裁定结果改写目标、切换门槛、三层判据；`CONTRIBUTING.md` 和 `CLAUDE.md` 加第 7 节的规则；README 进度表改成按内容类型 | `GOVERNANCE.md`、`README.md`、`docs/conformance.md`、`CONTRIBUTING.md`、`CLAUDE.md`、`docs/architecture.md` | 第 3 节裁定 | 文档间无互相矛盾的门槛表述 | general |
| G2 | `fl-conformance diff` 增加结构层：同一次比对同时输出 Q1 与 Q2 结果；容差常量只在一处定义；`batch` 汇总两层通过数 | `crates/fl_conformance/src/` | 可先做 | 单测覆盖：断行点不同判 Q1 失败；0.5 px 偏移 Q1 过、Q2 不过 | general |
| G3 | Q0 检查：引擎输出「不支持特性」计数（未识别的 CSS 属性 / 取值 / at-rule、脚本调用了未实现的 DOM API），`fl-engine` 加 `--unsupported-out` | `crates/fl_engine/src/style.rs`、`stylesheet.rs`、`crates/fl_script/src/`、`main.rs` | 可先做 | 对一份含未知属性的页面输出计数 JSON；正文文本完整性检查有单测 | general |
| G4 | 真实语料流水线：每类内容一个本机脚本，输入本机语料目录，输出脱敏汇总（文档数、Q0 / Q1 / Q2 通过数、失败原因分布、不支持特性排行） | 新增 `conformance/hosts/corpus/`，复用 `hosts/reader`、`hosts/fushi` | G2、G3 | 对仓库内原创语料可在 CI 跑通；真实语料汇总不含正文 | general |
| G5 | 记分板：由脚本从 G4 汇总生成 README 进度表，不再手写 | 新增 `tools/scoreboard.mjs`，`README.md` | G4 | 重跑脚本后 README 无差异 | worker |
| G6 | CI 瘦身：`windows-painter`、Chrome 像素对照降为非必需；每次 PR 只跑受影响格子，全矩阵改为每日一次 | `.github/workflows/ci.yml`、`tools/preverify.mjs` | D3 | PR 必需检查时长下降并记录前后数字 | general |

### H 泳道：宿主接口

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| H0 | **上屏方式验证**。Flutter 的 Canvas 没有公开的「按字形编号绘制」接口，须先确认走哪条路：(a) 引擎 CPU 绘制整页或分块位图，Flutter 当图片贴；(b) 引擎出字形图集，Flutter 用 `drawAtlas`；(c) 字形转路径，Flutter `drawPath`。用仓库里现成的 `--frame-out` / `--png-out` 做三种原型，测 1080p × DPR 3 的首帧时间、滚动帧时间、内存、清晰度 | 新增 `bindings/flutter/spike/` | 可先做 | 一份带数字的结论，选定方案并写进 `docs/display.md` | architect |
| H1 | `fl_host` 会话接口设计（公共契约，先开 issue）。覆盖：加载文档与资源回调、设置视口 / 字号 / 主题 / 书写方向、取帧、内容尺寸、H2–H4 的查询、脚本事件、错误模型 | 新增 `docs/host-api.md`、issue | 可先做 | 接口表经 Maintainer 评审；C0 的功能清单每一项都能映射到接口 | architect |
| H2 | 命中测试与几何查询：点 → 元素路径 + 文本节点 + 字素偏移 + 所在链接 / 图片；范围 → 矩形列表；插入点位置。横排、竖排、ruby、跨栏都要对 | 新增 `crates/fl_host/src/hit_test.rs`，读 `fl_engine/src/fragments.rs` | H1 | 用参考端 `caretPositionFromPoint` / `Range.getClientRects` 做对照用例，日文竖排 ruby 用例通过 | architect |
| H3 | 文本模型：整篇纯文本 + 文本偏移与 DOM 位置的双向映射；取某点所在的句子、段落；ruby 的基文与注音分开。供查词、朗读同步、搜索 | `crates/fl_host/src/text_model.rs` | H1 | 单测：含 ruby、`<br>`、隐藏元素的页面，偏移往返一致 | general |
| H4 | 宿主叠加绘制：选区、搜索命中、朗读高亮、制卡高亮。宿主给范围和样式，帧里多出对应图元，不改 DOM | `crates/fl_host/src/overlay.rs`、`fl_engine/src/frame.rs` | H2 | 帧里高亮矩形与 H2 的范围矩形一致 | general |
| H5 | `fl_ffi`：C ABI、句柄生命周期、错误码、`panic` 不跨边界、ABI 版本握手；头文件自动生成 | 新增 `crates/fl_ffi/` | H1、D5 | Windows / Linux / Android 能构建；C 测试程序跑通加载、取帧、释放 | architect |
| H6 | Flutter 包：FFI 绑定、按 H0 选定方式上屏、滚动、缩放、手势转命中测试。可以先对着仓库里的帧 JSON 开发，不等 H5 | 新增 `bindings/flutter/` | H0（H5 完成后接真库） | 示例应用显示仓库冒烟语料；golden 测试入库 | general |
| H7 | 资源供给：字体、图片、样式表、脚本、音频改由宿主回调提供（EPUB 包内文件、MDD、Anki 媒体库），保留现有 `resource_root` 作为命令行路径 | `crates/fl_engine/src/local_resource.rs`、`images.rs`、`fonts.rs`、`fl_host` | H1 | 同一页面经回调与经文件系统渲染结果逐字节相同 | architect |
| H8 | 设备字体：系统字体枚举与回退链（Android / iOS / Windows / macOS / Linux）、用户自选字体、缺字回退。对照只用锁定字体，这块现在是空白 | `crates/fl_engine/src/font_match.rs`、`fonts.rs`，平台代码在 `bindings/flutter` | H1 | 每个平台：未指定字体的日文、中文、阿拉伯文页面无豆腐块 | architect |
| H9 | 增量：视口 / 字号变化只重排不重新解析；脚本改 DOM 后局部重排；分块取帧，长文档不一次出全帧 | `crates/fl_host/`、`fl_engine/src/pipeline.rs` | H1、P1 | P1 基准上，改字号后的重排时间达到预算 | architect |
| H10 | 实时时钟：现在脚本定时器和 CSS 动画只取静止终态。宿主模式下按真实时间推进，逐帧输出过渡与动画的中间状态 | `crates/fl_script/src/`、`fl_engine/src/animation/` | H1 | 示例页的 `transition` 和 `setTimeout` 在示例应用里按时间播放 | architect |
| H11 | 移动端构建：Android（各 ABI）、iOS 静态库并入 Fushi 的 `fushi_ios_umbrella`；QuickJS 的 C 代码在各目标编译通过；包体积统计 | `crates/fl_ffi/`、CI，Fushi 的 `native/` | H5 | 两个平台示例应用显示冒烟语料，记录库体积 | general |
| H12 | 无障碍：从布局结果生成语义树（文本、链接、标题、图片替代文本），接 Flutter `Semantics` | `fl_host`、`bindings/flutter` | H2、H6 | TalkBack / VoiceOver 能逐段朗读示例页 | general |

### P 泳道：性能

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| P1 | 基准与预算：词条首帧、一章小说排版、改字号重排、翻页、脚本会话启动。同时在 Fushi 里测同样内容在 WebView 下的数字，作为预算 | 新增 `crates/fl_engine/benches/`、`docs/performance.md` | 可先做 | 基准可一条命令复跑；预算表入库 | general |
| P2 | 按 P1 的结果做热点优化（字体加载与整形缓存、样式匹配、脚本垫片启动） | 视热点定 | P1 | 每项优化附前后数字 | architect |

### T 泳道：文本与排版质量

先做 T0，再做 T1，这两项都要独占排版代码。其余互不依赖，可全部并行。每个格子是一个独立任务，剩余格子清单见 README 的认领表。

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| T0 | 拆分 `layout.rs`（14 637 行）：按行内、块、竖排、绘制记录等拆成模块，纯移动不改行为。这是并发的前提，否则所有排版任务都撞同一个文件。趁现在没有进行中的 PR 先做 | `crates/fl_engine/src/layout.rs` | 可先做，**期间冻结其它排版 PR** | 确定性转储逐字节不变；单文件不超过约 2 000 行 | architect |
| T1 | rustybuzz → HarfRust（rustybuzz 已归档）。rustybuzz 的类型出现在 `fl_engine` 的约 20 个文件里（含 `layout.rs`、`text.rs`、`fonts.rs`、`ruby.rs`、两个绘制端），先收拢到一个整形适配模块再换实现 | `Cargo.toml`、`crates/fl_engine/src/` 中引用 rustybuzz 的文件、`third_party/dependency_audit.json` | T0；**期间冻结其它排版 PR** | L1 通过数不降；差异逐条说明 | architect |
| T2 | 日文剩余 10 格：`horizontal`、`vertical`、`vertical-ruby`、`punctuation-trim`、`text-wrap-balance`、`orthogonal-max-inline-size`、`line-edge-trim`、`text-autospace`、`text-align-justify`、`opentype-features` | 拆分后的行内 / 竖排模块 | T1 | 每格 Q2 全过，ratchet 上调 | 每格一个 architect |
| T3 | 简中、繁中各 3 格：`line-edge-trim`、`text-autospace`、`text-align-justify`。与 T2 同机制，T2 对应格子修好后复核 | 同上 | T2 对应格 | 同上 | general |
| T4 | 拉丁 4 格（`line-break`、`hyphens`、`text-wrap-balance`、`font-matching`）、西里尔 `hyphens` | 行内模块、`hyphenation.rs`、`font_match.rs` | T1 | 同上 | general |
| T5 | [#59](https://github.com/hajisensai/fushi-layout/issues/59) CJK 断行第二轮 | 行内模块 | T1 | issue 列出的三类用例通过 | architect |
| T6 | 按 W3C jlreq、clreq 的规则表补特性用例（禁则字符类、标点挤压组合、行首行尾处理），先补用例再看通过数 | `conformance/corpus/features/{japanese,han-*}/` | 可先做 | 新用例入库并登记格子 | general |
| T7 | 18 种扩展文字（文字分级里的第二级）剩余 9 格（高棉、老挝、缅、藏、蒙古、Emoji） | 视格子定 | 中日文达标之后 | 同 T2 | general |

### X 泳道：CSS 长尾

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| X1 | 用量统计：扫描第 4 节的真实语料，统计 CSS 属性、取值、选择器、at-rule 的出现频次，与 G3 的不支持计数合并成缺口清单（按影响文档数排序） | 新增 `tools/css_usage.mjs`，产出 `docs/css-gaps.md` | G3 | 清单入库，每条标注影响的内容类型 | general |
| X2 | 按 X1 清单从上往下补。每个属性族一个任务，互相独立 | `crates/fl_engine/src/style.rs` 及对应布局模块 | X1 | 每个任务：加特性用例，Q1 通过，相关语料的 Q1 通过数上升 | 视难度 |
| X3 | 降级策略：不支持的特性一律忽略并计数，不让整篇失败；开发模式下在 Fushi 里显示计数 | `fl_engine`、`fl_host` | G3 | 含未知属性、未知元素的页面仍出正文 | general |

不引入 Stylo：现有级联已覆盖词典格子，替换成本大于收益。缺的属性按 X2 补，解析规则照 Stylo 或 Blink 的属性定义抄。

### S 泳道：脚本与 DOM

| 编号 | 做什么 | 文件 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|---|
| S1 | 用量统计：静态扫描真实 MDX 脚本与 Anki 模板，加运行时记录未实现调用，得到 DOM / Web API 缺口清单。重点确认 MathJax、`<canvas>`、`localStorage`、`<audio>` 的出现比例 | 新增 `tools/dom_usage.mjs`，产出 `docs/dom-gaps.md` | G3 | 清单入库，按影响文档数排序 | general |
| S2 | 按 S1 清单补 DOM / Web API | `crates/fl_script/src/dom_shim.js`、`web_shim.js`、`dom.rs` | S1 | 每项附用例；相关语料 Q0 的未实现调用数下降 | 视难度 |
| S3 | 脚本与宿主的事件通路：点击、输入、滚动事件进脚本；`sound://`、`entry://`、Anki 的 `pycmd` 等回调出到宿主 | `fl_script`、`fl_host` | H1 | 示例应用里点击 MDX 词条的展开按钮生效，点击发音触发宿主回调 | architect |
| S4 | 不可信内容的沙箱复核：Anki 模板和导入词典的脚本默认无网络、无文件访问，时间 / 内存 / 栈上限在宿主模式下生效；写成威胁模型文档 | `fl_script`、新增 `docs/script-sandbox.md` | S3 | 恶意脚本用例（死循环、内存炸弹、深递归）在示例应用里被中止且不崩溃 | reviewer |
| S5 | 若 S1 显示 MathJax / canvas 占比高：单独立项评估（MathJax 走预渲染为 SVG，还是补齐它依赖的 DOM） | — | S1 | 一份评估结论 | architect |

### C 泳道：内容类型切换

C0 是只读盘点，五项可同时派出。之后每类内容一条线，线内顺序执行，线与线之间并行。Fushi 侧的改动在 Fushi 仓库提交。

| 编号 | 做什么 | 依赖 | 完成判据 | 代理 |
|---|---|---|---|---|
| C0-1 | 盘点弹窗：`assets/popup/*.js` 的功能与 46 个 handler，列成「功能 → 需要的 `fl_host` 接口 / 纯 Dart 逻辑」对照表 | 可先做 | 表入库 `docs/host-inventory/popup.md` | scout |
| C0-2 | 盘点阅读器：`assets/reader_engine/*.js`、`src/reader/reader_js_event.dart`、`reader_*_scripts.dart`，同样列表。重点：分页、无缝换章、选区、长按拖选、ruby 吸附、逐词步进、定位恢复 | 可先做 | `docs/host-inventory/reader.md` | scout |
| C0-3 | 盘点 SRS 卡面：16 个 handler、卡面外壳、媒体与输入答案 | 可先做 | `docs/host-inventory/srs.md` | scout |
| C0-4 | 盘点漫画叠加层与歌词页 | 可先做 | `docs/host-inventory/manga-lyrics.md` | scout |
| C0-5 | Fushi 开发设置里加并排对比页：同一内容左边 WebView、右边引擎，可切横竖排、字号、主题 | H6 | 能加载任意词条和 EPUB 章节 | general |
| C1 | **Yomitan 弹窗**。Dart 重写弹窗外壳（词条列表、折叠、制卡按钮、音频按钮），词条正文交给引擎；开关控制 | C0-1、H2、H3、H5、H6、H7、H8 | 第 4 节门槛 | architect |
| C2 | **歌词**。`lyrics_mode_html.dart` 的输出交给引擎，逐行高亮用 H4 | C0-4、H4、H6 | 同上 | general |
| C3a | **阅读器，连续滚动模式**，横排与竖排 | C0-2、H2–H4、H7–H9 | 同上 | architect |
| C3b | **阅读器，分页模式**：用引擎原生分页替换 CSS 多栏 + JS；对开页；无缝换章；阅读位置的保存与恢复（与现有存档格式兼容） | C3a、[pagination.md](pagination.md) 的入口评审 | 同上，另加旧存档位置能正确恢复 | architect |
| C3c | 阅读器删除 WebView 实现 | C3b 达标后一个发布周期 | `reader_engine/*.js` 不再打包 | worker |
| C4 | **带脚本的 MDX**：弹窗里启用 `fl_script` | C1、S2–S4、H10 | 第 4 节门槛；语料里带脚本的 5 本逐本走查 | architect |
| C5 | **Anki 卡面**：模板渲染、翻面、输入答案、媒体、卡面内链接 | C0-3、C4、S2–S5 | 第 4 节门槛 | architect |
| C6 | **漫画叠加层**：图片由 Flutter 直接显示，引擎只排 OCR 气泡文本 | C0-4、H2、H6 | 同上 | general |
| C7 | 小工具页：样式预览、字段预览、视频模板、有声书剪辑渲染 | C1、C5 | 各页切换完成 | general |
| C8 | 其余语言走查：按 Fushi 界面语言逐个用并排对比页验收 | T7、C1–C3 | 目标 2 达成 | general |

### 冻结清单

下列方向停止投入，代码保留，只修会导致肉眼可见错误或崩溃的问题。若 H0 选定方案 (a) 或 (b)，CPU 绘制端会成为真正上屏的绘制端，届时按「画面正确」维护，仍不追与 Chrome 逐像素一致。

- 与 Chrome 的逐像素一致：`fl_aaa`、`fl_blur`、`skia_painter.rs`、`windows-skia` 后端、`glibc_mathf`、QuickJS 确定性数学补丁的继续扩展。相关 issue [#87](https://github.com/hajisensai/fushi-layout/issues/87)、[#139](https://github.com/hajisensai/fushi-layout/issues/139)–[#141](https://github.com/hajisensai/fushi-layout/issues/141) 中，只有 #139（每条图元分配整张画布）因为影响性能而保留。
- 手工移植图片解码器：新格式直接用 `png`、`image-webp`、`zune-jpeg` 等现成 crate。
- 表单控件原生外观、CSS Color 4/5 的精确色彩运算、3D 变换、`backdrop-filter` 等的继续细化，除非 X1 清单显示真实内容在用。
- `tools/script-engine-bench` 按 [#70](https://github.com/hajisensai/fushi-layout/issues/70) 删除。

## 7. 省 token 的工作规则

这些规则由 G1 写进 `CONTRIBUTING.md` 和 `CLAUDE.md`。

1. **先读上游实现再写。** 每个特性动手前先找到上游对应代码，照它的结构移植，再跑对照确认。不允许靠「跑对照 → 猜 → 改 → 再跑」摸索算法。PR 描述写明参考的上游文件与版本。
2. **上游来源与许可。**

   | 领域 | 首选参考 | 许可 |
   |---|---|---|
   | 行内排版、断行、ruby、标点挤压 | Chromium `third_party/blink/renderer/core/layout/inline/`、`platform/fonts/shaping/` | BSD，可移植，保留声明 |
   | 表格、弹性、网格、浮动、分栏 | Blink `core/layout/{table,flex,grid}/`；Servo `components/layout`；Taffy | BSD / MPL-2.0 / MIT，可移植 |
   | CSS 属性解析与计算值 | Stylo、Blink `core/css/` | MPL-2.0 / BSD，可移植 |
   | 整形 | HarfRust | MIT，直接依赖 |
   | DOM 子集范围 | Blitz 生态里基于 QuickJS 的项目（kiln、blitsen）、`blitz-vibey-script` | MIT / Apache，可参考 |
   | 日文、中文排版规则 | W3C jlreq、clreq | 规范文档，用作规则和用例来源 |
   | EPUB 默认样式与常见写法 | Readium CSS、foliate-js | BSD / MIT |
   | 分页排版行为 | Vivliostyle、KOReader | AGPL / GPL，**只看行为，不抄代码** |

   移植的代码按现有做法登记到 `THIRD_PARTY_NOTICES` 第 4 节。
3. **能用现成 crate 就不手写。** 新依赖要过 `third_party/dependency_audit.json` 的审查。
4. **迭代时只跑受影响的格子**，全矩阵留给每日任务。
5. **止损。** 一个工作包连续三轮没有让通过数上升，就停下来写清现象、已排除的原因、怀疑的上游差异，交回给认领人或改派 `reviewer` 定根因，不继续试。
6. **每个 PR 说明它推进了哪个工作包、哪类内容的门槛。** 说不出来的工作不做。

## 8. 派发与并发规则

### 波次

同一波内的工作包可以全部同时进行。

| 波次 | 工作包 | 进入条件 |
|---|---|---|
| 0 | G2、G3、H0、H1、P1、T0、T6、C0-1、C0-2、C0-3、C0-4 | 立即。G1 起草 PR 等裁定 |
| 1 | G4、G6、H2、H3、H5、H6、H7、H8、X1、S1、T1，随后 T2、T4、T5 | G2 / G3 / H0 / H1 / T0 各自完成后对应解锁；T2、T4、T5 等 T1 合入 |
| 2 | G5、H4、H9、H10、H11、X2（多个）、X3、S2（多个）、S3、T3、P2、C0-5 | 波次 1 对应项完成 |
| 3 | C1、C2、C3a、S4、S5、H12 | H 泳道主干完成 |
| 4 | C3b、C4、C6 | C1、C3a 达标 |
| 5 | C5、C7、C3c、T7、C8 | C4 达标 |

波次 0 有 11 个包同时可做，波次 1 有 14 个（其中排版的 4 个先串后并），波次 2 的 X2、S2 按缺口清单可以再拆出十几个并行任务。

### 文件归属

并发的上限由「谁在改哪个文件」决定，两个写代码的任务不同时改同一个文件。

- T0 进行期间，`crates/fl_engine/src/layout.rs` 及其拆出的模块只归 T0；随后 T1 独占所有引用整形库的文件。
- T1 之后，T2 / T4 / T5 的每个格子任务在自己的 worktree 里做，动到同一模块的格子串行。
- `crates/fl_host/` 的各子模块（`hit_test.rs`、`text_model.rs`、`overlay.rs`）分属 H2、H3、H4，公共类型由 H1 先定好。
- `crates/fl_script/src/dom_shim.js` 是 S2 的热点文件，S2 的子任务按 API 族拆到不同文件后再并行；拆文件本身是 S2 的第一个子任务。
- `conformance/ratchet.json` 每个 PR 都会改，合并时以 `ratchet bump` 重新生成，不手工解冲突。

### 代理类型

沿用按任务内容分流的规则：

- `scout`：C0 的只读盘点。
- `general`：照现有模式扩展、工具脚本、文档、单模块功能。
- `architect`：公共契约（H1、H5）、跨模块与带状态的功能（H2、H7–H10、C1、C3、C4、C5）、排版机制修复（T2、T5）、大重构（T0）。
- `reviewer`：对照红了之后分真红伪红、止损后的根因定位、S4 的沙箱复核。
- `worker`：方案和文件清单已定的机械改动（G5、C3c）。

### 任务书模板

派发时把下面这段连同工作包表格的那一行交给执行者：

```
工作包：<编号与标题>，见 docs/roadmap.md 第 6 节。
目标：<表格「做什么」一栏>
只改这些文件：<表格「文件」一栏>；需要改别的文件先停下来报告。
上游参考：<第 7 节对应来源，写到目录或文件>。先读上游实现，再写代码。
完成判据：<表格「完成判据」一栏>
规则：遵守 CLAUDE.md 与 CONTRIBUTING.md；每完成一块就 WIP 提交；只跑受影响的格子；
连续三轮通过数不上升就停下写报告（现象、已排除的原因、怀疑点）。
回报：改了哪些文件、判据是否达到（附命令与输出）、遗留问题。
```

## 9. 风险

| 风险 | 影响 | 应对 |
|---|---|---|
| Flutter 没有按字形编号绘制的公开接口 | 「显示列表交给 Impeller 画」的原设想可能走不通 | H0 最先做，三种方案实测后定 |
| 第一方交互逻辑的重写量大（弹窗 46 个 handler、阅读器约 100 处脚本） | C1、C3 的工期主要在 Fushi 侧，不在引擎 | C0 先盘点，拆成「需要引擎接口」和「纯 Dart」两类，后者不等引擎 |
| Anki 模板依赖 MathJax、canvas 等重型能力 | C5 范围膨胀 | S1 先量化，S5 单独评估，必要时把这部分模板排在最后一批 |
| 设备字体回退与锁定字体的结果不同 | 对照全绿但真机上难看 | H8 单列，C0-5 的并排对比在真机上走查 |
| 阅读位置存档与新分页不兼容 | 用户升级后丢进度 | C3b 的完成判据包含旧存档恢复 |
| `layout.rs` 拆分、整形库替换与进行中的工作冲突 | 大量合并冲突 | T0、T1 依次独占进行，期间不合其它排版 PR |
| 结构层 1 px 容差掩盖累积误差 | 长文档尾部位置漂移 | Q2 的 ratchet 继续只升不降；Q1 同时要求断行点、断栏点完全一致 |
| 真实语料不能入库 | 贡献者之间结果不可比 | 语料清单与脱敏汇总入库，仓库内保留原创的最小复现 |
