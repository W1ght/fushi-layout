# 脚本用例交互步骤声明规范

> **状态：定稿（2026-12-11 由 W1ght 裁定）。** 本格式与 `meta.variant` 的 `-step<k>` 步号后缀属于公共契约（Issue #19，`contract` 标签）；之后的修改按 [GOVERNANCE.md](../GOVERNANCE.md) 合并规则走公共契约变更流程。参考端已按本文实现，引擎侧按本文对接。

本文件定义带脚本用例（如词典条目中的译文开关、折叠面板、标签切换）的交互步骤声明与逐步 L1/L2 导出格式。参考端由 `conformance/reference/extract.mjs` 逐步执行（解析与执行逻辑在 `steps.mjs`），引擎侧按同一顺序执行。

本规范不改变 `fl-tree/1` 的字段结构，只约定 `meta.variant` 的步号后缀（已写进 `crates/fl_tree` 的 `DumpMeta::variant` 文档），因此不升 `SCHEMA`。

## 声明格式

在用例 HTML 的 `<head>` 或 `<body>` 中放置 `type="application/fl-steps"` 的 `<script>`（浏览器不会把它当 JS 执行；`fl-tree/2` 本来就不导出 `<script>` 内的文本）：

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
- **`scroll` 事件**（HTML「更新渲染」的 run the scroll steps，2026-12 由维护者决定纳入虚拟时钟）：脚本经 `scrollTop` / `scrollLeft` / `scrollTo` / `scroll` / `scrollBy`（元素与 `window`）让滚动位置真正改变时，把目标（元素；视口滚动时为 `Document`）记进待派发列表，同一目标只记一次。「下一帧」是最早触发的 `requestAnimationFrame` 回调：触发它之前先按记录顺序派发全部待派发的 `scroll`；没有待触发的 rAF 时，由记录时注册的一个 16 ms 一次性定时器（与普通定时器同一队列、同一序号空间、计入 256 次上限）派发。元素上的 `scroll` 不冒泡，`Document` 上的冒泡到 `window`；派发前先取出整张列表，监听器里再滚动的留到再下一帧。浏览器按真实帧异步派发的原生 `scroll` 事件，参考端在 `window` 的捕获阶段截下（先于页面脚本安装的监听器 `stopImmediatePropagation`），页面只看到虚拟时钟里派发的事件（`isTrusted` 为假，与引擎相同）；`scrollIntoView`、聚焦、锚点跳转与布局变化引起的滚动不产生 `scroll` 事件（引擎不建模）。格子 `dict-mdx/dom-api`（`dom-api-scroll-events.html`）。
- `event.timeStamp` 是事件创建那一刻的 `performance.now()`（虚拟时钟）。`Math.random()` 是固定种子 `0x5eed_f1a5` 的 mulberry32（纯 32 位整数运算，各平台逐位相同）。
- 每触发一个回调后先跑完微任务与其它已就绪的任务（参考端每个回调是一次独立的求值）。动态插入的外链脚本执行完（`load` / `error`）之前不推进虚拟时钟。

浏览器有、引擎没有的真实时间来源，参考端取浏览器的**静止状态**，不改写页面（引擎缺的功能照实标红，不改参考）：

