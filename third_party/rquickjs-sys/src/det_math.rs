// The acosh / asinh / atanh / cosh / sinh functions below are translated from V8
// `src/base/ieee754.cc` (commit b601a2347f005e8bfadd32f285df97ffba5cf1bd), which carries:
//
// // The following is adapted from fdlibm (http://www.netlib.org/fdlibm).
// //
// // ====================================================
// // Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
// //
// // Developed at SunSoft, a Sun Microsystems, Inc. business.
// // Permission to use, copy, modify, and distribute this
// // software is freely granted, provided that this notice
// // is preserved.
// // ====================================================
// //
// // The original source code covered by the above license above has been
// // modified significantly by Google Inc.
// // Copyright 2016 the V8 project authors. All rights reserved.
//
// V8 is distributed under the following BSD license:
//
// Copyright 2014, the V8 project authors. All rights reserved.
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
//       notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
//       copyright notice, this list of conditions and the following
//       disclaimer in the documentation and/or other materials provided
//       with the distribution.
//     * Neither the name of Google Inc. nor the names of its
//       contributors may be used to endorse or promote products derived
//       from this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// The rest of this file is part of the fushi-layout patch set to rquickjs-sys (PATCHES.md P10).

//! fushi-layout patch (PATCHES.md P10): deterministic transcendental functions for QuickJS.
//!
//! `quickjs.c` calls these instead of the platform C library (glibc / MSVC CRT / Apple libm /
//! bionic), whose last-bit results differ between platforms. Each function follows what the
//! reference engine (V8 in the pinned Chrome, see PATCHES.md P10) computes for the same
//! `Math.*` call, so dictionary scripts write the same numbers into styles as Chrome does:
//!
//! - V8 calls LLVM libc for `acos` `asin` `atan` `atan2` `cos` `exp` `expm1` `log` `log1p`
//!   `log2` `log10` `cbrt` `sin` `tan` `pow`; LLVM libc rounds these correctly, so any
//!   correctly rounded implementation gives the same bits. They come from the vendored
//!   `pxfm` crate (CORE-MATH style algorithms), whose CPU-feature dispatch is folded to the
//!   single FMA path with a software-exact `libm::fma` (third_party/pxfm/PATCHES.md), so the
//!   result does not depend on the CPU either.
//! - `tanh` is `std::tanh` in that V8, i.e. the reference machine's glibc; `src/glibc_tanh.rs`
//!   ports fdlibm `s_tanh.c` / `s_expm1.c` (glibc 2.43 version, Sun license) with the FMA
//!   contraction sites determined against the reference machine's binary.
//! - V8 keeps its own fdlibm ports for `acosh` `asinh` `atanh` `cosh` `sinh`; they are
//!   ported below line by line and call the correctly rounded `log` / `log1p` / `exp` /
//!   `expm1` exactly where V8 does.
//! - `pow` also applies V8's JS-level shortcuts (`x ** 2 == x * x`, `x ** 0.5 == sqrt(x + 0)`).
//!
//! Only IEEE 754 basic operations and `sqrt` are used, so the bits are the same on every target.

/// Correctly rounded functions (V8: LLVM libc).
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

unary! {
    fl_det_acos => pxfm::f_acos,
    fl_det_asin => pxfm::f_asin,
    fl_det_atan => pxfm::f_atan,
    fl_det_cos => pxfm::f_cos,
    fl_det_exp => pxfm::f_exp,
    fl_det_log => pxfm::f_log,
    fl_det_sin => pxfm::f_sin,
    fl_det_tan => pxfm::f_tan,
    fl_det_expm1 => pxfm::f_expm1,
    fl_det_log1p => pxfm::f_log1p,
    fl_det_log2 => pxfm::f_log2,
    fl_det_log10 => pxfm::f_log10,
    fl_det_cbrt => pxfm::f_cbrt,
}

