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
    fl_det_acos => f64::acos,
    fl_det_asin => f64::asin,
    fl_det_atan => f64::atan,
    fl_det_cos => f64::cos,
    fl_det_exp => f64::exp,
    fl_det_log => f64::ln,
    fl_det_sin => f64::sin,
    fl_det_tan => f64::tan,
    fl_det_cosh => f64::cosh,
    fl_det_sinh => f64::sinh,
    fl_det_tanh => f64::tanh,
    fl_det_acosh => f64::acosh,
    fl_det_asinh => f64::asinh,
    fl_det_atanh => f64::atanh,
    fl_det_expm1 => f64::exp_m1,
    fl_det_log1p => f64::ln_1p,
    fl_det_log2 => f64::log2,
    fl_det_log10 => f64::log10,
    fl_det_cbrt => f64::cbrt,
}

binary! {
    fl_det_atan2 => f64::atan2,
    fl_det_pow => f64::powf,
    fl_det_hypot => f64::hypot,
}