- **CSS 动画 / 过渡与 Web Animations**：每轮定时器结算后，对所有有限动画调用 `finish()`，取播完后的状态（含 `fill-mode`；作者的 `!important` 过渡同样播完）。是否出现过动画由捕获阶段的 `animationstart` / `transitionrun` 监听与 `Element.prototype.animate` 包装记录，不看取样那一刻是否还在播放。无限动画、暂停在中途的动画没有确定的静止状态，该用例判失败。
  引擎侧同语义（`crates/fl_script/src/anim.rs`、`anim_shim.js`）：动画时间线是虚拟时钟，动画建立即开始（没有 pending 阶段）；样式变更事件发生在每个宿主任务之后与强制样式刷新（`getComputedStyle`、几何查询、`getAnimations()`）时，据此建立 / 取消 CSS 动画、触发 CSS 过渡（属性值变化且可插值、combined duration > 0）。每轮定时器结算后进入静止阶段：有限、未暂停的动画 `finish()`（先兑现 `finished`、跑完微任务），再按合成顺序派发 `animationstart` / `animationend` / `animationcancel`、`transitionrun` / `transitionstart` / `transitionend` / `transitioncancel` 与 `finish` / `cancel`；DOM 有变化、出现新动画、有新的外链脚本或（未达次数上限时）截止前仍有到期的定时器，就再结算一轮，最多 8 轮，仍未静止记一条脚本错误。单个会话（`ScriptSession::settle_timers`）与共用时钟的一组框架（`fl_script::settle_frames`，快照走这条）是同一个结算流程（`runtime.rs` 的 `settle`）：每轮先在全部框架间触发定时器，再逐个框架做静止阶段（`ScriptSession::rest`），截止时刻与次数上限在各轮间共用。快照时仍有效果的动画（含暂停在起点的、无限的）写进 `<head>` 末尾的快照标记 `<meta name="fushi-layout-animations-<后缀>">`（序列化遍历到 `<head>` 结束标签时写入；名字带进程级随机后缀 `fl_script::reserved_name`，页面自写的同名 `<meta>` 与无脚本的静态页都伪造不了它），排版引擎（`crates/fl_engine/src/animation/`）据此取样；无限动画取结算结束那一刻的虚拟时间。没有脚本的页面里，有限动画同样按播完的终态取样。