/// V8 `base::ieee754::tanh` = `std::tanh` (glibc on the reference machine).
#[no_mangle]
pub extern "C" fn fl_det_tanh(x: f64) -> f64 {
    crate::glibc_tanh::tanh(x)
}

#[no_mangle]
pub extern "C" fn fl_det_atan2(y: f64, x: f64) -> f64 {
    pxfm::f_atan2(y, x)
}

/// V8 `math::pow` (src/numbers/ieee754.cc). `(±1) ** ±Infinity` is handled in `js_math_pow()`.
#[no_mangle]
pub extern "C" fn fl_det_pow(x: f64, y: f64) -> f64 {
    if y.is_nan() {
        return f64::NAN;
    }
    // C / LLVM libc: pow(x, ±0) = 1 for every x, NaN included (pxfm returns NaN for NaN).
    if y == 0.0 {
        return 1.0;
    }
    if y == 2.0 {
        return x * x;
    }
    if y == 0.5 {
        if x.is_infinite() {
            return f64::INFINITY;
        }
        // `+ 0.0` turns -0 into +0, as in V8.
        return libm::sqrt(x + 0.0);
    }
    pxfm::f_pow(x, y)
}

const LN2: f64 = 6.93147180559945286227e-01; // 0x3FE62E42, 0xFEFA39EF

fn high_word(x: f64) -> i32 {
    (x.to_bits() >> 32) as i32
}

/// V8 `base::ieee754::acosh` (fdlibm e_acosh.c).
#[no_mangle]
pub extern "C" fn fl_det_acosh(x: f64) -> f64 {
    let hx = high_word(x);
    let lx = x.to_bits() as u32;
    if hx < 0x3FF0_0000 {
        // x < 1
        f64::NAN
    } else if hx >= 0x41B0_0000 {
        // x > 2**28
        if hx >= 0x7FF0_0000 {
            x + x
        } else {
            pxfm::f_log(x) + LN2
        }
    } else if ((hx - 0x3FF0_0000) as u32 | lx) == 0 {
        0.0
    } else if hx > 0x4000_0000 {
        // 2**28 > x > 2
        let t = x * x;
        pxfm::f_log(2.0 * x - 1.0 / (x + libm::sqrt(t - 1.0)))
    } else {
        // 1 < x < 2
        let t = x - 1.0;
        pxfm::f_log1p(t + libm::sqrt(2.0 * t + t * t))
    }
}

/// V8 `base::ieee754::asinh` (fdlibm s_asinh.c).
#[no_mangle]
pub extern "C" fn fl_det_asinh(x: f64) -> f64 {
    const HUGE: f64 = 1.0e300;
    let hx = high_word(x);
    let ix = hx & 0x7FFF_FFFF;
    if ix >= 0x7FF0_0000 {
        return x + x; // inf or NaN
    }
    if ix < 0x3E30_0000 && HUGE + x > 1.0 {
        return x; // |x| < 2**-28
    }
    let w = if ix > 0x41B0_0000 {
        // |x| > 2**28
        pxfm::f_log(libm::fabs(x)) + LN2
    } else if ix > 0x4000_0000 {
        // 2**28 > |x| > 2
        let t = libm::fabs(x);
        pxfm::f_log(2.0 * t + 1.0 / (libm::sqrt(x * x + 1.0) + t))
    } else {
        // 2 > |x| > 2**-28
        let t = x * x;
        pxfm::f_log1p(libm::fabs(x) + t / (1.0 + libm::sqrt(1.0 + t)))
    };
    if hx > 0 { w } else { -w }
}

