//! fushi-layout 沙箱词典脚本运行时与 DOM 子集（基于 QuickJS-ng，经 `rquickjs` 安全 API 调用，本 crate 零 `unsafe`）。
//!
//! 对齐 Issue #18 与 `docs/script-engine.md`（2026-12-11 裁定选 QuickJS）：
//! - 使用 `rquickjs`（MIT）内置的 QuickJS-ng（MIT），均兼容本仓 GPL-3.0；
//! - 提供覆盖词典脚本与 jQuery 3.x 的 DOM 子集（查询、节点增删改、`innerHTML`/`textContent`、
//!   `classList`、`style`、属性、事件捕获/冒泡、`getComputedStyle`、`getBoundingClientRect`、
//!   动态 `<script>`、虚拟时钟定时器）；
//! - 沙箱：不暴露联网 API；每个会话一个专属工作线程，由 QuickJS 原生机制限制执行
//!   （中断回调做墙钟 / 执行步预算、`JS_SetMemoryLimit` 限 JS 堆、`JS_SetMaxStackSize` 限栈深），
//!   另有 DOM 配额；超限即会话作废，宿主侧限时等待兜底；原生桥与宿主入口对脚本不可见；
//!   `entry://` / `sound://` 只在宿主驱动的用户点击中交给宿主处理。

pub mod dom;
pub mod runtime;
pub mod selector;

pub use runtime::{HostAction, ScriptConfig, ScriptReport, ScriptSession};