- **其它真实时间来源**（图片与字体加载、本地 `fetch` / `XMLHttpRequest`、`ResizeObserver`、`MessageChannel`、动画结束事件等）：等它们全部落定、再等两个真实帧；这期间页面只要有变化（DOM 变动、新动画、截止前新到期的定时器、新的外链脚本），就再结算一轮，直到一轮里什么都没变；8 轮仍未静止判失败。
- **子框架**：照常加载、渲染并执行脚本（iframe 照常触发 `load`），与主框架共用同一个虚拟时钟（同一条定时器队列、同一个 `Math.random` 序列；子框架的 `performance.now()` 从它的文档创建时刻算起）。取不到主框架时钟的跨源 / 不透明源子框架（`data:` URL、沙箱）用一个永不推进的独立时钟：脚本照常同步执行，时间停在起点，定时器不触发。引擎把 `<iframe>` 排成替换元素（默认对象尺寸 300×150、UA 样式 `border: 2px inset`，与 Chromium 相同，见格子 `dict-mdx/iframes`），并为 srcdoc、空白与同源本地文件 `src` 建立嵌套浏览上下文（格子 `dict-mdx/iframe-content`）：子文档以 iframe 内容盒为视口独立排版，绘进内容盒并按内圆角裁剪，祖先与 iframe 自身的变换（缩放、镜像、旋转、斜切、`matrix()`）作用在整个嵌入内容上，裁剪随之变换；同一文件 URL（忽略片段）在从父框架到主框架的祖先链里至多出现一次（Blink `NavigationRequest::IsSelfReferentialURL`，主文档计入）；带脚本时由 `crates/fl_engine/src/scripted.rs` 按上述语义加载（先执行子文档脚本与 `DOMContentLoaded`，加载孙框架，再派发子文档 `load` 与 iframe 元素上的 `load`，父文档的 `load` 等已插入的子框架都加载完），同源框架共用 `fl_script::SharedClock`，定时器与消息由 `fl_script::settle_frames` 跨框架按（到期时刻, 全局排队序号）结算。远程 URL 与无法读取的文档按 Chromium 的加载失败处理（空白内容盒）。L1 只提取主文档，子文档只经 L2 画面比对。Chromium 端必须先开 `Runtime` 域：实测（Chromium 160）不开时新文档注入脚本不一定先于子框架脚本执行。
  - **框架之间的对象访问**：一页的全部框架共用主框架的脚本工作线程与 QuickJS 运行时，每个框架是一个 realm（`ScriptSession::open_frame`），同源框架之间直接交换对象（`window.parent` / `top` / `frames` / `frameElement` / `iframe.contentWindow` / `contentDocument`）。源按 HTML「确定源」：srcdoc 与 `about:blank` 继承父文档，本地文件互相同源（参考端开了文件互访），`data:` 与不带 `allow-same-origin` 的沙箱是新的不透明源。跨源时 `contentDocument` 为 `null`，窗口代理只暴露跨源可见属性（`window` / `self` / `parent` / `top` / `frames` / `length` / `closed` / `opener` / `location` / `postMessage` / `close` / `blur` / `focus` 与下标），其余属性的读写抛 `SecurityError`。未建模：iframe 插入后到宿主加载它之前的初始 `about:blank` 文档（这段时间 `contentWindow` 为 `null`）、跨源 `location` 的写入、`postMessage` 的 transfer 列表（非空即 `DataCloneError`）。
  - **postMessage**：消息是目标窗口事件循环里的任务，排进共享虚拟时钟：到期时刻是发送那一刻的虚拟时间，排队序号在发送时取，`settle_frames` 按（到期时刻, 排队序号）把消息与定时器交错执行。排队序号与页面看到的定时器 id 分开计数：定时器注册同时消耗两者，发送消息只消耗排队序号（`SharedClock::take_seq`），所以发消息、读取 `postMessage` 都不改变 `setTimeout` / `setInterval` 返回的 id；实参里注册的定时器排在这条消息之前（实参先求值），先取出后调用（`bind`、另存引用）与直接调用排在同一位置。数据按结构化克隆复制（发送方序列化、目标 realm 反序列化），反序列化失败派发 `messageerror`。`event.source` 是来源窗口（经跨源代理发送时取代理所在 realm，否则取当前任务所在 realm），`event.origin` 是来源文档源的序列化（本地文件 `file://`，不透明源 `null`）。目标是冻结时钟的框架（不透明源）时消息永不投递，与「定时器不触发」一致；目标文档不再完全活跃（承载它的 iframe 已移出文档，或其祖先如此）时消息不投递、也不抛异常，这类框架已排队的定时器与消息同样丢弃（HTML 只执行完全活跃文档的任务；`AgentState::fully_active`）。参考端（`conformance/reference/script_clock.mjs`）不包装 `postMessage`：浏览器按调用时的 incumbent realm 定 `event.source`（V8 取栈顶 JS 帧，JSC 取原生 `postMessage` 下面紧挨的一帧），调用方与原生函数之间夹任何属于目标窗口的帧——包装函数、`Proxy` 陷阱、JSC 里 JS 实现的 `Reflect.apply`——来源都会变成目标窗口自己（实测 CfT 158 与 WebKit）；改成实例访问器虽不留帧，却只能在属性读取时（实参求值之前）动作，先取出后调用、实参里注册定时器、只读不调都会与发送时取号错位。所以参考端只在接收侧还原顺序：每注册一个定时器，同步给每个同源窗口发一个位置标记（携带定时器 id）；同一事件循环的 posted message 任务按入队顺序送达，目标窗口在捕获阶段截下浏览器投递的 `message`，按（到达时的虚拟时间, 最近一个位置标记的 id, 到达序）排进虚拟队列（定时器的键为（到期时刻, id, 0）），到期时重新派发同样字段的 `MessageEvent`。这与引擎的（到期时刻, 排队序号）是同一个全序；发往不同目标、中间没有注册定时器的两条消息按到达先后（同一事件循环跨框架同样先进先出）。驱动每次选下一个任务前、每轮静止检查前都先冲刷：给每个同源窗口发一个冲刷标记并等它到达，此前发出的消息由此都已入队，到达时刻的虚拟时间即发送时刻的；不再活跃的窗口收不到标记，逐帧复查后不再等待；只等已确认能收到标记的窗口（安装时钟时给自己发一个问候标记，到达后才计入；禁用脚本的同源沙箱文档不执行任何监听器，永远收不到）。格子 `dict-mdx/iframe-content`、`dict-mdx/script-clock`（`iframe-post-message.html`、`iframe-frames-access.html`、`iframe-post-message-removed.html`、`script-clock-post-message-held.html`、`script-clock-post-message-argument-timer.html`、`script-clock-post-message-read-only.html`）。
  - **内联事件处理器属性**：`on*` 内容属性按 HTML「事件处理器」语义编译：属性文本是函数体，参数 `event`（`window.onerror` 为五个参数），`this` 是元素，作用域链依次是元素、表单所有者、文档；语法错误报告为脚本错误、处理器取 `null`。解析器带来的属性在该目标第一次派发时登记、排在已有监听器之前，之后 `setAttribute` / IDL 赋值改写原位的处理器、不改顺序，赋 `null` 或移除属性即撤掉。返回 `false` 取消可取消事件（`onerror` 返回 `true` 取消）。`body` / `frameset` 上的 `onload`、`onerror`、`onmessage` 等窗口事件处理器归 `window`。文档禁用脚本（沙箱）时属性不产生处理器。格子 `dict-mdx/iframe-content`（`iframe-event-handler-attributes.html`）。
  - **sandbox**：解析 HTML 规定的全部标记（ASCII 大小写不敏感、未知标记忽略），子框架的标志与父框架已有的限制取并集（`fl_engine::subframe::Sandbox`）。有可观察效果的是 `allow-scripts`（缺它时文档禁用脚本：`<script>` 不执行、内联处理器不编译、`<noscript>` 的内容按标记解析并显示；文档的 DOM 照常建立，同源父框架仍可经 `contentDocument` 读写）与 `allow-same-origin`（缺它时是新的不透明源）；表单、模态框、弹窗、顶层导航、指针锁定、下载等标志约束的能力引擎本身不提供，只解析与继承。参考端以 `--disable-site-isolation-trials --disable-features=IsolateSandboxedIframes,…` 启动，让沙箱子框架留在页面进程里：Chromium 默认把沙箱子框架放进独立进程（OOPIF），页面会话的注入脚本、请求拦截与设备像素比模拟都不作用于它，DPR 模拟下截图错位；提取时另有守卫，页面会话自动附加到 `iframe` 类型的子目标即判失败。格子 `dict-mdx/iframe-content`（`iframe-sandbox-tokens.html`）。
  - **`loading=lazy`**：Chromium 只对 http(s) 地址延迟加载 iframe（`HTMLFrameOwnerElement` 的延迟加载判断要求 URL 属于 HTTP 家族）；引擎能加载的来源（srcdoc、空白、`data:`、本地文件）因此一律立即加载，结果与视口、滚动位置无关，参考端取样不滚动（`fl_engine::subframe::lazy_load_deferred`）。格子 `dict-mdx/iframe-content`（`iframe-lazy-loading.html`）。
