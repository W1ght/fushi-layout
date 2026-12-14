# 原生分页规范（草案）

本文落实 [#44](https://github.com/hajisensai/fushi-layout/issues/44) 的第二、三部分：阅读器分页由引擎**原生**实现。本文规定分页要遵守的规则、引擎的实现机制，以及怎样和参考端对照。EPUB 阅读系统层面的测试集见 [corpus/epub](../conformance/corpus/epub/README.md)，阅读器宿主见 [hosts/reader](../conformance/hosts/reader/README.md)。

## 依据与仲裁

| 主题 | 规范 |
|---|---|
| 碎片化模型、断点种类、`break-*`、`orphans` / `widows`、`box-decoration-break` | [CSS Fragmentation 3](https://www.w3.org/TR/css-break-3/)（`always` 等新增取值见 [Level 4](https://www.w3.org/TR/css-break-4/)） |
| 分栏容器与栏盒 | [CSS Multi-column Layout 1](https://www.w3.org/TR/css-multicol-1/) |
| 页盒、`@page`、页边距、左右页 | [CSS Paged Media 3](https://www.w3.org/TR/css-page-3/) |
| 书脊顺序、`linear`、翻页方向、`rendition:*` | [EPUB 3.3](https://www.w3.org/TR/epub-33/)、[EPUB Reading Systems 3.3](https://www.w3.org/TR/epub-rs-33/) |

仲裁顺序按 [GOVERNANCE](../GOVERNANCE.md)：规范明确的按规范，未定的按 Chromium，Chromium 与 WebKit 的分歧记进 `conformance/divergences.toml`。Chromium 的打印输出与 Fushi 现有的多栏模拟分页只是对照手段，不是参考答案本身。

## 模型

- **碎片化上下文**有两种：分栏（column）与分页（page）。引擎内部用同一套断点算法，只靠种类参数区分哪些 `break-*` 取值生效（`crates/fl_engine/src/columns.rs` 的 `FragmentationKind`）。
- **碎片容器**（fragmentainer）在分栏里是一个栏盒，在分页里是一个页面区域（页盒减去页边距）。阅读器的一页对应一个碎片容器。
- **推进方向**：横排按行内方向依次排列碎片容器（`direction: rtl` 时从右往左）；竖排的块流方向是水平的，页面沿块流方向推进。EPUB 的 `page-progression-direction` 只决定翻页顺序的呈现，不改变碎片化本身。
- **分段**：跨碎片容器的盒在每个碎片容器里各有一段。L1 目前只导出各段的并集，逐段矩形依赖 [#43](https://github.com/hajisensai/fushi-layout/issues/43)，见下文「跨页元素」。

## 断点

CSS Fragmentation 3 §4 的三类断点，引擎都在块流里实现：

| 类别 | 位置 | 由谁控制 |
|---|---|---|
| A | 块级兄弟之间 | 前者的 `break-after`、后者的 `break-before`（含传播来的值） |
| B | 同一块容器里相邻行盒之间 | 容器的 `orphans` / `widows`、`break-inside` |
| C | 最后一个子盒与容器的内容边缘之间 | 容器的 `break-inside` |

### 取值与旧别名

`break-before` / `break-after` 取 `auto | avoid | avoid-page | avoid-column | column | page | left | right | recto | verso`，另接受 Level 4 的 `always`（按 `page` 处理）。`break-inside` 取 `auto | avoid | avoid-page | avoid-column`。三个属性都不继承。

旧别名的映射与 Blink（`MapFromPageBreakBetween` / `MapFromColumnBreakBetween`）一致：

| 旧属性 | 取值映射 |
|---|---|
| `page-break-before` / `page-break-after` | `always` → `page`；`auto` / `avoid` / `left` / `right` 不变 |
| `-webkit-column-break-before` / `-after` | `always` → `column`；`auto` / `avoid` 不变 |
| `page-break-inside`、`-webkit-column-break-inside` | 只接受 `auto` / `avoid` |

### 强制断点

1. **哪些取值强制断开**取决于上下文：分栏里只有 `column`；分页里是 `page`、`left`、`right`、`recto`、`verso`。分栏容器内的页级取值不强制断开，这与 Blink 的 `IsForcedBreakValue` 一致（Blink 不把非打印的多栏视为分页）。分页上下文里的 `column` 也不强制断开，除非分页内部还有分栏。
2. **传播**（§4.1）：首个流内块子盒的 `break-before` 传播到父盒的 `break-before`，末个流内块子盒的 `break-after` 传播到父盒的 `break-after`。不可分盒（替换元素、表格、网格、行内块、嵌套分栏、正交书写模式）既不向外传播，也不在内部断开。传播到碎片化根的值不再生效，所以内容开头不会出现空页。
3. **合并**：同一断点上的多个取值按优先级合并：`auto` < `avoid-column` < `avoid-page` < `avoid` < `column` < `page` < `left` / `right` / `recto` / `verso`。优先级相同时取流中较后者，因此 `left` 与 `right` 冲突时听后一个（§4.1）。这与 Blink 的 `JoinFragmentainerBreakValues` 一致。强制取值总是压过避免取值。
4. **外边距**（§5.2）：强制断点之前的外边距截断，之后的外边距保留。非强制断点两侧的外边距都截断。
5. **整盒放得下也要断开**：子树里有强制断点的盒不能整体平移，必须逐个子盒排版。
6. **左右页**（只用于分页）：`left` / `right` / `recto` / `verso` 要求下一页落在指定的那一侧。必要时插入一张空白页，并在分页结果里记下空白页及原因。左右页取决于根元素的页面推进方向（css-page-3 §3.3）：推进方向为 ltr（横排 LTR、`vertical-lr`）时首页是右页，为 rtl（横排 RTL、`vertical-rl`）时首页是左页。

### 非强制断点与避免断开

引擎顺序填充：逐个放置块级兄弟，放不下时找断点。规则依据 §4.4：

1. **A 类断点**两侧都是 `auto`（或不针对当前上下文的避免值）时才是完美断点。
2. **`break-inside: avoid`**（含针对当前上下文的 `avoid-column` / `avoid-page`）以及不可分盒：放不下就整体移到下一个碎片容器。如果在新碎片容器里独占一页仍放不下，可分盒允许在内部断开；不可分盒原样溢出，保证向前推进。
3. **兄弟间的避免值**：后一个兄弟的首段放不下、而它与前一个兄弟之间要求避免断开时，引擎往回找同一碎片容器里最近的完美 A 类断点，把其后整块放置的兄弟一并移到下一个碎片容器（标题与正文同页）。连续多个避免断点会一起回退。往回找到碎片容器顶部仍没有可用断点时，放宽避免规则原地断开，不在碎片容器顶部断开（否则不会推进）。
4. **B 类断点**：段落按实际行盒断开，见下节。
5. **放宽顺序**：可选断点都不满足约束时，先放宽孤行与寡行，再放宽避免断开。这与 Blink 的断点吸引力排序一致：完美 > 违反孤行寡行 > 违反避免 > 最后手段。
6. **至少推进一行**：碎片容器顶部的首行或首个不可分盒总是放得下，不会死循环。

已知简化：回退只移动整块放置的兄弟。Blink 还会把前一个已分段段落的最后几行一起移走，以满足避免断开；引擎目前遇到这种情况会放宽避免规则。对照出现这类差异时，按机制补上段落内回退，不写特例。

### 孤行与寡行

`orphans`（碎片容器底部至少留几行）与 `widows`（下一个碎片容器顶部至少带几行）都继承，初始值为 2，只接受正整数。断开段落时：

1. 先求当前碎片容器能放下的行数 `stop`；
2. 若剩余行数少于 `widows`，且前面仍能留够 `orphans` 行，就把断点提前到 `count - widows`；
3. 若当前段的行数仍少于 `orphans`，或剩余行数少于 `widows`，并且这一段不在碎片容器顶部，就把整段移到下一个碎片容器；
4. 在碎片容器顶部时至少放一行（放宽孤行寡行）。

行盒的几何与字形在断开时整行平移，不重新整形（栏宽、页宽不随碎片容器变化）。

## 跨页元素

跨碎片容器的盒按 `box-decoration-break` 绘制（§5.4）：

- **`slice`**（初始值）：先按未断开的整盒绘制，再按碎片容器切开。首段之外的段没有块起始边的边框与内边距，末段之外的段没有块结束边的边框与内边距，背景按整盒延续。
- **`clone`**：每段都有完整的边框、内边距与背景（含圆角、阴影），内边距与边框占用每个碎片容器的空间，会影响断点位置。

引擎现状：块盒的背景、渐变已按段绘制；边框、`clone` 的空间占用尚未实现，`box-decoration-break` 尚未解析。

**依赖 #43**：逐段矩形属于公共契约（`fl-tree/2` 的 `BoxNode.fragments`），由 swarm/displist 一线负责，接口尚未发布。本线只消费该接口，不自行扩展 `fl_tree`。引擎内部已经保存逐段矩形（`column_layout.rs` 的 `Tracks::fragments`）。接口发布后由导出层填写，比对器逐段比较。逐段比较至少需要以下信息，具体字段以 #43 定稿为准：

- 段所在的碎片容器序号；
- 段的 border box；
- 段是否为首段 / 末段（决定 `slice` 下哪条边有边框）。

在此之前，L1 只比较各段的并集，以及每个字素簇的矩形。字素簇不会跨段，所以丢字、重字和行的错位仍然能查出来。

## 页盒（分页上下文）

- 页面区域的尺寸取视口减去页边距。`@page` 的 `size`、`margin` 与 `:left` / `:right` / `:first` 选择器按 css-page-3 解析。引擎目前还没有解析 `@page`，阅读器的页边距暂由宿主样式提供。
- 页面区域变化（旋转、字号变化）时，按新的可用空间从头重排，不对旧分页结果做增量修补。
- 分页入口是引擎对外 API 的变更（「分页」粗粒度命令，见 [architecture](architecture.md)）。它要经 Maintainer 评审后才落地，本线不改 `RenderOptions`。断点算法已经按碎片化种类参数化，分页入口只需新增一个 `FragmentationKind::Page` 的碎片化根。

## 对照方式

分页几何与 Chromium 分栏分页**用同一套方法对照**：

1. **参考端**：章节放进与页面等大的分栏容器（`column-fill: auto`、`height` = 页面区域高度、`column-width` = 页面区域宽度、`column-gap` = 页间距）。Chromium 在每一栏里的布局就是每一页的参考几何。阅读器宿主的「分页参考组」（`conformance/hosts/reader/profiles.mjs`）就是这样生成的。
2. **被测端**：引擎对同一分栏容器做分栏碎片化，与参考端逐元素、逐字素簇比较 L1。第 *i* 页的内容位于第 *i* 栏，横向偏移为 *i* ×（栏宽 + 栏距）。原生分页入口落地后，在页 *i* 的坐标上加同样的偏移，得到的 L1 必须与分栏结果一致。所以分栏对照通过，就意味着分页几何正确。
3. **只在分页上下文生效的行为**（`page` / `left` / `right` / `recto` / `verso` 的强制断开、`avoid-page`、空白页、`@page`）在 Chromium 分栏里没有对应，不能拿分栏截图当答案，也不能修改参考答案去迁就。这类行为用 L3 自测：测试页走原生分页，参考页用 `break-before: column` 等价地写出同一断开位置，两者像素全等。规范与 Chromium 打印行为不一致的点登记进 `divergences.toml`。
4. **允许多个合法断点时**（规范只约束优先级，不规定唯一位置），以 Chromium 的选择为参考答案（GOVERNANCE 第 2 条）。但引擎自测只断言约束本身（不违反避免断开、孤行寡行、向前推进），避免把实现细节当成规范。

阅读系统层面的断言（书脊顺序、`linear`、翻页方向、`rendition:flow` / `layout`）不放进 L1，另用结果格式 `fl-epub-rs/1`：

```json
{
  "schema": "fl-epub-rs/1",
  "commit": "<epub-tests 固定提交>",
  "results": {
    "<上游测试目录名>": { "order": true, "linear": true, "direction": true }
  }
}
```

每个检查项都是布尔值，缺项视为未测，不算通过。`conformance/hosts/reader/w3c.py --check-host` 输出这种格式。`rendition:flow` 与固定版式的检查项名在接入对应宿主时再登记进本文。

## 实现清单

| 机制 | 状态 | 位置 |
|---|---|---|
| 顺序填充的等宽栏（`column-fill: auto`，横排） | 已有 | `column_layout.rs` |
| `orphans` / `widows` | 已有 | `column_layout.rs::fragment_lines` |
| `break-inside`（四个取值、两种旧别名，区分上下文） | 本次 | `columns.rs`、`column_layout.rs` |
| `break-before` / `break-after`（全部取值、两种旧别名） | 本次 | `columns.rs` |
| 强制断点、传播、合并优先级、强制断点后保留外边距 | 本次 | `column_layout.rs::fragment_siblings` |
| 兄弟间避免断开的回退 | 本次（只回退整块兄弟） | `column_layout.rs::avoid_break_before` |
| 碎片化种类参数（分栏 / 分页共用规则） | 本次 | `FragmentationKind` |
| 竖排分栏 / 分页 | 未做 | 现只处理 `horizontal-tb` |
| 列平衡（`column-fill: balance`） | 未做 | |
| `box-decoration-break`、跨段边框 | 未做 | 等 #43 |
| 分页入口、`@page`、左右页空白页 | 未做 | 需公共 API 评审 |
| 逐段 L1 导出 | 未做 | 等 #43 |
