# 词典脚本引擎选型与 DOM 子集方案

本文档对应 Issue #18，记录 `crates/fl_script` 的 JS 引擎选型评估、真实上游 jQuery 3.7.1 实测结果、词典用 DOM 子集实现清单及安全沙箱边界。

## 1. 引擎选型：Boa（`boa_engine`）vs QuickJS（`rquickjs`）

| 评估维度 | Boa（`boa_engine 0.20`） | QuickJS（`rquickjs 0.11`） |
|---|---|---|
| 实现语言与构建 | 纯 Rust，零 C/C++ 工具链；天然覆盖 Fushi 五端（Windows / macOS / Linux / iOS / Android）交叉编译 | C 引擎 + Rust FFI 绑定，需五端 C 编译器与交叉 sysroot |
| `unsafe` 边界 | 通过 `Context::insert_data(u64)` + `NativeFunction::from_fn_ptr`，全 crate **零 `unsafe`**，直接满足 workspace `unsafe_code = "deny"` | FFI 绑定与底层 C 内存管理天然跨越 `unsafe` 边界 |
| 许可证兼容（本仓 `GPL-3.0-only`） | `MIT OR Unlicense`（完全兼容 GPL-3.0） | `MIT`（完全兼容 GPL-3.0） |
| Rust MSRV（本仓 `1.85`） | `0.20` MSRV = `1.82`（兼容）；`0.21+` 需 `1.88` | `0.11` MSRV = `1.85`（兼容） |
| 真实 jQuery 3.7.1 兼容度 | **已实测通过**（`jquery-3.7.1.slim.min.js` 与完整版 `jquery-3.7.1.min.js` 均零修改加载并跑通 `ready` / `.toggle()` / `.addClass()` / `.on('click')` / `.css()` / `.fadeIn(200)`） | 兼容（ES2020 完整） |
| 实测启动与执行延迟（Windows x64 `--release`） | 见下节实测表：引擎+DOM 垫片冷启动 **7.6–9.1 ms**，加载 jQuery 3.7.1 **34.5–35.3 ms**，点击切换 **1.8–2.6 ms** | 典型冷启动 ~1–2 ms、加载 jQuery ~8–12 ms（C 引擎执行更快） |
| 已知坑点 | 实测发现 `boa_gc 0.20` 在 `WeakMap` 存在循环引用时会触发 ephemeron 追踪 OOM；垫片已改用 `Map` 规避，后续升 workspace MSRV 至 1.88+ 可升级 `boa_engine 0.22` | 需在 C 层维护每平台内存限制与中断回调，且跨平台打包复杂度高 |

### 选型结论

**起步阶段采用纯 Rust `boa_engine 0.20`（零 `unsafe`、单 `cargo build` 跨五端、实测完整 jQuery 3.7.1 加载 + 交互在 45 ms 内完成，满足查词弹窗响应预算）**。同时将 `ScriptSession` 对外接口与底层引擎解耦，若未来超重型 MDX 脚本在移动端出现冷启动瓶颈，可在不改 DOM API 与契约的前提下引入 `rquickjs` 作为可选后端。

## 2. 真实 jQuery 3.7.1 实测基准（`crates/fl_script`）

在 Windows x64（`cargo test -p fl_script --release`）上对未修改的上游 MIT 版 jQuery 3.7.1 执行完整加载 + `$(document).ready` + `.addClass()` + `.attr()` + `.css()` + `.on('click')` + `.toggle()`（覆盖 CSS `.panel { display: none; }` 切换）及 `.fadeIn(200)` 虚拟时钟动画结算：

| 样本 | 文件大小 | 引擎+DOM 初始化 | 加载 jQuery | `ready` 绑定 | 点击 `.toggle()` | 动画结算 |
|---|---:|---:|---:|---:|---:|---|
| `jquery-3.7.1.slim.min.js` | 70.3 KB | 7.59 ms | 34.50 ms | 3.06 ms | 1.78 ms | — |
| `jquery-3.7.1.min.js`（完整版） | 87.5 KB | 9.08 ms | 35.34 ms | 3.74 ms | 2.56 ms | `.fadeIn(200)` 确定性结算至 `display: block` |

