//! fushi-layout 沙箱词典脚本运行时与 DOM 子集（基于纯 Rust `boa_engine`，零 `unsafe`）。
//!
//! 对齐 Issue #18 与 `docs/script-engine.md`：
//! - 使用纯 Rust `boa_engine`（MIT / Unlicense，兼容本仓 GPL-3.0，无 C 工具链与 `unsafe` 边界）；
//! - 提供覆盖词典脚本与 jQuery 3.x 的 DOM 子集（查询、节点增删改、`innerHTML`/`textContent`、
//!   `classList`、`style`、属性、事件捕获/冒泡、`getComputedStyle`、`getBoundingClientRect`、
//!   动态 `<script>`、虚拟时钟定时器）；
//! - 沙箱：不暴露联网 API；每个会话一个专属工作线程，按墙钟 / 指令预算 / DOM 配额限制执行，
//!   超限即整体作废；原生桥与宿主入口对脚本不可见；`entry://` / `sound://` 只在宿主驱动的
//!   用户点击中交给宿主处理。Boa 引擎层无法补上的缺口见文档 §4。

pub mod dom;
pub mod runtime;
pub mod selector;

pub use runtime::{HostAction, ScriptConfig, ScriptReport, ScriptSession};
