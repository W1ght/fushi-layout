# 路线图第一批验证记录

2026-12-16，Windows x64，Rust 1.97.1，Chrome for Testing 158.0.8127.88，DirectWrite 度量、tiny-skia 绘制，三组核心矩阵。使用引擎修改前的 `b97f50e` 与修改后的 `419c5d3`，两端都使用 `1326f8b` 的同一批锁定字体语料。复用相同参考文件、断字词典和脚本步骤，按层级、类别、用例和组合逐一配对。旧版保留原来的引擎实现，测试输入包含八处锁定字体补充。不要与 README 中 Linux 的旧版数字相减。

| 层级 | 旧引擎 | 新引擎 | 新增通过 | 新增失败 |
|---|---:|---:|---:|---:|
| L1 | 1,614 / 1,728 | 1,635 / 1,728 | 21 | 0 |
| L2 CPU | 94 / 1,728 | 94 / 1,728 | 0 | 0 |
| L3 | 96 / 99 | 96 / 99 | 0 | 0 |

3,555 项已执行完毕，1,730 项不一致，完整对照退出码 1。主语料 753 次中 681 次严格通过、693 次满足 Q1 几何候选条件。其余 L1 项含 84 次交互和 891 次引擎回归。没有完整的独立断行断栏证据，不能把 693 当作 Q1 通过数。CPU 绘制不计入最终 Flutter 验收。

## 提升和缺口

- 日文、简中、繁中的 `text-autospace` 各 3/6 → 6/6，`text-align-justify` 各 4/6 → 6/6。日文 `orthogonal-max-inline-size` 0/3 → 3/3、`vertical-ruby` 9/12 → 12/12、`vertical` 18/27 → 21/27。同一用例可覆盖多个格子，不累加格子通过数。
- 和仓库原有 ratchet 相比仍有 8 个格子未达标。MDX 的 block-inline、box-decoration、custom-properties、media-queries、scripts 共同受 `media-queries-match-media.html` 影响。Windows 参考能悬停，现行引擎对齐无输入设备的 Linux 参考。Emoji 的 font-fallback、variation-selectors 和 zwj-sequences 仍有几何差异。旧引擎相同输入下也有这些失败。未下调基线。
- L3 剩余为 `css-writing-modes/available-size-001` 两个组合和 `css-text-decor/text-emphasis-position-property-001` 一个组合。
- 在 Chrome 159 的另一次横竖排检查中，跨行内元素的侧转拉丁字母字距与未切分文本不同。CSS Text 3 [§7.3](https://www.w3.org/TR/css-text-3/#boundary-shaping) 规定仅装饰变化不能打断整形。该项保留失败，须按治理流程复核，不应用禁用整段字偶距来消除差异。
- 128 层嵌套样式回归已通过。Windows Chrome 159 的三份本机查词静态快照，原调试版均在样式级联栈溢出，改用显式栈后 3/3 通过 L1。未核验真实脚本交互、混排与最终画面。

## 复跑

准备同版本带 hyphen-data 的 chrome-headless-shell。下列命令输出到本机忽略目录，失败结果也要保留。比较旧版时在隔离检出中使用同一份测试输入和字体，并传入新参考目录，禁止跨版本或不同输入复用。

```powershell
node conformance/fonts/fetch_fonts.mjs
node crates/fl_engine/scripts/conformance.mjs --chrome $chrome --concurrency 2 --jobs 3 --output-dir conformance/out/roadmap-core3 --results conformance/out/roadmap-core3/results.json
cargo run -p fl_conformance -- ratchet check conformance/ratchet.json conformance/out/roadmap-core3/results.json
```

## 交付状态

未切换任何产品入口。已有[旧宿主基线](host-inventory/baseline.md)、[静态会话](host-api.md)、[离屏渲染](display.md)、[性能记录](performance.md)和[分组汇总](../conformance/hosts/corpus/README.md)。D1–D7、[#144](https://github.com/hajisensai/fushi-layout/issues/144)、[#145](https://github.com/hajisensai/fushi-layout/issues/145) 尚待评审。下一阶段按[工作包依赖](roadmap.md#6-工作包)推进。尚未取得移动端 ABI、真实设备最终画面、性能、独立审查或发布周期证据。
