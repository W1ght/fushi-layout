# 词典支持

目标：Fushi 能导入的词典——**MDX/MDD、Yomitan、DSL、StarDict**——绝大多数能在 fushi-layout 里与 Chromium 一致地显示和交互，**包括条目自带的脚本**。唯一登记源是 [conformance/dictionaries.toml](../conformance/dictionaries.toml)。新增导入格式（EPWING、Lingoes、BGL 等）属于 Fushi 主仓库 `native/fushidicts` 的工作，导入后到达本引擎的仍是 HTML 或结构化内容。

## 内容是怎么到引擎的

| 格式 | 到引擎时的形态 | 难点 |
|---|---|---|
| MDX / MDD | 作者手写的整段 HTML；样式表、脚本、图片、字体、音频在 MDD | CSS 覆盖面大、条目自带脚本（常见 jQuery）、`entry://` / `sound://` 协议 |
| Yomitan | 结构化内容（JSON）→ Fushi 生成的受限 HTML（`data-sc-*` 属性）+ 词典 `styles.css` | 属性选择器、ruby、表格、音调图 |
| DSL | 导入器把 `[m1]` `[b]` `[c]` `[ref]` `[s]` 等标记转成 HTML | 缩进层级、颜色、链接、音频 |
| StarDict | `h` HTML / `m` `t` 纯文本 / `x` XDXF / `g` Pango，导入器统一成 HTML | 纯文本保留空白与换行、旧式 `<font>` 标签 |

## 抽样：词典 CSS 实际用到什么

2026-12-11 对维护者本机 26 本词典（数据库里全部登记为 Yomitan 存储，OALDPE 的样式表是 MDX 版 `oaldpe.css`）的样式表做了特性计数（出现次数，前列）：

| 特性 | 次数 | | 特性 | 次数 |
|---|---|---|---|---|
| `var(--…)` | 850 | | `position: absolute/relative` | 87 |
| `::before` / `::after` | 240 | | `transform` / `transition` | 72 |
| `:nth-child` | 144 | | `@font-face` | 26 |
| `:hover` | 106 | | `display: flex / inline-flex` | 27 |
| `border-radius` | 97 | | `box-shadow` / `filter` | 29 |
| `display: block / inline-block / none / inline` | 269 | | `table` 系 / `grid` / `contents` | 10 |
| `background-image` | 72 | | `writing-mode` / `ruby-position` | 3 |

结论：完整的级联、选择器与自定义属性是基本盘，样式层必须完整覆盖它们——当前由 fl_engine 自研的样式层实现：作者样式、UA 样式和矩阵基准层共同决定计算值（见[架构](architecture.md)「数据流」），未引入外部 CSS 引擎；布局层要覆盖 block / inline / flex / table / grid / 定位 / 浮动。

**本机库没有原生 MDX 的日文辞书**，MDX 的真实覆盖需要贡献者用自己的 MDX 词典补充 `[[targets]]` 并回报本地对照结果。

## 脚本

MDX 条目自带 `<script>` 是常态（例：OALDPE 的中文翻译开关与设置面板、NLT 的频度条形图；外链 `<script src>` 从 MDD 取，常见 jQuery）。Fushi 现在把这类条目放进沙箱 WebView。

fushi-layout 的做法（2026-12-11 拍板）：**内嵌 JS 引擎 + 词典用 DOM 子集**，查词弹窗彻底不用 WebView。

- JS 引擎：QuickJS（经 rquickjs）。Boa 与 QuickJS 按「jQuery 与抽样词典脚本能否跑通 + 启动 / 内存开销 + 沙箱能力」实测后，2026-12-11 在 #18 裁定选 QuickJS，依据见 [script-engine.md](script-engine.md)。
- DOM 子集：以「跑通 jQuery + 抽样词典脚本」为验收，至少包括 `document` 查询（`querySelector[All]`、`getElementById`、`getElementsBy*`）、节点增删改与 `innerHTML` / `textContent`、`classList`、`style`、属性读写、事件（`addEventListener`、冒泡、`click`、`DOMContentLoaded`、`load`）、`getComputedStyle`、`getBoundingClientRect`、定时器。
- 安全边界与 Fushi 现状一致：脚本不能联网、不能访问宿主桥以外的能力；`sound://`、`entry://` 由宿主处理。
- 对照方式：两端都执行脚本；`load` 后导出一次 L1，之后按用例声明的交互步骤（点击某个选择器等）逐步执行，每步后再导出一次 L1，逐步比对。交互步骤的声明格式见对应 issue。

## 守卫

- `conformance/dict_formats.txt`（从 Fushi 同步的可导入格式）每个都在 `dictionaries.toml` 登记；
- 每个格式在 `conformance/corpus/dict/<格式>/` 有冒烟用例；
- 每个格式的每项能力在 `ratchet.json` 有 `dict-<格式>/<能力>` 格子，只升不降；
- 兼容目标只引用已登记的格式和能力。
