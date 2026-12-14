//! fushi-layout patch (PATCHES.md P10): deterministic transcendental functions for QuickJS.
//!
//! `quickjs.c` calls these instead of the platform C library (glibc / MSVC CRT / Apple libm),
//! whose last-bit results differ between platforms. They are backed by the pure-Rust `libm`
//! crate, so `Math.*` and the `**` operator give bit-identical results on every target.

macro_rules! unary {
    ($($name:ident => $f:path),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $name(x: f64) -> f64 {
                $f(x)
            }
        )*
    };
}

macro_rules! binary {
    ($($name:ident => $f:path),* $(,)?) => {
        $(
            #[no_mangle]
            pub extern "C" fn $name(x: f64, y: f64) -> f64 {
                $f(x, y)
            }
        )*
    };
}

unary! {
    fl_det_acos => libm::acos,
    fl_det_asin => libm::asin,
    fl_det_atan => libm::atan,
    fl_det_cos => libm::cos,
    fl_det_exp => libm::exp,
    fl_det_log => libm::log,
    fl_det_sin => libm::sin,
    fl_det_tan => libm::tan,
    fl_det_cosh => libm::cosh,
    fl_det_sinh => libm::sinh,
    fl_det_tanh => libm::tanh,
    fl_det_acosh => libm::acosh,
    fl_det_asinh => libm::asinh,
    fl_det_atanh => libm::atanh,
    fl_det_expm1 => libm::expm1,
    fl_det_log1p => libm::log1p,
    fl_det_log2 => libm::log2,
    fl_det_log10 => libm::log10,
    fl_det_cbrt => libm::cbrt,
}

binary! {
    fl_det_atan2 => libm::atan2,
    fl_det_pow => libm::pow,
    fl_det_hypot => libm::hypot,
}
