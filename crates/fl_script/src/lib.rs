//! fushi-layout 沙箱词典脚本运行时与 DOM 子集（基于纯 Rust `boa_engine`，零 `unsafe`）。
//!
//! 对齐 Issue #18 与 `docs/dictionaries.md#脚本`：
//! - 使用纯 Rust `boa_engine`（MIT / Unlicense，兼容本仓 GPL-3.0，无 C 工具链与 `unsafe` 边界）；
//! - 提供覆盖词典脚本与 jQuery 3.x 的 DOM 子集（查询、节点增删改、`innerHTML`/`textContent`、
//!   `classList`、`style`、属性、事件捕获/冒泡、`getComputedStyle`、`getBoundingClientRect`、虚拟时钟定时器）；
//! - 严格安全沙箱：不暴露任何联网 API，带循环迭代/调用栈上限，拦截 `entry://` 与 `sound://` 交由宿主处理。

pub mod dom;
pub mod runtime;
pub mod selector;

pub use runtime::{HostAction, ScriptConfig, ScriptSession};
