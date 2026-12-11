# 词典脚本引擎选型与 DOM 子集方案

本文档对应 Issue #18，记录 `crates/fl_script` 的 JS 引擎选型评估、Boa 与 QuickJS 的实测数据、词典用 DOM 子集实现清单及安全沙箱边界。文中数字都来自本仓库可复跑的基准（§2.1），不是引用值；没测的项明确标「未测」。

## 1. 引擎选型：Boa（`boa_engine 0.20`）vs QuickJS（`rquickjs 0.11`）

| 评估维度 | Boa（`boa_engine 0.20`） | QuickJS（`rquickjs 0.11`） |
|---|---|---|
| 实现语言与构建 | 纯 Rust，零 C 工具链 | C 引擎 + Rust 绑定，需要各端 C 编译器（本机 Windows x64 MSVC 目标实测可构建；iOS / Android 交叉编译**未测**） |
| `unsafe` 边界 | `fl_script` 全 crate 零 `unsafe`，满足 workspace `unsafe_code = "deny"` | 绑定层内部是 FFI；使用方代码可以不写 `unsafe`（基准 `tools/script-engine-bench` 即如此） |
| 许可证（本仓 `GPL-3.0-only`） | `MIT OR Unlicense`，兼容 | `MIT`，兼容 |
| Rust MSRV（本仓 `1.85`） | `0.20` 为 1.82，兼容；`0.21+` 需 1.88 | `0.11` 为 1.85，兼容 |
| 真实 jQuery 3.7.1 | **实测可加载运行**：min / slim 零修改通过 `ready`、`.addClass/.attr/.css`、`.on('click')`、`.toggle()`、`.html('<script>…')`（DOMEval），min 另通过 `.fadeIn(200)` 虚拟时钟动画（`real_jquery_3_7_1_runs_in_boa_dom_subset`）；未压缩版通过基准中的 `ready` + `.toggle()` | **实测可加载运行**：同一垫片、同一 Rust DOM 下 min / slim / 未压缩三版通过 `ready` + `.toggle()`（基准未覆盖动画与 DOMEval） |
| 冷启动 / 加载 jQuery / 内存 | 见 §2.1：加载 jQuery min **30.0 ms**，峰值堆 **6.5 MiB** | 见 §2.1：加载 jQuery min **9.6 ms**，峰值堆 **1.3 MiB** |
| 执行中断 | 无中断回调。`fl_script` 用「顶层让出预算 + 原生桥检查墙钟 + `fuzz` 特性的全局指令计数 + 宿主侧限时等待」组合实现（§4） | `JS_SetInterruptHandler`：任意位置（含回调、正则）可中断 |
| 内存上限 | **无**（无分配钩子）；只能限 `ArrayBuffer`（HostHooks）与 DOM 节点数 | `JS_SetMemoryLimit`：超限抛 `out of memory` |
| 深嵌套防护 | **无**：解析器、`JSON.stringify`、`Array.prototype.join` 递归无深度检查，release 下 4 千～7 千层之间的嵌套即栈溢出、**整个进程中止**（§2.2） | `JS_SetMaxStackSize`：同样输入抛 `RangeError: Maximum call stack size exceeded` |
| 正则灾难回溯 | `regress` 不可中断；`fl_script` 只能让宿主按时拿回控制权，失控线程在后台跑完才释放 | 可被中断回调打断 |

### 选型结论（待 Maintainer 在 #18 裁定）

- **Boa 能跑通词典脚本与 jQuery**，加载 jQuery 约 30 ms、点击交互约 1 ms，满足查词弹窗响应预算；纯 Rust、零 `unsafe`、单一 `cargo build` 覆盖五端，这是起步选 Boa 的理由，仍然成立。
- **但 Boa 0.20 的沙箱能力有引擎层缺口**，`fl_script` 在不改引擎的前提下补不上：恶意词典可以用约 7 千层嵌套的数组字面量 / `JSON.stringify` / `String(嵌套数组)` 让整个进程栈溢出中止；JS 堆没有上限；正则回溯不可中断。QuickJS 对这几项都有原生防护（§2.2 实测）。
- QuickJS 加载 jQuery 快约 3 倍、峰值堆约为 1/5，代价是 C 工具链与 FFI 边界。
- 因此：若「恶意词典不能让 App 崩溃」是硬性要求，应选 QuickJS，或给 Boa 上游补深度检查后再用；若接受这一风险（词典来源可信），Boa 可以继续作为起步实现。`ScriptSession` 的对外接口与引擎无关（`tools/script-engine-bench` 已用同一垫片、同一 Rust DOM 跑通 QuickJS），换后端不改 DOM API。

## 2. 实测