（debug 模式下全部 4 组测试含两套 jQuery 合计耗时 0.76 s。）

## 3. 词典用 DOM 子集清单与实现顺序

### 第一阶段（已在 `crates/fl_script` 实现）

1. **HTML5 DOM 与节点身份**：`html5ever` 文档与片段（`innerHTML`）解析、`outerHTML` / 整页序列化、`Node` / `Element` / `HTMLElement` / `Document` / `DocumentFragment` / `Text` / `Comment` 原型链与按 `NodeId` 缓存的包装对象身份一致性（支持 jQuery `expando` 数据挂载）。
2. **查询与选择器**：`getElementById`、`getElementsByTagName`、`getElementsByClassName`、`querySelector`、`querySelectorAll`、`matches`、`closest`、`compareDocumentPosition`；选择器覆盖标签、`*`、`#id`、`.class`、全部属性操作符（`=`/`~=`/`|=`/`^=`/`$=`/`*=`）、组合器（` `、`>`、`+`、`~`）、逗号列表与 `:first-child`/`:last-child`/`:only-child`/`:empty`/`:root`/`:nth-child`/`:not`/`:checked`/`:disabled`/`:enabled`。
3. **节点与属性变更**：`createElement`、`createTextNode`、`createComment`、`createDocumentFragment`、`document.implementation.createHTMLDocument`、`appendChild`、`insertBefore`、`removeChild`、`replaceChild`、`remove`、`cloneNode`、`textContent`、`innerHTML`、`getAttribute`/`setAttribute`/`removeAttribute`/`hasAttribute`、`dataset`、`classList`（`add`/`remove`/`toggle`/`contains`/`replace`）、`style`（camelCase / kebab-case `Proxy` 同步到 `style="..."`）。
4. **事件与生命周期**：`addEventListener` / `removeEventListener` / `dispatchEvent`（捕获 + 目标 + 冒泡、`stopPropagation`、`stopImmediatePropagation`、`preventDefault`）、`click()`、`DOMContentLoaded`、`load`、`document.readyState`。
5. **样式与几何查询**：`window.getComputedStyle`（合并 UA 默认显示值、文档 `<style>` 与行内 `style`）、`getBoundingClientRect` / `getClientRects` / `offsetWidth` / `offsetHeight`（未挂树或祖先 `display: none` 返回 0×0，满足 jQuery `:visible` / `.toggle()`）。
6. **虚拟时钟定时器**：`setTimeout` / `clearTimeout` / `setInterval` / `clearInterval` / `requestAnimationFrame` / `cancelAnimationFrame` 与同步的 `Date.now()`，由 `ScriptSession::settle_timers()` 确定性推进至稳定态，零真实睡眠。

### 第二阶段（与排版引擎联调）

1. 将 `getBoundingClientRect` / `getClientRects` / `offsetWidth` / `offsetHeight` 桥接到 `fl_engine` 真实布局结果，支持依赖精确几何尺寸的词典图表脚本（如 NLT 频度条形图）。
2. 扩展 `getComputedStyle` 接入完整级联引擎（含 `var(--*)` 与 `@media` / 主题类）。
3. 补齐表单控件动态状态（`<input>` / `<select>` / `change` 事件，用于 OALDPE 等词典设置面板）。

## 4. 安全边界

- **严格无网络**：全局环境不暴露 `fetch`、`XMLHttpRequest`、`WebSocket`、`EventSource`、`importScripts`；`<script src>` 显式拒绝 `http:`、`https:`、`//`、`ftp:`。
- **本地脚本隔离**：`<script src>` 仅允许解析在 `allowed_script_root` 目录内的规范化路径，拒绝 `..` 路径穿越。
- **执行配额**：通过 Boa `RuntimeLimits` 限制最大循环迭代数（默认 `5_000_000`）与调用栈深度（默认 `512`），防止恶意或异常词典脚本死循环卡死查词弹窗。
- **宿主协议桥**：点击 `<a href="entry://...">` / `<a href="sound://...">` 或向 `location.href` 写入这两种协议时（且未被 `preventDefault()` 拦截），记录为结构化 `HostAction::OpenEntry` / `HostAction::PlaySound` 交由 Fushi 宿主处理；外网链接静默忽略。
