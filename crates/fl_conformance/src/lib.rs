//! fushi-layout 对照框架。标准见 `docs/conformance.md`。
//!
//! - [`diff`]：L1 布局树比对（参考引擎 vs 被测引擎）。
//! - [`ratchet`]：每个「文字 × 特性」格子的通过数只升不降。
//! - [`coverage`]：Fushi 界面语言全部落到 T0 文字、每个 T0 文字有冒烟语料、每个特性有守卫格子。
//! - [`dictionaries`]：Fushi 能导入的词典格式全部登记、每种格式有冒烟语料、每项能力有守卫格子。

pub mod coverage;
pub mod dictionaries;
pub mod diff;
pub mod ratchet;
