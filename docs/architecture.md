# 架构（草案）

当前实现由四个 crate 组成。fl_engine 负责解析与排版，fl_tree 定义对照格式，fl_conformance 负责矩阵、差异与覆盖，fl_script 在单独的 QuickJS 运行时处理离线词典脚本。接口接入和验证范围见 [引擎说明](../crates/fl_engine/README.md)。

## 边界

- **输入**：HTML 字符串 + CSS + 字体集 + 视口参数，以及词典条目自带的脚本（见下「脚本」）。
- **输出**：[版本化显示列表](display.md)（字形 run、矩形、边框、图片引用）+ L1 布局树（`fl-tree/2`，供对照）。
- **宿主目标**：Flutter（Impeller）按显示列表绘制。引擎不依赖 GPU 或窗口系统。命令行自测使用 CPU 绘制，Flutter 接入和像素验证尚未完成。
- 计划中的 Fushi 接口遵守 Fushi「Rust 胖核心、Flutter 薄 UI」规则：C ABI + `dart:ffi`，粗粒度命令（加载文档、设视口、分页、命中测试、取选区）+ 快照，不逐元素跨边界。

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

## 脚本与资源

[fl_script](../crates/fl_script/README.md) 运行词典 DOM 子集，选型和基准数据见[脚本引擎](script-engine.md)。命令行对照仅对仓库离线词典开放脚本回放。外链脚本由内存资源表提供，查词和音频动作只记录。宿主对照走独立的真实页面快照路径。

## 数据流

HTML 由 html5ever 构建 DOM。作者样式、UA 样式和矩阵基准层共同决定计算值。ICU4X、unicode-bidi 和 rustybuzz 负责切分、双向处理和整形。布局阶段保存元素、字素片段和按节点索引的绘制记录，定位结束后按树序建立绘制帧。布局的产物是引擎自己的片段树（`fragments.rs`：元素 border box、跨行 / 跨栏元素的逐段矩形、字素簇矩形），绘制帧与对照转储都从它导出；对照导出由 export.rs 单独处理，是唯一依赖 `fl_tree` 的模块（见 [display.md](display.md#与对照格式解耦issue-58)），伪元素参与布局而不改变原始文档中的路径。CLI 可同时输出几何、绘制命令和 PNG。
