# 脚本用例交互步骤声明规范

> **状态：定稿（2026-12-11 由 W1ght 裁定）。** 本格式与 `meta.variant` 的 `-step<k>` 步号后缀属于公共契约（Issue #19，`contract` 标签）；之后的修改按 [GOVERNANCE.md](../GOVERNANCE.md) 合并规则走公共契约变更流程。参考端已按本文实现，引擎侧按本文对接。

本文件定义带脚本用例（如词典条目中的译文开关、折叠面板、标签切换）的交互步骤声明与逐步 L1/L2 导出格式。参考端由 `conformance/reference/extract.mjs` 逐步执行（解析与执行逻辑在 `steps.mjs`），引擎侧按同一顺序执行。

本规范不改变 `fl-tree/1` 的字段结构，只约定 `meta.variant` 的步号后缀（已写进 `crates/fl_tree` 的 `DumpMeta::variant` 文档），因此不升 `SCHEMA`。

## 声明格式

在用例 HTML 的 `<head>` 或 `<body>` 中放置 `type="application/fl-steps"` 的 `<script>`（浏览器不会把它当 JS 执行；`fl-tree/1` 本来就不导出 `<script>` 内的文本）：

```html
<script type="application/fl-steps">
[
  { "click": "#t1" },
  { "click": "#t1" }
]
</script>
```

- 内容是 JSON 数组，按数组顺序执行。
- 有多个 `fl-steps` 块时按文档顺序拼接成一个序列；空块忽略。
- 步骤从解析后的 DOM 里读取（与引擎侧一致），不是在源码上做文本扫描。

### 支持的步骤动作

每个数组元素必须是一个对象，包含且仅包含以下动作之一（`set_value` 另带 `value`），其他字段一律判非法：

| 动作 | 字段 | 语义 |
|---|---|---|
| 点击 | `{"click": "<selector>"}` | 对首个匹配元素调用 `click()`（派发 `click` 事件并执行默认行为） |
| 聚焦 | `{"focus": "<selector>"}` | 对首个匹配元素调用 `focus()` |
| 切换折叠 | `{"toggle_details": "<selector>"}` | 匹配元素必须是 `<details>`，否则判失败。只取反 `open`，由浏览器异步派发**一次**原生 `toggle` 事件，等该事件送达后才算本步完成（不手动派发事件） |
| 设值 | `{"set_value": "<selector>", "value": "<text>"}` | 匹配元素必须是 `<input>` / `<textarea>` / `<select>`，否则判失败。设置 `value` 后依次派发冒泡的 `input`、`change` 事件 |

- 选择器找不到任何元素时，该用例直接判失败（不静默跳过）。
- 为保持确定性，**禁止**睡眠（`sleep`）或依赖系统时钟的动作。

## 逐步导出与命名约定

每个状态导出前都做同样的稳定等待：先按下面的「脚本时间模型」结算一次（定时器、动画、真实时间来源都落定），再等 `document.fonts.ready` 与两个真实帧（在隔离世界里等，不经过页面的 `requestAnimationFrame`），复核没有动画在播放，然后**重新执行锁定字体守卫**（防止新显露的内容回退到系统字体）与外网请求、主框架导航检查。

### 脚本时间模型

> 本节是引擎与参考端共同遵守的契约，改动需 Maintainer 确认（见 PR 描述）。

引擎侧（`crates/fl_script`，`ScriptSession::settle_timers`）与参考端（`conformance/reference/script_clock.mjs`）用同一个虚拟时钟，页面脚本看不到真实时间，取样点只由输入决定。两边行为的一致性由语料 `conformance/corpus/dict/mdx/script-clock-*.html`（格子 `dict-mdx/script-clock`）经「引擎对参考端」对照守住，期望值不另行手抄：

- **load 前不触发任何定时器。** `Date.now()` / `new Date()` 从虚拟起点 `1700000000000` 开始；`performance.now()` 从 0 开始，`performance.timeOrigin` 等于虚拟起点，都只随结算推进。时区固定为 UTC（引擎垫片按 UTC 解释本地时间；Chromium 端 `Emulation.setTimezoneOverride`，WebKit 宿主用进程池的时区覆盖）。
- **脚本加载顺序**：文档里的脚本按序执行；解析期间与 `DOMContentLoaded` 里经 `createElement` 动态插入的外链脚本在 `DOMContentLoaded` 之后、`load` 之前执行，执行后在该 `<script>` 上派发 `load`（取不到源码派发 `error`）。引擎按插入顺序执行；浏览器只对 `async = false` 的脚本保证插入顺序，默认的异步脚本按各自加载完成的先后执行（WebKit 并发提取时实测会换序），依赖顺序的用例须设 `async = false`。已执行的外链脚本数达到上限后，参考端把新建的 `<script>` 改成不执行的类型，脚本链确定地截停并判失败（WebKit 的 `load` 会等这类脚本链）。
- **结算**：load 后与每个交互步骤后各一次。按（到期时刻, 注册顺序）逐个触发到期时刻不晚于「本次结算起点 + 2000 ms」的定时器，虚拟时钟跳到该时刻；没有这样的定时器（稳定），或本次已触发 256 个定时器回调（上限，就地取样），即停止。之后到期的定时器留在队列里，下一次结算接着跑。
- **动态外链脚本不计入 256 次上限**：Chromium 里它们由加载完成驱动、与定时器无关，达到上限后仍会执行；引擎在每次结算里先执行完已排队的外链脚本再判上限。互相插入的脚本链由「单次结算最多 256 个外链脚本」确定地截停：超出即判失败（引擎记错误，参考端报错），不依赖墙钟。
- `requestAnimationFrame(cb)` 等同 16 ms 后到期的一次性定时器，回调参数是触发时的 `performance.now()`；`setTimeout` / `setInterval` 回调只收到注册时的附加参数。`requestIdleCallback(cb)` 等同 0 ms 的一次性定时器，参数是 `{ didTimeout: false, timeRemaining() { return 50 } }`（`options.timeout` 不影响排序）；`cancelIdleCallback` 同 `clearTimeout`。`requestAnimationFrame` / `requestIdleCallback` 的回调不是函数时抛 `TypeError`（与浏览器一致）。`setInterval` 的周期至少 16 ms；`setTimeout` 延迟取 `max(0, delay)` 四舍五入，非有限值按 0；`setTimeout` / `setInterval` 回调不是函数（字符串代码）时不排队、返回 0（参考端不动态求值字符串）。待触发定时器超过 10000 个时抛 `QuotaExceededError`。
- `event.timeStamp` 是事件创建那一刻的 `performance.now()`（虚拟时钟）。`Math.random()` 是固定种子 `0x5eed_f1a5` 的 mulberry32（纯 32 位整数运算，各平台逐位相同）。
- 每触发一个回调后先跑完微任务与其它已就绪的任务（参考端每个回调是一次独立的求值）。动态插入的外链脚本执行完（`load` / `error`）之前不推进虚拟时钟。

