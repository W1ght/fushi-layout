//! fushi-layout patch (PATCHES.md P10): deterministic transcendental functions for QuickJS.
//!
//! `quickjs.c` calls these instead of the platform C library (glibc / MSVC CRT / Apple libm),
//! whose last-bit results differ between platforms. They are backed by the pure-Rust `libm`
//! crate, so `Math.*` and the `**` operator give bit-identical results on every target.

// 调试分支：回到平台 C 库（glibc / MSVC CRT / Apple libm / bionic），检验语料能否让比较变红。
unsafe extern "C" {
    fn acos(x: f64) -> f64;
    fn asin(x: f64) -> f64;
    fn atan(x: f64) -> f64;
    fn cos(x: f64) -> f64;
    fn exp(x: f64) -> f64;
    fn log(x: f64) -> f64;
    fn sin(x: f64) -> f64;
    fn tan(x: f64) -> f64;
    fn cosh(x: f64) -> f64;
    fn sinh(x: f64) -> f64;
    fn tanh(x: f64) -> f64;
    fn acosh(x: f64) -> f64;
    fn asinh(x: f64) -> f64;
    fn atanh(x: f64) -> f64;
    fn expm1(x: f64) -> f64;
    fn log1p(x: f64) -> f64;
    fn log2(x: f64) -> f64;
    fn log10(x: f64) -> f64;
    fn cbrt(x: f64) -> f64;
    fn atan2(x: f64, y: f64) -> f64;
    fn pow(x: f64, y: f64) -> f64;
    fn hypot(x: f64, y: f64) -> f64;
}
#[no_mangle]
pub extern "C" fn fl_det_acos(x: f64) -> f64 { unsafe { acos(x) } }
#[no_mangle]
pub extern "C" fn fl_det_asin(x: f64) -> f64 { unsafe { asin(x) } }
#[no_mangle]
pub extern "C" fn fl_det_atan(x: f64) -> f64 { unsafe { atan(x) } }
#[no_mangle]
pub extern "C" fn fl_det_cos(x: f64) -> f64 { unsafe { cos(x) } }
#[no_mangle]
pub extern "C" fn fl_det_exp(x: f64) -> f64 { unsafe { exp(x) } }
#[no_mangle]
pub extern "C" fn fl_det_log(x: f64) -> f64 { unsafe { log(x) } }
#[no_mangle]
pub extern "C" fn fl_det_sin(x: f64) -> f64 { unsafe { sin(x) } }
#[no_mangle]
pub extern "C" fn fl_det_tan(x: f64) -> f64 { unsafe { tan(x) } }
#[no_mangle]
pub extern "C" fn fl_det_cosh(x: f64) -> f64 { unsafe { cosh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_sinh(x: f64) -> f64 { unsafe { sinh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_tanh(x: f64) -> f64 { unsafe { tanh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_acosh(x: f64) -> f64 { unsafe { acosh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_asinh(x: f64) -> f64 { unsafe { asinh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_atanh(x: f64) -> f64 { unsafe { atanh(x) } }
#[no_mangle]
pub extern "C" fn fl_det_expm1(x: f64) -> f64 { unsafe { expm1(x) } }
#[no_mangle]
pub extern "C" fn fl_det_log1p(x: f64) -> f64 { unsafe { log1p(x) } }
#[no_mangle]
pub extern "C" fn fl_det_log2(x: f64) -> f64 { unsafe { log2(x) } }
#[no_mangle]
pub extern "C" fn fl_det_log10(x: f64) -> f64 { unsafe { log10(x) } }
#[no_mangle]
pub extern "C" fn fl_det_cbrt(x: f64) -> f64 { unsafe { cbrt(x) } }
#[no_mangle]
pub extern "C" fn fl_det_atan2(x: f64, y: f64) -> f64 { unsafe { atan2(x, y) } }
#[no_mangle]
pub extern "C" fn fl_det_pow(x: f64, y: f64) -> f64 { unsafe { pow(x, y) } }
#[no_mangle]
pub extern "C" fn fl_det_hypot(x: f64, y: f64) -> f64 { unsafe { hypot(x, y) } }
