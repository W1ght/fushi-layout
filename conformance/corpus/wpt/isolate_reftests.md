# WPT 隔离复核

[isolate_reftests.mjs](isolate_reftests.mjs) 用于检查矩阵注入的主题和行高对 WPT 自测的影响。
它只将主题固定为 `light`、行高固定为 `normal`，保留每个原始组合的视口、DPR、基准字号、书写方向与 UI 缩放。
每个组合都独立渲染全部 WPT 页面，在同一绘制端内对测试页和参考页执行
`fl-conformance pixel-diff --exact`。不调用 Chrome，不读取或更新官方参考画面。

**隔离成绩单列。** 原始 L3 仍以 [七维矩阵](../../matrix.toml) 的全部参数执行，
不因隔离复核通过而改记结果。复核也不替代 L1、L2、宿主验收或规范裁定。
同时固定两个维度只能观察它们的联合影响，无法仅靠这轮结果区分单个变量的贡献。

## 运行

在仓库根目录用 Node 24 运行。下面的 Windows PowerShell 示例用同一份支持原生 Skia 的程序
分别跑两轮。输出路径必须全新，复跑时换目录名。

```powershell
node conformance/fonts/fetch_fonts.mjs
cargo build --locked --release -p fl_engine -p fl_conformance --features fl_engine/windows-skia
node --test conformance/corpus/wpt/isolate_reftests.test.mjs
$bin = "target/release"
$engine = (Get-FileHash "$bin/fl-engine.exe" -Algorithm SHA256).Hash
$differ = (Get-FileHash "$bin/fl-conformance.exe" -Algorithm SHA256).Hash
foreach ($painter in "windows-skia", "tiny-skia") {
    node conformance/corpus/wpt/isolate_reftests.mjs --painter $painter --bin-dir $bin --engine-sha256 $engine --differ-sha256 $differ --jobs 3 --out "target/wpt-isolated/$painter"
    if ($LASTEXITCODE -ne 0) { throw "$painter 隔离复核存在差异或工具错误，退出码 $LASTEXITCODE" }
}
```

- 如原始对照使用了 Chromium 断字词典，传 `--hyphen-data <同一 hyphen-data 目录>`，两轮使用同一路径。
- `--bin-dir` 默认使用 `CARGO_TARGET_DIR/release`，未设置时为仓库的 `target/release`。
  两项预期哈希可省略。程序仍会计算源文件哈希，复制后和整轮结束时分别复核快照。
  跨轮比较建议明确传入预期哈希。工具不会自动重编译或切换绘制端。
- 字形度量后端：`--glyph-metrics directwrite|freetype`，未给时取 `FL_GLYPH_METRICS`，都没有时用引擎默认的 `freetype`。
  本工具只在引擎内部比较测试页与参考页，不和参考端比，所以不需要推断参考端平台；测试页与参考页总是用同一个后端渲染。
  实际使用的后端及其来源写进 `inputs.json` 与 `report.json`，不同后端的成绩不能混在一起比较。
- `--jobs` 控制同时执行的矩阵组合数，默认 1。非 Windows 平台仅能运行 `tiny-skia`。
- 读取 `matrix --json` 的全部组合和 [WPT 清单](wpt.toml) 的全部页面对。
  旧清单缺失 `match_type` 时沿用 `match`。不支持的关系、重复用例编号、缺失来源或非法路径都会报错。
  不提供按用例跳过的参数，不应用 `reference_known_failure` 豁免。

## 结果与复查

- `inputs.json` 记录绘制端、程序与清单哈希、页面路径和哈希、原始与实际矩阵参数。
  `cases` 中的 `test` 与 `reference` 是 `pages` 数组从 0 开始的索引。
- `frames/<原始编号>/p<页面索引>/<实际编号>.json` 和同名 PNG 对应单页布局和画面。
  原始编号只用于分组，文件名和转储 `meta.variant` 都是实际执行的参数编号。
  共享页在同一组合只渲染一次，各用例仍逐对比对。
- `report.json` 中 `groups` 逐组合保留帧 SHA-256、逐用例状态和失败像素数。
  `summary.scheduled` 按原始组合计数，`summary.unique` 按实际执行参数去重。
  每个分母分别为对应组合数乘以清单中的页面对数。重复配置也会实际执行，
  若帧哈希或比对结果不一致，整轮按工具错误处理。
- `report.md` 只列本次隔离汇总与失败明细。报告为 `diagnosticOnly: true`，
  没有 ratchet 或切换资格字段。

退出码 0 表示全部通过，1 表示完整执行且存在像素差异，2 表示程序、参数、文件、哈希、
批处理响应或完整性检查失败。仅使用退出码为 0 或 1 且 `report.json` 中 `complete: true` 的结果。
