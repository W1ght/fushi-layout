# WPT 双端对照证据

[collect_evidence.mjs](collect_evidence.mjs) 供复核矩阵中的 reftest 差异。只读取
[官方清单](wpt.toml) 和 [矩阵](../../matrix.toml)，不更新基线、参考答案或裁定。
每次运行从头提取 Chrome 画面、渲染引擎画面。清单中已有的 `reference_known_failure`
仍参与原始计数。

## 运行

在仓库根目录执行，使用 Node 24、已编译的两个 release 程序和已校验的锁定字体。
将 `<chrome>` 换为 Chrome for Testing 或 chrome-headless-shell 的可执行文件路径。
`--case` 可重复，值为清单中的完整 `id`，目前只接受 `match` 类型的页面对。

```sh
node conformance/fonts/fetch_fonts.mjs
cargo build --release -p fl_engine -p fl_conformance
node --test conformance/corpus/wpt/collect_evidence.test.mjs
node conformance/corpus/wpt/collect_evidence.mjs --chrome <chrome> --case wpt/css-writing-modes/available-size-001 --case wpt/css-fonts/font-face-unicode-range-2 --out target/wpt-evidence
```

工具从 `CARGO_TARGET_DIR/release` 读取本地程序，未指定时用仓库的 `target/release`。
首次运行会创建输出目录。复跑请指定新目录，防止引用旧结果或覆盖旧证据。
若浏览器旁存在 `hyphen-data`，引擎会读取同一目录。

## 证据的组成

每个组合由 `fl-conformance matrix --json` 展开，覆盖全部核心和两两组合。
两端共用七维参数，另用 `formatVariantId` 交叉检查编号。Chrome 侧以并发 1
调用 [参考提取器](../../reference/extract.mjs)，保留外网和字体守卫。

| 检查 | 输入 | 工具 |
|---|---|---|
| 测试页 L1 | Chrome 测试页与引擎测试页布局树 | `fl-conformance diff` |
| 参考页 L1 | Chrome 参考页与引擎参考页布局树 | `fl-conformance diff` |
| Chrome 自比 | Chrome 测试页与 Chrome 参考页原始截图 | `fl-conformance pixel-diff --exact` |
| 引擎 L3 | 引擎测试页与引擎参考页自绘画面 | `fl-conformance pixel-diff --exact` |

仅在同一个渲染端内比较像素。单页 L1 通过不能代替 L2，双端都出现差异也无法证明两端偏差原因相同。
Windows 的字体后端与 Linux CI 不同，跨平台裁定仍需按 [对照标准](../../../docs/conformance.md) 复核。

## 读报告

- `report.md` 按用例与 CSS 视口汇总。每行的总数包含该视口对应的全部 DPR、字号、行高、书写方向、主题和缩放组合。差异范围为有差异组合的最小和最大失败物理像素数，不计通过组合。
- `report.json` 的 `summary` 保留仅一端失败的组合编号。`rows` 逐组合记录两页各自的 L1 不一致数、清单登记状态以及两端的失败像素数和外接矩形。矩形以设备像素计，左上角为零，右边界和下边界不包含在内。像素相等时矩形为 `null`。
- `chrome/wpt/<页面路径去掉 .html>/<组合>.{json,png}` 和 `engine/wpt/…` 为两端原始布局树和截图。该页面的完整 L1 差异在引擎输出旁的 `.l1.json`。
- `pairs/<测试页路径去掉 .html>/<组合>.{chrome,engine}.{json,png}` 为每端的精确像素报告和差异图。矩形从官方差异图中的失败标记统计，计数必须与 CLI 报告一致。原始像素判据仍由 Rust 工具决定。
- `inputs.json` 记录平台、版本、矩阵和程序、语料及清单的 SHA-256。输出目录中的两个本地程序快照用于避免并行构建期间切换二进制。发布报告时无需分发这些程序。

退出码 0 表示全部检查一致，1 表示采集完整且存在差异，2 表示工具或前置条件错误。
仅当 `report.json` 标明 `complete: true` 并且退出码为 0 或 1 时，才使用本轮报告。
工具不推断规范优先级，也不把双端共同失败改计为通过。

## 逐页像素证据

可以用 `--painter windows-skia` 选择已启用对应特性的 Windows 原生二进制。默认使用 `tiny-skia`。除了每端自比，工具还会执行同一页面跨端的逐像素全等检查，结果保存在 `*.same-page.json`。每对 WPT 用例分别计入测试页和参考页。报告中的 `exactCount/pageCount` 只衡量同页相等，不使用 L2 抗锯齿掩码，也不抵消 L3 失败。
