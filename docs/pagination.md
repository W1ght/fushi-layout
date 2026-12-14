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
- **推进方向**：分栏的碎片容器沿行内方向依次排列：横排向右（`direction: rtl` 时向左），竖排向下（`rtl` 时向上）。分页的页面沿页面推进方向排开：横排按 `direction`，竖排沿块流方向（`vertical-rl` 向左、`vertical-lr` 向右）。EPUB 的 `page-progression-direction` 只决定翻页顺序的呈现，不改变碎片化本身。
- **块轴抽象**：引擎用逻辑块坐标描述碎片化（`column_layout.rs` 的 `Flow`）：横排沿 y 向下，`vertical-rl` 沿 x 向左（逻辑坐标取物理右边沿的相反数），`vertical-lr` 沿 x 向右。断点算法只看逻辑坐标，横排与竖排共用一套代码。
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
3. **兄弟间的避免值与提前断点**：每个可选断点按 Blink 的断点吸引力（`BreakAppeal`）打分：完美 > 违反孤行寡行 > 违反避免。引擎在每一层碎片化盒里记录同一碎片容器中已经过的最佳断点（吸引力不低于已有者的较后断点胜出）。某处不得不自然断开、而它的吸引力低于已经过的最佳断点时，把那个断点记为**提前断点**，从头重排（Blink 的 `EarlyBreak` / `kNeedsEarlierBreak`）。重排时走到提前断点就换到下一个碎片容器，外边距按非强制断点截断。
   - 最佳断点可以是兄弟之间（A 类），也可以是段落行盒之间（B 类），包括**前一个已经分段的兄弟**留在当前碎片容器里的那几行：标题与正文要求避免断开时，前一段的末尾几行随标题一起移到下一栏，只要移走后两侧仍满足该段的孤行寡行。
   - 整块放下的盒内部的断点也参与比较（Blink 在子盒排完后上报其 EarlyBreak）。
   - 盒自身有 `break-inside: avoid` 时，盒内断点在盒内照常比较；交给外层比较时吸引力不高于「违反避免」。
   - 同一碎片容器里找不到更好的断点时，按当前断点原地断开（放宽规则）。碎片容器顶部的断点不可用，否则不会推进。
4. **B 类断点**：段落按实际行盒断开，见下节。
5. **放宽顺序**：可选断点都不满足约束时，先放宽孤行与寡行，再放宽避免断开。这与 Blink 的断点吸引力排序一致：完美 > 违反孤行寡行 > 违反避免 > 最后手段。
6. **至少推进一行**：碎片容器顶部的首行或首个不可分盒总是放得下，不会死循环。重排次数有上限（每次新增一个不同的提前断点，正常远达不到），只用于保证终止。

### 孤行与寡行

`orphans`（碎片容器底部至少留几行）与 `widows`（下一个碎片容器顶部至少带几行）都继承，初始值为 2，只接受正整数。断开段落时：

1. 逐行放入当前碎片容器，每经过一个行间断点就按「断点前本段在本碎片容器里的行数 ≥ `orphans`、断点后剩余行数 ≥ `widows`」给它打分（完美或违反孤行寡行）；
2. 放不下下一行时，若本碎片容器里已经过更好的断点（例如 `count - widows` 处，或段落之前的兄弟间断点），回退到那里重排；这同时覆盖了「把断点提前到 `count - widows`」与「整段移到下一个碎片容器」两种情况；
3. 在碎片容器顶部时至少放一行（放宽孤行寡行）。

行盒的几何与字形在断开时整行平移，不重新整形（栏宽、页宽不随碎片容器变化）。

## 列平衡

`column-fill: balance`（初始值），以及块向尺寸不受限（`height: auto`）的多栏容器，按 Blink `ColumnBalancer` 求栏高（CSS Multi-column Layout 1 §7.1）：

1. **内容段**：栏高不受限地试排一次，只在强制断点处换栏，得到各内容段的高度（末段含末子盒的外边距）。
2. **初始栏高**：使用列数减去内容段数就是剩余的隐式断点，逐个分给当前单栏最高的段（`DistributeImplicitBreaks`），取分配后最高的单栏高度；再与最高的不可分片段（不可分盒的整盒、段落里最高的行盒）取大，向上取整到 1/64 px。
3. **加高**：按这个栏高试排，内容需要的栏数超过列数时，把各自然断点处的空间缺口（再多多少空间就能放下越过栏底的第一个不可分片段）取最小值，加到栏高上再试（MinimumSpaceShortage / `StretchColumnBlockSize`），直到放下、没有缺口或碰到上限。加高次数有上限，只用于保证终止。
4. **上限**：显式 `height` 时栏高不超过它，容器高度不变；`height: auto` 时不超过 `max-height`，容器的内容高度取平衡后的栏高。放不下的内容进入溢出栏。

