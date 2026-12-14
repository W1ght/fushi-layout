// fushi-layout 补丁（见本 crate 的 PATCHES.md）：本文件随所在 crate 的许可证发布。
//
//! 确定性浮点函数：超越函数、整数次幂与乘加一律走纯 Rust 的 `libm` crate，不调用平台 C 库
//! （glibc / MSVC CRT / Apple libm / bionic 的末位结果可能不同），保证同一输入在各平台上逐位相同。
//! 原来的 `x.sin()` 写作 `x.det_sin()`，其余同理。

#![allow(dead_code)]

/// 与标准库同名方法语义相同，只是实现固定为 `libm`。
pub(crate) trait DetMath: Sized + Copy {
    fn det_sin(self) -> Self;
    fn det_cos(self) -> Self;
    fn det_tan(self) -> Self;
    fn det_asin(self) -> Self;
    fn det_acos(self) -> Self;
    fn det_atan(self) -> Self;
    fn det_atan2(self, other: Self) -> Self;
    fn det_sin_cos(self) -> (Self, Self);
    fn det_sinh(self) -> Self;
    fn det_cosh(self) -> Self;
    fn det_tanh(self) -> Self;
    fn det_asinh(self) -> Self;
    fn det_acosh(self) -> Self;
    fn det_atanh(self) -> Self;
    fn det_exp(self) -> Self;
    fn det_exp2(self) -> Self;
    fn det_exp_m1(self) -> Self;
    fn det_ln(self) -> Self;
    fn det_ln_1p(self) -> Self;
    fn det_log(self, base: Self) -> Self;
    fn det_log2(self) -> Self;
    fn det_log10(self) -> Self;
    fn det_powf(self, n: Self) -> Self;
    fn det_powi(self, n: i32) -> Self;
    fn det_cbrt(self) -> Self;
    fn det_hypot(self, other: Self) -> Self;
    fn det_mul_add(self, a: Self, b: Self) -> Self;
}

macro_rules! impl_det_math {
    ($t:ty, $sin:ident, $cos:ident, $tan:ident, $asin:ident, $acos:ident, $atan:ident, $atan2:ident,
     $sinh:ident, $cosh:ident, $tanh:ident, $asinh:ident, $acosh:ident, $atanh:ident, $exp:ident,
     $exp2:ident, $expm1:ident, $log:ident, $log1p:ident, $log2:ident, $log10:ident, $pow:ident,
     $cbrt:ident, $hypot:ident, $fma:ident) => {
        impl DetMath for $t {
            #[inline]
            fn det_sin(self) -> Self {
                libm::$sin(self)
            }
            #[inline]
            fn det_cos(self) -> Self {
                libm::$cos(self)
            }
            #[inline]
            fn det_tan(self) -> Self {
                libm::$tan(self)
            }
            #[inline]
            fn det_asin(self) -> Self {
                libm::$asin(self)
            }
            #[inline]
            fn det_acos(self) -> Self {
                libm::$acos(self)
            }
            #[inline]
            fn det_atan(self) -> Self {
                libm::$atan(self)
            }
            #[inline]
            fn det_atan2(self, other: Self) -> Self {
                libm::$atan2(self, other)
            }
            #[inline]
            fn det_sin_cos(self) -> (Self, Self) {
                (libm::$sin(self), libm::$cos(self))
            }
            #[inline]
            fn det_sinh(self) -> Self {
                libm::$sinh(self)
            }
            #[inline]
            fn det_cosh(self) -> Self {
                libm::$cosh(self)
            }
            #[inline]
            fn det_tanh(self) -> Self {
                libm::$tanh(self)
            }
            #[inline]
            fn det_asinh(self) -> Self {
                libm::$asinh(self)
            }
            #[inline]
            fn det_acosh(self) -> Self {
                libm::$acosh(self)
            }
            #[inline]
            fn det_atanh(self) -> Self {
                libm::$atanh(self)
            }
            #[inline]
            fn det_exp(self) -> Self {
                libm::$exp(self)
            }
            #[inline]
            fn det_exp2(self) -> Self {
                libm::$exp2(self)
            }
            #[inline]
            fn det_exp_m1(self) -> Self {
                libm::$expm1(self)
            }
            #[inline]
            fn det_ln(self) -> Self {
                libm::$log(self)
            }
            #[inline]
            fn det_ln_1p(self) -> Self {
                libm::$log1p(self)
            }
            #[inline]
            fn det_log(self, base: Self) -> Self {
                // 与标准库 `log` 相同：ln(self) / ln(base)。
                libm::$log(self) / libm::$log(base)
            }
            #[inline]
            fn det_log2(self) -> Self {
                libm::$log2(self)
            }
            #[inline]
            fn det_log10(self) -> Self {
                libm::$log10(self)
            }
            #[inline]
            fn det_powf(self, n: Self) -> Self {
                libm::$pow(self, n)
            }
            #[inline]
            fn det_powi(self, n: i32) -> Self {
                // 与 compiler-rt `__powidf2` / `__powisf2` 相同的二进制幂算法：只用乘法与一次倒数，
                // 每一步都是正确舍入的四则运算。
                let recip = n < 0;
                let mut n = n;
                let mut base = self;
                let mut r: Self = 1.0;
                loop {
                    if n & 1 != 0 {
                        r *= base;
                    }
                    n /= 2;
                    if n == 0 {
                        break;
                    }
                    base *= base;
                }
                if recip {
                    1.0 / r
                } else {
                    r
                }
            }
            #[inline]
            fn det_cbrt(self) -> Self {
                libm::$cbrt(self)
            }
            #[inline]
            fn det_hypot(self, other: Self) -> Self {
                libm::$hypot(self, other)
            }
            #[inline]
            fn det_mul_add(self, a: Self, b: Self) -> Self {
                // 没有 FMA 指令的目标上，标准库的 `mul_add` 会调用平台 C 库的 `fma`。
                libm::$fma(self, a, b)
            }
        }
    };
}

impl_det_math!(
    f64, sin, cos, tan, asin, acos, atan, atan2, sinh, cosh, tanh, asinh, acosh, atanh, exp, exp2,
    expm1, log, log1p, log2, log10, pow, cbrt, hypot, fma
);
impl_det_math!(
    f32, sinf, cosf, tanf, asinf, acosf, atanf, atan2f, sinhf, coshf, tanhf, asinhf, acoshf,
    atanhf, expf, exp2f, expm1f, logf, log1pf, log2f, log10f, powf, cbrtf, hypotf, fmaf
);
