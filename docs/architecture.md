# 架构（草案）

> 引擎本体尚未开工。本文是方向，具体 crate 划分由第一批 PR 在 issue 里讨论确定。

## 边界

- **输入**：HTML 字符串 + CSS + 字体集 + 视口参数，以及词典条目自带的脚本（见下「脚本」）。
- **输出**：显示列表（字形 run、矩形、边框、图片引用）+ L1 布局树（`fl-tree/1`，供对照）。
- **绘制在 Fushi 侧**：Flutter（Impeller）按显示列表绘制。引擎不依赖任何 GPU / 窗口系统。
- 与 Fushi 的接口遵守 Fushi「Rust 胖核心、Flutter 薄 UI」规则：C ABI + `dart:ffi`，粗粒度命令（加载文档、设视口、分页、命中测试、取选区）+ 快照，不逐元素跨边界。

## 流水线

```
HTML 解析 → 样式（级联 / 计算值）→ 盒树 → 布局（块 / 行内 / 弹性 / 表格子集）
                                          ↘ 文本：切分（ICU4X：字素 / 词 / 断行 / bidi）
                                                  → 整形（HarfBuzz 系）→ 断行 → 行内排版
→ 显示列表 + L1 布局树
```

## 文本是成败关键

- 切分与 bidi 用 ICU4X；泰 / 老挝 / 高棉 / 缅甸断词必须用与参考端同一套 **ICU 词典数据**，不用 LSTM 模型，否则断行点必然对不上。
- 整形用 HarfBuzz 系实现，并与参考端 Chromium 内置的 HarfBuzz 行为对齐。
- 竖排：`writing-mode`、`text-orientation`、纵中横、标点按地区的位置（日 / 简体 / 港台不同）。
- ruby：只渲染来源自带的 `<ruby>`，**不做任何自动注音**（Fushi 功能黑名单）。

## 脚本（词典条目）

MDX 词典条目常自带脚本（常见 jQuery），因此引擎内嵌 JS 引擎（QuickJS，经 `rquickjs`；2026-12-11 在 #18 按实测裁定，见 [script-engine.md](script-engine.md)）并实现词典用 DOM 子集，验收标准是跑通 jQuery 与抽样词典脚本。详见 [dictionaries.md](dictionaries.md#脚本)。脚本只能改 DOM / 样式，不能联网；`entry://`、`sound://` 等交给宿主。

## 样式层

本机词典样式表抽样显示 `var()`、伪元素、`:nth-child`、`:hover`、flex、定位、transform 都是高频（[dictionaries.md](dictionaries.md#抽样词典-css-实际用到什么)），自研 CSS 子集撑不住，样式层倾向直接采用 Stylo。

## 候选依赖（待评估，需实测再定）

- 样式：Stylo（Servo 的 CSS 引擎，MPL-2.0；GPL-3.0 可兼容引入）；
- 脚本：QuickJS（rquickjs，已选定，见 [script-engine.md](script-engine.md)；Boa 仅留作基准对照）；
- 布局：Taffy（弹性 / 网格）+ 自研块 / 行内 / 竖排；
- 文本：ICU4X、HarfBuzz 的 Rust 实现、Parley 的部分组件。

每个候选进来前先用对照框架跑冒烟语料，证明它在 T0 文字上能达到或可以修到 L1 100%。