平衡发生在排版阶段（`layout_block_box` / `layout_vertical_block` 得到流内内容之后），只试排、不移动几何；求得的栏高记进 `Tracks::balanced`，碎片化阶段按它切栏，与顺序填充走同一套代码。

## 竖排分栏

竖排多栏容器的列盒行内尺寸是物理高度：内容先按栏宽（`column-width` / `column-count` 对容器内容高度求值）排成一栏，再沿块轴（物理 x）断开，各栏沿行内方向（物理 y）排开，`direction: rtl` 时首栏贴内容区底边、向上排。顺序填充要求块向尺寸（物理 `width`）确定；否则按上节平衡，`vertical-rl` 的内容在换成平衡栏高后整体平移，保持贴住右侧的块起始边。行盒按竖排的列（逻辑块偏移）记录，与横排的行盒共用 B 类断点。与碎片化上下文书写模式正交的盒不可分。

## 跨页元素

跨碎片容器的盒按 `box-decoration-break` 绘制（§5.4）：

- **`slice`**（初始值）：先按未断开的整盒绘制，再按碎片容器切开。首段之外的段没有块起始边的边框与内边距，末段之外的段没有块结束边的边框与内边距，背景按整盒延续。
- **`clone`**：每段都有完整的边框、内边距与背景（含圆角、阴影），内边距与边框占用每个碎片容器的空间，会影响断点位置。

引擎实现（`box-decoration-break` 与 `-webkit-box-decoration-break` 都解析，不继承）：

- **布局**：`clone` 的盒在每段都重复块轴两端的边框与内边距，其内容在每个碎片容器里可用的块向范围相应缩小（首段之后从碎片容器顶部让出起始侧，每段末尾让出结束侧）。断开的盒在中间各段延伸到碎片容器末端。
- **绘制**（`paint_block_fragments`）：`slice` 把各段在块轴上接回一个未断开的整盒，背景色、渐变与圆角按整盒求值后裁剪到本段；首段之外去掉起始侧边框与对应圆角，末段之外去掉结束侧边框与对应圆角。`clone` 每段各按完整的盒绘制背景、渐变、圆角、边框与阴影。竖排时块轴两端是左右两侧。
- 已知简化：`slice` 的外阴影按段绘制，没有按整盒切开；行内盒的 `clone`（每行重复行内方向两端的边框与内边距并占用行内空间）尚未实现，行内盒仍按 `slice` 绘制。

**依赖 #43**：逐段矩形属于公共契约（`fl-tree/2` 的 `BoxNode.fragments`），由 swarm/displist 一线负责，接口尚未发布。本线只消费该接口，不自行扩展 `fl_tree`。引擎内部已经保存逐段矩形（`column_layout.rs` 的 `Tracks::fragments`）。接口发布后由导出层填写，比对器逐段比较。逐段比较至少需要以下信息，具体字段以 #43 定稿为准：

- 段所在的碎片容器序号；
- 段的 border box；
- 段是否为首段 / 末段（决定 `slice` 下哪条边有边框）。

在此之前，L1 只比较各段的并集，以及每个字素簇的矩形。字素簇不会跨段，所以丢字、重字和行的错位仍然能查出来。

## 页盒（分页上下文）

- 页面区域的尺寸取页盒减去页边距，排版视口就是页面区域（`vw` / `vh` 与初始包含块都按它求值）。
- 页面区域变化（旋转、字号变化）时，按新的可用空间从头重排，不对旧分页结果做增量修补。

### 原生分页入口（新增 API，需 Maintainer 评审）

分页入口是引擎对外 API 的**新增**（「分页」粗粒度命令，见 [architecture](architecture.md)），以加法方式扩展，不改动 `RenderOptions`、`LayoutConfig` 等已有类型的字段，**合并前须经 Maintainer 评审**：