/// V8 `base::ieee754::atanh` (fdlibm e_atanh.c).
#[no_mangle]
pub extern "C" fn fl_det_atanh(x: f64) -> f64 {
    const HUGE: f64 = 1e300;
    let hx = high_word(x);
    let lx = x.to_bits() as u32;
    let ix = hx & 0x7FFF_FFFF;
    if (ix as u32 | ((lx | lx.wrapping_neg()) >> 31)) > 0x3FF0_0000 {
        // |x| > 1 (or NaN)
        return if x.is_nan() { x } else { f64::NAN };
    }
    if ix == 0x3FF0_0000 {
        return if x > 0.0 { f64::INFINITY } else { f64::NEG_INFINITY };
    }
    if ix < 0x3E30_0000 && (HUGE + x) > 0.0 {
        return x; // x < 2**-28
    }
    let ax = f64::from_bits((x.to_bits() & 0x0000_0000_FFFF_FFFF) | ((ix as u64) << 32));
    let t = if ix < 0x3FE0_0000 {
        // x < 0.5
        let t = ax + ax;
        0.5 * pxfm::f_log1p(t + t * ax / (1.0 - ax))
    } else {
        0.5 * pxfm::f_log1p((ax + ax) / (1.0 - ax))
    };
    if hx >= 0 { t } else { -t }
}

/// V8 `base::ieee754::cosh` (fdlibm e_cosh.c, V8 variant).
#[no_mangle]
pub extern "C" fn fl_det_cosh(x: f64) -> f64 {
    const KCOSH_OVERFLOW: f64 = 710.4758600739439;
    let ix = high_word(x) & 0x7FFF_FFFF;
    let ax = libm::fabs(x);
    // |x| in [0, 0.5*log2]: 1 + expm1(|x|)^2 / (2*exp(|x|))
    if ix < 0x3FD6_2E43 {
        let t = pxfm::f_expm1(ax);
        let w = 1.0 + t;
        // |x| < 2^-55: cosh(x) = 1
        if ix < 0x3C80_0000 {
            return w;
        }
        return 1.0 + (t * t) / (w + w);
    }
    // |x| in [0.5*log2, 22]: (exp(|x|) + 1/exp(|x|)) / 2
    if ix < 0x4036_0000 {
        let t = pxfm::f_exp(ax);
        return 0.5 * t + 0.5 / t;
    }
    // |x| in [22, log(maxdouble)]: exp(|x|) / 2
    if ix < 0x4086_2E42 {
        return 0.5 * pxfm::f_exp(ax);
    }
    // |x| in [log(maxdouble), overflow threshold]
    if ax <= KCOSH_OVERFLOW {
        let w = pxfm::f_exp(0.5 * ax);
        let t = 0.5 * w;
        return t * w;
    }
    // inf or NaN
    if ix >= 0x7FF0_0000 {
        return x * x;
    }
    f64::INFINITY
}

/// V8 `base::ieee754::sinh` (fdlibm e_sinh.c, V8 variant).
#[no_mangle]
pub extern "C" fn fl_det_sinh(x: f64) -> f64 {
    const KSINH_OVERFLOW: f64 = 710.4758600739439;
    const TWO_M28: f64 = 3.725290298461914e-9; // 2^-28
    const LOG_MAXD: f64 = 709.7822265625; // 0x40862E42 00000000
    const SHUGE: f64 = 1.0e307;
    let h = if x < 0.0 { -0.5 } else { 0.5 };
    let ax = libm::fabs(x);
    // |x| in [0, 22]: sign(x) * 0.5 * (E + E / (E + 1))
    if ax < 22.0 {
        if ax < TWO_M28 {
            return x;
        }
        let t = pxfm::f_expm1(ax);
        if ax < 1.0 {
            return h * (2.0 * t - t * t / (t + 1.0));
        }
        return h * (t + t / (t + 1.0));
    }
    // |x| in [22, log(maxdouble)]: 0.5 * exp(|x|)
    if ax < LOG_MAXD {
        return h * pxfm::f_exp(ax);
    }
    // |x| in [log(maxdouble), overflow threshold]
    if ax <= KSINH_OVERFLOW {
        let w = pxfm::f_exp(0.5 * ax);
        let t = h * w;
        return t * w;
    }
    // overflow or NaN
    x * SHUGE
}
