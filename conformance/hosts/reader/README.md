# EPUB 阅读器对照

基于 [PR #47](https://github.com/hajisensai/fushi-layout/pull/47) 的 `12c4848`，适配 Fushi 的 `ReaderEngineBundle`、`ReaderViewMode`、原生净化接口和事件桥。Fushi 提供输入，验收顺序见 [GOVERNANCE](../../../GOVERNANCE.md)。

## 运行

依赖 Node 24、Python 3.10+、Chromium 和本仓库两支 release 程序。Fushi 检出应已按自身流程完成依赖、补丁、i18n 和原生库构建。用与该检出匹配的 Flutter SDK 运行，`flutter test --no-pub` 直接引用这里的 Dart 入口。Flutter 可写自身编译缓存，无需把测试文件复制进 Fushi 仓库。

下例在本仓库根目录使用 PowerShell。环境变量 `FUSHI_REPO` 指向含 `fushi/` 的 Fushi 检出，`FUSHI_COMPUTE_LIB` 指向同版动态库，`CHROME` 指向 Chrome for Testing 可执行文件。

```powershell
cargo build --release -p fl_engine -p fl_conformance
node conformance/fonts/fetch_fonts.mjs
$reader = 'conformance/hosts/reader'
$out = 'conformance/out/reader-w3c-host'
python "$reader/w3c.py"
node "$reader/host.mjs" prepare --out $out --codehibiki $env:FUSHI_REPO --samples 99 conformance/out/reader-w3c/books
python "$reader/w3c.py" --offline --check-host $out
node "$reader/host.mjs" render --out $out --chrome $env:CHROME
node "$reader/host.mjs" baseline --out $out --engine target/release/fl-engine.exe --differ target/release/fl-conformance.exe --hyphen-data (Join-Path (Split-Path $env:CHROME) 'hyphen-data')
node "$reader/host.mjs" verify --out $out
```

* 最小回归可运行 `python conformance/hosts/reader/smoke.py` 生成两章原创 EPUB（普通段落、来源自带 ruby）。将上例输入换为 `conformance/out/reader-source/smoke.epub`，指定独立输出目录，跳过两条 W3C 命令。
* 首次运行 `w3c.py` 时，它按 [corpus/epub](../../corpus/epub/README.md) 的锁定清单 `epub-tests.json`，从 [W3C EPUB 测试仓库](https://github.com/w3c/epub-tests/tree/41a08f90ec71ae3d57bce69f1c69949f884bdca5)的固定提交拉取文件，逐个校验 SHA-256，再把清单里带 `spine` 检查的七个用例打包成 EPUB。许可见 [corpus/epub/LICENSE](../../corpus/epub/LICENSE) 与本地缓存 `cache/LICENSE.md`。本仓库只存路径和摘要，正文只放在被忽略的输出目录。之后再运行可以加 `--offline`。
* `--check-host` 独立解析 OPF，与本机 Fushi 导出的每一章比较顺序、线性标记和翻页方向元数据，按 `fl-epub-rs/1` 格式输出（见 [docs/pagination.md](../../../docs/pagination.md#对照方式)）。七组用例覆盖：默认排版、乱序清单、重复引用、非线性引用，以及缺省、从左到右、从右到左三种翻页方向。它只核对书脊元数据。链接激活、实际翻页顺序、默认版式渲染等交互仍须另测。
* `prepare` 也接受本机受信任的 EPUB 路径或目录。每次生成独立的 `run-*`，不清空先前批次。尽量选择新输出目录。仅在自己的机器保留解包文件、日志、转储、差异和清单。只有 `summary.json` 是脱敏报告，分享前仍应复核。
* `prepare --profiles desktop-horizontal,desktop-vertical` 可只跑部分组合。部分组合用 `summary` 看统计，不能通过 `verify`。单章排查可对 `render` 加 `--only b01/ch0000`；修改引擎后复用同一参考运行 `baseline` 即可。
* `verify` 和 `summary` 都写脱敏报告。只有六组连续模式全部得到可信参考、全部严格通过，`verify` 才返回 0。缺组合、未判定或引擎差异返回非零。用例必须对应同一批次和同一次渲染。脚本报错、未完成恢复、字体回退、字体加载失败、外网请求在参考端单独记为不可判定。诊断副本只用于归类。
* 桌面和手机为 Chromium 的两套模拟视口。连续模式按横排、竖排、跟随原书的深色分组，保留 Fushi 样式与净化，采用标准模式和锁定字体。分页参考组保留阅读器引擎与多栏布局，检查静态定格前后 L1 保真。它独立汇总，不参与主对照通过率。这些结果不含移动真机、L2、L3，也不足以批准 WebView 切换。

## 原生分页验收草案

本节梳理 [#44](https://github.com/hajisensai/fushi-layout/issues/44) 的行为约束。下表的输出是测试要求，尚未更改公共转储契约。断点规则、引擎实现与对照方式的完整规范见 [docs/pagination.md](../../../docs/pagination.md)。

| 层次 | 核验方式 |
|---|---|
| 阅读顺序 | 依 [EPUB Reading Systems 3.3](https://www.w3.org/TR/epub-rs-33/) 保存 spine 的每次引用和顺序。允许顺读时跳过非线性条目，但点链接必须呈现目标或规定的后备。重复引用各自可定位，链接跳到线性顺序中的第一次。翻页方向独立于资源顺序。 |
| 页盒 | 依 [CSS Paged Media 3](https://www.w3.org/TR/css-page-3/) 解析页尺寸、页边距和左右页。横排从行内方向、竖排从块流方向确定 CSS 页面推进方向。页尺寸变化时按当前页可用空间重新布局，记录空白页及原因。 |
| 强制断页 | 依 [CSS Fragmentation 3 §4.3](https://www.w3.org/TR/css-break-3/#forced-breaks) 传播相邻盒的断点请求。强制断点优先于避免断开，方向要求冲突时取流中较后的要求。分别测试左右页和正反页。 |
| 自动断页 | 依 [§4.4](https://www.w3.org/TR/css-break-3/#unforced-breaks) 区分块间、行间与内容边缘断点。优先同时满足避免断开和孤行约束，空间不足先放宽孤行限制，再放宽避免断开。超高的不可分对象也要保证向前推进。允许多个合法断点时验证约束，避免把浏览器某个选择定为唯一正确值。 |
| 跨页片段 | 区分 `box-decoration-break: slice` 与 `clone`，核对每段背景、边框、内边距和文字范围。空段、图片、嵌套块与竖排同测，逐页验证无丢字、重字和死循环。 |

L1 当前的元素并集框无法表达跨页位置。[#43](https://github.com/hajisensai/fushi-layout/issues/43) 的分段矩形与页盒字段需在公共契约评审后同步更新引擎、参考端与差异工具。Chromium 打印和 Fushi 多栏只提供调查线索。原生分页仍需独立的逐段几何、像素和规范用例。