| 新增项 | 说明 |
|---|---|
| `fl_engine::render_html_paged(html, base_dir, &RenderOptions, &PageOptions) -> Result<PagedOutput, String>` | 原生分页渲染。`RenderOptions` 的视口尺寸在这里是 `@page { size: auto }` 时的页盒尺寸 |
| `fl_engine::pipeline::render_paged(..., &Axes, &PageOptions)` | 同上，带书写模式 / 主题 / 缩放轴 |
| `fl_engine::paged::PageOptions { page_gap, margin }` | 页间距（缺省 0，页盒首尾相接）；`margin: Some([上, 右, 下, 左])` 覆盖 `@page` 的页边距 |
| `fl_engine::paged::PagedOutput { output, pages }` | `output` 与 `render_html` 的输出格式相同（显示列表 + `fl-tree/1`），`pages` 是各页信息 |
| `fl_engine::paged::Page { index, side, blank, page_box, page_area }` | 页序号、左右页、是否为左右页插入的空白页、页盒与页面区域矩形 |

坐标约定：所有页排成一条胶片带。第 0 页的页盒左上角在原点；第 *i* 页的页盒沿页面推进方向偏移 *i* ×（页盒宽 + 页间距），横排 LTR 与 `vertical-lr` 向右，横排 RTL 与 `vertical-rl` 向左（x 为负）。页面区域在页盒内按页边距偏移。于是第 *i* 页的内容与「页面区域等大、栏距 = 页盒宽 − 页面区域宽 + 页间距」的分栏容器第 *i* 栏只差一个固定平移，下文的对照方式直接适用。

实现：根元素是 `FragmentationKind::Page` 的碎片化根（`column_layout.rs::fragment_pages`），与分栏共用断点、提前断点与孤行寡行规则。`page` / `left` / `right` / `recto` / `verso` 强制断开，`column` 不强制；左右页要求与下一页不符时空出一页并在 `Page::blank` 里记下（css-page-3 §3.3：推进方向为 ltr 时首页是右页，rtl 时首页是左页）。

### `@page`

`@page` 规则按层叠顺序（来源、`!important`、层、出现顺序）求页面上下文的声明，`@media` 条件按调用方视口求值：

- `size`：`auto`（取调用方视口）、一或两个正长度、具名尺寸 `A5` / `A4` / `A3` / `B5` / `B4` / `JIS-B5` / `JIS-B4` / `letter` / `legal` / `ledger`，可加 `portrait` / `landscape`；非法值整条忽略（css-page-3 §7.1）。
- `margin` 与 `margin-top` / `-right` / `-bottom` / `-left`：长度、百分比（左右相对页盒宽度、上下相对页盒高度）或 `auto`（按 0）。文档没有声明时页边距为 0，阅读器的版心边距通常由宿主样式或 `PageOptions::margin` 提供。
- 页边距盒（`@top-center` 等嵌套规则）不影响页面区域，解析时跳过。
- 已知简化：带页面选择器的规则（`:first` / `:left` / `:right` / `:blank`、具名页）解析后保留但不参与计算。它们会让各页的页面区域不同，而碎片容器目前尺寸统一（Blink 对这种情况逐页重排）。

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
| 顺序填充的等宽栏（`column-fill: auto`） | 已有 | `column_layout.rs` |
| `orphans` / `widows` | 已有，改为按断点吸引力回退 | `column_layout.rs::fragment_lines` |
| `break-inside`（四个取值、两种旧别名，区分上下文） | 已有 | `columns.rs`、`column_layout.rs` |
| `break-before` / `break-after`（全部取值、两种旧别名） | 已有 | `columns.rs` |
| 强制断点、传播、合并优先级、强制断点后保留外边距 | 已有 | `column_layout.rs::fragment_siblings` |
| 断点吸引力与提前断点（兄弟间 avoid、孤行寡行、已分段兄弟的末行回退） | 本次 | `column_layout.rs::Pass`、`settle` |
| 碎片化种类参数（分栏 / 分页共用规则） | 已有 | `FragmentationKind` |
| 竖排分栏 | 本次 | `column_layout.rs::Flow`、`layout.rs::layout_vertical_block` |
| 列平衡（`column-fill: balance`、无约束块向尺寸） | 本次 | `column_layout.rs::balance_columns` |
| `box-decoration-break`（slice / clone）、跨段边框与背景 | 本次（块盒） | `columns.rs`、`column_layout.rs::fragment_block`、`layout.rs::paint_block_fragments` |
| 原生分页入口、`@page` size / margin、左右页空白页 | 本次（新增 API，待 Maintainer 评审） | `paged.rs`、`pipeline.rs::render_paged`、`column_layout.rs::fragment_pages`、`style.rs::page_declarations` |
| `@page` 页面选择器（`:first` 等）、逐页不同的页面区域 | 未做 | |
| 逐段 L1 导出 | 未做 | 等 #43 |