### 2.1 jQuery 3.7.1 加载与交互基准

方法：`tools/script-engine-bench`（独立 Cargo workspace，不进仓库默认构建；jQuery 不入库，需自备）。两个引擎跑**同一份** `crates/fl_script/src/dom_shim.js`、**同一个** Rust DOM（`fl_script::dom::ScriptDom`）、同一段 HTML 与操作：

- 裸引擎冷启动：Boa `Context::default()`；QuickJS `Runtime` + `Context::full`。
- 引擎 + DOM 垫片初始化：Boa 为 `ScriptSession::new`（含工作线程启动、HTML 解析、垫片安装及全部沙箱设置）；QuickJS 为建运行时 + 解析 HTML + 安装同名原生桥 + 执行垫片。
- 加载 jQuery：执行整个 jQuery 源码。ready：绑定 `$(document).ready` 处理器（`.addClass/.attr/.css/.on`）+ 派发 `DOMContentLoaded`/`load` + 结算定时器。点击：宿主点击 `#btn` 触发 `$('#panel').toggle()`，结束后校验 `#panel` 计算样式为 `block`。
- 内存：计数型全局分配器（`peak_alloc`）；QuickJS 用 `RustAllocator` 让 C 侧分配也走同一分配器，两边口径一致。「峰值」为初始化到点击结束期间的峰值增量，「常驻」为点击结束时仍占用的增量。
- 每项 15 轮取中位数，先预热一轮。环境：Windows 11 x64，Intel i5-12600KF，32 GB，`--release`，rustc 1.96.0。

```sh
cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- <jquery-3.7.1.min.js> 15
cargo run --release --manifest-path tools/script-engine-bench/Cargo.toml -- --probe
```

| jQuery 文件 | 引擎 | 裸引擎冷启动 ms | 引擎+DOM 垫片初始化 ms | 加载 jQuery ms | ready+生命周期 ms | 点击 `.toggle()` ms | 峰值堆 MiB | 常驻堆 MiB |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `jquery-3.7.1.min.js`（87 533 B，sha256 `fc9a93dd…0b1a`） | Boa | 0.45 | 5.14 | 30.02 | 2.49 | 1.24 | 6.52 | 6.33 |
| | QuickJS | 0.22 | 1.89 | 9.64 | 0.40 | 0.34 | 1.32 | 1.03 |
| `jquery-3.7.1.slim.min.js`（70 264 B） | Boa | 0.47 | 5.08 | 24.76 | 2.40 | 1.19 | 5.87 | 5.50 |
| | QuickJS | 0.24 | 1.89 | 8.02 | 0.41 | 0.34 | 1.11 | 0.93 |
| `jquery-3.7.1.js`（未压缩，285 314 B） | Boa | 0.46 | 4.99 | 35.58 | 2.77 | 1.97 | 7.30 | 6.36 |
| | QuickJS | 0.23 | 1.95 | 11.21 | 0.41 | 0.34 | 2.04 | 1.28 |

补充（同一基准输出）：

- Boa 跑完「垫片初始化 + 加载 jQuery min + ready + 点击」所需的最小指令预算约 **8.3 万条**（二分测得），默认会话预算 1 亿条约为其 1200 倍。
- 1 亿条默认预算被 `function f(){for(…1e6…){}} for(;;) f()` 耗尽用时 **0.87 s**（release），即被宿主丢弃的失控线程最多再占用约 1 秒 CPU（正则回溯除外，见 §2.2）。
- 未测：移动端（iOS / Android）上的数字、QuickJS 交叉编译、两引擎在 Fushi 真实词典语料上的表现。

### 2.2 沙箱能力探针

每个探针在独立子进程里执行（进程崩溃也能记录）。Boa 为 `fl_script` 默认配置（墙钟 2 s、64 MiB 工作线程栈）；QuickJS 跑在 8 MiB 栈的专属线程上，开启内存上限 64 MiB、JS 栈上限 1 MiB、2 s 中断回调。

| 探针 | Boa 0.20（`fl_script`） | QuickJS |
|---|---|---|
| `for(;;){}` | 单帧循环上限中断（0.14 s），会话可继续用 | 中断回调打断（2.00 s） |
| 循环里反复调用含循环的函数 | 指令预算耗尽，会话作废（0.82 s） | 中断（2.00 s） |
| `/^(a+)+$/.test('a'.repeat(30)+'b')` | 宿主 2.2 s 拿回控制权、会话作废；**后台线程继续回溯直到结束** | 中断（2.00 s） |
| `'x'.repeat(2**28)` | 宿主 2.2 s 拿回控制权、会话作废；**约 512 MiB 分配不受限** | `out of memory`（立即） |
| 源码数组嵌套 1 万层 | **进程崩溃：栈溢出** | `RangeError`（立即） |
| 源码数组嵌套 10 万层 | **进程崩溃：栈溢出** | `RangeError`（立即） |
| `JSON.stringify` 10 万层 | **进程崩溃：栈溢出** | `RangeError` |
| `String(嵌套数组)` 10 万层 | **进程崩溃：栈溢出** | `RangeError` |