浏览器有、引擎没有的真实时间来源，参考端取浏览器的**静止状态**，不改写页面（引擎缺的功能照实标红，不改参考）：

- **CSS 动画 / 过渡与 Web Animations**：每轮定时器结算后，对所有有限动画调用 `finish()`，取播完后的状态（含 `fill-mode`；作者的 `!important` 过渡同样播完）。是否出现过动画由捕获阶段的 `animationstart` / `transitionrun` 监听与 `Element.prototype.animate` 包装记录，不看取样那一刻是否还在播放。无限动画、暂停在中途的动画没有确定的静止状态，该用例判失败。
  引擎侧同语义（`crates/fl_script/src/anim.rs`、`anim_shim.js`）：动画时间线是虚拟时钟，动画建立即开始（没有 pending 阶段）；样式变更事件发生在每个宿主任务之后与强制样式刷新（`getComputedStyle`、几何查询、`getAnimations()`）时，据此建立 / 取消 CSS 动画、触发 CSS 过渡（属性值变化且可插值、combined duration > 0）。每轮定时器结算后进入静止阶段：有限、未暂停的动画 `finish()`（先兑现 `finished`、跑完微任务），再按合成顺序派发 `animationstart` / `animationend` / `animationcancel`、`transitionrun` / `transitionstart` / `transitionend` / `transitioncancel` 与 `finish` / `cancel`；DOM 有变化或出现新动画就再结算一轮，最多 8 轮。快照时仍有效果的动画（含暂停在起点的、无限的）写进 `<head>` 末尾的 `<meta name="fushi-layout-animations">`，排版引擎（`crates/fl_engine/src/animation/`）据此取样；无限动画取结算结束那一刻的虚拟时间。没有脚本的页面里，有限动画同样按播完的终态取样。
- **其它真实时间来源**（图片与字体加载、本地 `fetch` / `XMLHttpRequest`、`ResizeObserver`、`MessageChannel`、动画结束事件等）：等它们全部落定、再等两个真实帧；这期间页面只要有变化（DOM 变动、新动画、截止前新到期的定时器、新的外链脚本），就再结算一轮，直到一轮里什么都没变；8 轮仍未静止判失败。
- **子框架**：照常加载、渲染并执行脚本（iframe 照常触发 `load`），与主框架共用同一个虚拟时钟（同一条定时器队列、同一个 `Math.random` 序列；子框架的 `performance.now()` 从它的文档创建时刻算起）。取不到主框架时钟的跨源 / 不透明源子框架（`data:` URL、沙箱）用一个永不推进的独立时钟：脚本照常同步执行，时间停在起点，定时器不触发。引擎把 `<iframe>` 排成替换元素（默认对象尺寸 300×150、UA 样式 `border: 2px inset`，与 Chromium 相同，见格子 `dict-mdx/iframes`），但没有嵌套浏览上下文：子框架里的内容与脚本不渲染、不执行，这部分差异（L2 画面）照实标红。Chromium 端必须先开 `Runtime` 域：实测（Chromium 160）不开时新文档注入脚本不一定先于子框架脚本执行。
- **失败条件**：外网请求（Chromium 端拦截请求；WebKit 宿主把页面代理指向本地拒绝代理，逐条记录）、load 之后页面脚本发起的主框架跨文档导航（Chromium 端监听导航请求；WebKit 宿主取消并记录）。

参考端不用 CDP 虚拟时间（`Emulation.setVirtualTimePolicy`）：在 Chromium 160（chrome-headless-shell）实测暂停会冻结加载任务（导航前暂停或给预算都会卡住 `load`）、暂停期间 `document.fonts.ready` 不兑现且截图超时，而 `requestAnimationFrame` 与 CSS 动画时间线按真实帧推进、不受虚拟时间约束。

1. **初始状态（`load` 后）**：等 `load` 事件与上述稳定等待后导出 `<out>/<case>/<variant>.json`（`meta.variant = "<variant>"`）与 `.png`。初始态与没有声明步骤的用例走完全相同的路径，文件名、内容一致。
2. **第 `k` 步（`k = 1, 2, …`）**：执行第 `k` 个步骤，稳定等待后导出 `<out>/<case>/<variant>-step<k>.json`（`meta.variant = "<variant>-step<k>"`）与 `.png`。

任何一步失败（步骤非法、元素不存在或类型不符、字体回退、外网请求），该用例判失败且不写出任何状态的参考答案。参考端与引擎侧按完全相同的步骤顺序逐步导出，再用 `fl-conformance diff` 逐一比对。
