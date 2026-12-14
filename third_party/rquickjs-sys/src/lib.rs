#![allow(non_upper_case_globals)]
#![allow(non_camel_case_types)]
#![allow(non_snake_case)]
#![allow(clippy::unreadable_literal)]
#![allow(clippy::missing_safety_doc)]
#![allow(clippy::upper_case_acronyms)]
#![allow(clippy::uninlined_format_args)]
#![no_std]

use ::core::ptr;

// fushi-layout patch (PATCHES.md P10): deterministic math entry points used by quickjs.c.
mod det_math;
// fushi-layout patch (PATCHES.md P10): Math.tanh = the reference machine's glibc tanh.
mod glibc_tanh;

/// Common error message for converting between C `size_t` and Rust `usize`;
pub const SIZE_T_ERROR: &str =
    "conversion between C type 'size_t' and Rust type 'usize' overflowed.";

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

#[cfg(not(feature = "bindgen"))]
include!(concat!("bindings/", bindings_env!("TARGET"), ".rs"));

// fushi-layout patch（PATCHES.md P12）：quickjs.h 在所有指针宽度上都用结构体表示 JSValue（不做 NaN-boxing），
// Rust 侧的内联辅助函数因此统一用结构体版本；上游 32 位用的 `inlines/ptr_32_nan_boxing.rs` 不再参与编译。
include!("inlines/ptr_64.rs");

include!("inlines/common.rs");