另测：Boa 源码数组嵌套在 release / 64 MiB 栈下 4 000 层通过、7 000 层溢出；debug 构建 1 000 层即溢出。

## 3. 词典用 DOM 子集清单与实现顺序

### 第一阶段（已在 `crates/fl_script` 实现）

1. **HTML5 DOM 与节点身份**：`html5ever` 文档与片段（`innerHTML`）解析、`outerHTML` / 整页序列化（属性保留书写顺序）、`Node` / `Element` / `HTMLElement` / `Document` / `DocumentFragment` / `Text` / `Comment` 原型链与按 `NodeId` 缓存的包装对象身份一致性（支持 jQuery `expando` 数据挂载）。所有树遍历、序列化、克隆都是显式栈迭代。
2. **查询与选择器**：`getElementById`、`getElementsByTagName`、`getElementsByClassName`、`querySelector`、`querySelectorAll`、`matches`、`closest`、`compareDocumentPosition`；选择器覆盖标签、`*`、`#id`、`.class`、全部属性操作符（`=`/`~=`/`|=`/`^=`/`$=`/`*=`）、组合器（` `、`>`、`+`、`~`）、逗号列表与 `:first-child`/`:last-child`/`:only-child`/`:empty`/`:root`/`:nth-child`/`:not`/`:checked`/`:disabled`/`:enabled`。未实现的伪类（含出现在 `:not()` 里的，如 jQuery 扩展 `:visible`）一律抛 `SyntaxError`，jQuery 据此回退到 Sizzle。
3. **节点与属性变更**：`createElement`、`createTextNode`、`createComment`、`createDocumentFragment`、`document.implementation.createHTMLDocument`、`appendChild`、`insertBefore`、`removeChild`、`replaceChild`、`remove`、`cloneNode`、`textContent`、`innerHTML`、`getAttribute`/`setAttribute`/`removeAttribute`/`hasAttribute`、`dataset`、`classList`、`style`（camelCase / kebab-case `Proxy` 同步到 `style="..."`）。插入按 DOM 规范做 pre-insert 校验：成环、非法父节点抛 `HierarchyRequestError`，参考节点不是子节点抛 `NotFoundError`（`DOMException`）。
4. **脚本执行**：文档 `<script>` 按序执行，单个脚本报错或 `src` 缺失只记入 `ScriptReport.errors`，不影响后续脚本与 `DOMContentLoaded` / `load` / 定时器；动态插入并连入文档的内联 `<script>` 同步执行（jQuery DOMEval 依赖此行为），外链脚本按异步脚本在下一次定时器结算时执行；`innerHTML` 插入的脚本按规范永不执行。
5. **事件与生命周期**：`addEventListener` / `removeEventListener` / `dispatchEvent`（捕获 + 目标 + 冒泡、`stopPropagation`、`stopImmediatePropagation`、`preventDefault`）、`click()`、`DOMContentLoaded`、`load`、`document.readyState`。监听器 / 定时器回调抛错只上报，不打断后续监听器。
6. **样式与几何查询**：`window.getComputedStyle`（UA 默认显示值 + 文档 `<style>` + 行内 `style`，按「普通 < 行内 < 样式表 `!important` < 行内 `!important`」分层、层内按选择器特异性再按书写顺序级联）、`getBoundingClientRect` / `getClientRects` / `offsetWidth` / `offsetHeight`（未挂树或祖先 `display: none` 返回 0×0，满足 jQuery `:visible` / `.toggle()`）。
7. **确定性**：`setTimeout` / `setInterval` / `requestAnimationFrame` 走虚拟时钟，由 `ScriptSession::settle_timers()` 推进、零真实睡眠；`Date.now()` / `new Date()` 取虚拟时钟、时区固定 UTC（Boa `HostHooks`）；`Math.random` 为固定种子（`ScriptConfig::random_seed`）的 mulberry32。

### 第二阶段（与排版引擎联调）

1. 将 `getBoundingClientRect` / `getClientRects` / `offsetWidth` / `offsetHeight` 桥接到 `fl_engine` 真实布局结果，支持依赖精确几何尺寸的词典图表脚本（如 NLT 频度条形图）。
2. 扩展 `getComputedStyle` 接入完整级联引擎（含 `var(--*)` 与 `@media` / 主题类、继承）。
3. 补齐表单控件动态状态（`<input>` / `<select>` / `change` 事件，用于 OALDPE 等词典设置面板）。