- **失败条件**：外网请求（Chromium 端拦截请求；WebKit 宿主把页面代理指向本地拒绝代理，逐条记录）、load 之后页面脚本发起的主框架跨文档导航（Chromium 端监听导航请求；WebKit 宿主取消并记录）。

参考端不用 CDP 虚拟时间（`Emulation.setVirtualTimePolicy`）：在 Chromium 160（chrome-headless-shell）实测暂停会冻结加载任务（导航前暂停或给预算都会卡住 `load`）、暂停期间 `document.fonts.ready` 不兑现且截图超时，而 `requestAnimationFrame` 与 CSS 动画时间线按真实帧推进、不受虚拟时间约束。

1. **初始状态（`load` 后）**：等 `load` 事件与上述稳定等待后导出 `<out>/<case>/<variant>.json`（`meta.variant = "<variant>"`）与 `.png`。初始态与没有声明步骤的用例走完全相同的路径，文件名、内容一致。
2. **第 `k` 步（`k = 1, 2, …`）**：执行第 `k` 个步骤，稳定等待后导出 `<out>/<case>/<variant>-step<k>.json`（`meta.variant = "<variant>-step<k>"`）与 `.png`。

任何一步失败（步骤非法、元素不存在或类型不符、字体回退、外网请求），该用例判失败且不写出任何状态的参考答案。参考端与引擎侧按完全相同的步骤顺序逐步导出，再用 `fl-conformance diff` 逐一比对。