## 4. 安全边界（与实现一一对应）

### 已实现

- **严格无网络**：全局环境不暴露 `fetch`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`importScripts`。
- **本地脚本路径**：`<script src>` 先做纯字符串校验，**在访问文件系统之前**拒绝任何协议（`http:`、`file:`、`data:` 等）、`//` 与 `\\` 开头（UNC / 网络路径）、盘符与带 `:` 的路径（含 NTFS 备用流）、绝对路径、Windows 设备名（`CON`、`NUL`、`COM1` 等）、以 `.` 或空格结尾的段，以及越出根目录的 `..`；通过后才 `canonicalize` 并再次确认（解析符号链接后）仍在 `allowed_script_root` 内。查询串 / 片段会被去掉；文件大小受 `max_script_bytes` 限制。
- **原生桥私有**：`dom_shim.js` 求值得到一个初始化函数，Rust 以 `(globalThis, 原生桥, 选项)` 调用一次；原生桥只存在于垫片闭包内，脚本取不到（不存在 `__fl_dom` / `__fl_internal` 全局）。原生函数对每个节点 ID 做越界校验，垫片只接受自己创建的节点包装（`_id` 不可写），伪造对象抛 `TypeError`。
- **宿主入口不可篡改**：生命周期事件、点击、定时器的入口是垫片返回给 Rust 的函数引用，不挂在任何全局对象上，并只使用初始化时捕获的原始 `dispatchEvent`。`ScriptSession::click` 的选择器匹配在 Rust 侧完成，脚本改写原型不影响「是否命中」的结果。
- **宿主协议只来自用户点击**：`entry://` / `sound://`（协议名大小写不敏感，去首尾空白与内部制表 / 换行）只在 `ScriptSession::click` 驱动的点击派发期间、事件未被 `preventDefault()` 时记录为 `HostAction`；每次点击最多 1 个，总量受 `max_host_actions` 限制。脚本加载期的 `location.href = 'entry://…'`、脚本自己调用的 `el.click()` 都被忽略。
- **执行时间**：每个 `ScriptSession` 拥有一个专属工作线程（栈 `worker_stack_size`，默认 64 MiB），Boa `Context` 与 DOM 都在其中。每次宿主调用按 `call_time_limit`（默认 2 s）限时：
  - 顶层脚本用 `Script::evaluate_async_with_budget` 执行，每 4096 指令成本让出一次并检查墙钟，超时立即丢弃执行；
  - 所有原生桥调用先检查墙钟，超时抛不可被 `catch` 的错误；
  - Boa 的 `fuzz` 特性提供 `Context` 级字节码指令计数（同步 / 异步、原生回调内外都递减），`instruction_budget`（默认 1 亿条，release 约 0.9 s 纯计算）是会话生命周期内的硬上限，耗尽后会话作废；
  - 宿主侧按 `call_time_limit + 200 ms` 限时等待应答，超时即通知取消并丢弃工作线程，会话作废，宿主立即拿回控制权；
  - 另保留 Boa `RuntimeLimits`：单帧单循环迭代上限（默认 500 万）与调用深度上限（默认 512）。
- **资源上限**：DOM 节点总数 `max_dom_nodes`（默认 20 万，含初始文档）、脚本插入后的嵌套深度 `max_dom_depth`（默认 512），超限抛 `QuotaExceededError`；单个 `ArrayBuffer` 上限 `max_array_buffer_bytes`（默认 16 MiB）；`:not()` 嵌套最多 32 层。

### 已知缺口（Boa 0.20 引擎层，`fl_script` 无法在不改引擎的前提下补上）

- **深嵌套导致进程中止**：Boa 解析器、`JSON.stringify`、`Array.prototype.join` / `toString` 按嵌套深度递归且不检查栈，release 下 4 千～7 千层之间即栈溢出，Rust 运行时会中止整个进程（§2.2）。加大工作线程栈只能推迟阈值。要彻底防护需要 Boa 增加栈深度检查，或换 QuickJS（有 `JS_SetMaxStackSize`）。
- **JS 堆无上限**：Boa 没有分配钩子，`'x'.repeat(2**28)` 这类单条指令的大分配无法拦截，只能靠指令预算间接限制分配循环。
- **正则回溯不可中断**：`regress` 内部没有让出点。宿主会按时拿回控制权并作废会话，但被丢弃的线程会在后台继续运行到回溯结束。
- **被丢弃线程的善后**：超时后工作线程只会在下一个让出点 / 原生桥调用 / 指令预算耗尽时退出；在此之前它仍占用 CPU 与内存。
