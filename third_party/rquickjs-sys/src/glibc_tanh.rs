// Ported from fdlibm s_tanh.c and s_expm1.c as distributed in glibc 2.43
// (sysdeps/ieee754/dbl-64/s_tanh.c, sysdeps/ieee754/dbl-64/s_expm1.c). Those files carry the
// following notices, which are preserved here as they require:
//
// /* @(#)s_tanh.c 5.1 93/09/24 */
// /* @(#)s_expm1.c 5.1 93/09/24 */
// /*
//  * ====================================================
//  * Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved.
//  *
//  * Developed at SunPro, a Sun Microsystems, Inc. business.
//  * Permission to use, copy, modify, and distribute this
//  * software is freely granted, provided that this notice
//  * is preserved.
//  * ====================================================
//  */
// /* Modified by Naohiko Shimizu/Tokai University, Japan 1997/08/25,
//    for performance improvement on pipelined processors.
//  */
//
// These two files are under the Sun fdlibm license above, not the LGPL (glibc LICENSES lists them
// among the files under that notice). The Rust translation is part of the fushi-layout patch set
// (PATCHES.md P10) and is distributed under the same Sun notice.

//! fushi-layout patch (PATCHES.md P10): `Math.tanh` as the reference engine computes it.
//!
//! The pinned Chrome 158 (V8 `b601a234…`, `src/base/ieee754.cc`) implements `Math.tanh` as
//! `std::tanh`, i.e. the dynamically linked glibc `tanh` of the machine that generates the
//! reference answers (CI `ubuntu-latest`: Ubuntu 26.04, glibc `2.43-2ubuntu2.7`, x86-64).
//! This is fdlibm `s_tanh.c` / `s_expm1.c` (glibc 2.43 version, Sun license). That glibc is
//! compiled for an FMA-capable baseline and GCC contracted several `a * b + c` of `s_expm1.c`
//! into FMA instructions; the contraction sites were determined against the reference machine's
//! `libm.so.6` binary (PATCHES.md P10 lists the instructions). Every contracted operation is
//! written as `libm::fma` (exactly rounded, the same on every target) and every other operation
//! is a plain IEEE 754 operation in source order, so the result is bit-identical to Chrome on the
//! reference machine everywhere.

const ONE: f64 = 1.0;
const TINY: f64 = 1.0e-300;
const HUGE: f64 = 1.0e300;
const O_THRESHOLD: f64 = 7.09782712893383973096e+02; // 0x40862E42, 0xFEFA39EF
const LN2_HI: f64 = 6.93147180369123816490e-01; // 0x3fe62e42, 0xfee00000
const LN2_LO: f64 = 1.90821492927058770002e-10; // 0x3dea39ef, 0x35793c76
const INVLN2: f64 = 1.44269504088896338700e+00; // 0x3ff71547, 0x652b82fe
const Q1: f64 = -3.33333333333331316428e-02; // BFA11111 111110F4
const Q2: f64 = 1.58730158725481460165e-03; // 3F5A01A0 19FE5585
const Q3: f64 = -7.93650757867487942473e-05; // BF14CE19 9EAADBB7
const Q4: f64 = 4.00821782732936239552e-06; // 3ED0CFCA 86E65239
const Q5: f64 = -2.01099218183624371326e-07; // BE8AFDB7 6E09C32D

fn high(x: f64) -> u32 {
    (x.to_bits() >> 32) as u32
}

/// Replace the high word, keep the low word (`SET_HIGH_WORD`).
fn with_high(x: f64, hi: u32) -> f64 {
    f64::from_bits((u64::from(hi) << 32) | (x.to_bits() & 0xFFFF_FFFF))
}

/// glibc `__expm1` (fdlibm `s_expm1.c`) as compiled in the reference `libm.so.6`.
pub(crate) fn expm1(x: f64) -> f64 {
    let mut x = x;
    let hx_signed = high(x);
    let xsb = hx_signed & 0x8000_0000;
    let hx = hx_signed & 0x7fff_ffff;

    // huge and non-finite arguments
    if hx >= 0x4043_687A {
        if hx >= 0x4086_2E42 {
            if hx >= 0x7ff0_0000 {
                let low = x.to_bits() as u32;
                if ((hx & 0xfffff) | low) != 0 {
                    return x + x; // NaN
                }
                return if xsb == 0 { x } else { -1.0 };
            }
            if x > O_THRESHOLD {
                return HUGE * HUGE; // overflow
            }
        }
        if xsb != 0 {
            return TINY - ONE; // x < -56*ln2
        }
    }

    // argument reduction
    let k: i32;
    let mut c = 0.0;
    if hx > 0x3fd6_2e42 {
        let (hi, lo);
        if hx < 0x3FF0_A2B2 {
            if xsb == 0 {
                hi = x - LN2_HI;
                lo = LN2_LO;
                k = 1;
            } else {
                hi = x + LN2_HI;
                lo = -LN2_LO;
                k = -1;
            }
        } else {
            // vmulsd + vaddsd, then vcvttsd2si (truncation)
            k = ((if xsb == 0 { 0.5 } else { -0.5 }) + x * INVLN2) as i32;
            let t = f64::from(k);
            hi = libm::fma(-t, LN2_HI, x); // vfnmadd231sd
            lo = t * LN2_LO;
        }
        x = hi - lo;
        c = (hi - x) - lo;
    } else if hx < 0x3c90_0000 {
        // |x| < 2**-54: return x
        let t = HUGE + x;
        return x - (t - (HUGE + x));
    } else {
        k = 0;
    }

    // x is now in the primary range
    let hfx = x * 0.5;
    let hxs = x * hfx;
    let r2 = libm::fma(hxs, Q3, Q2);
    let r3 = libm::fma(hxs, Q5, Q4);
    let h2 = hxs * hxs;
    let r1 = libm::fma(hxs, Q1, ONE);
    let h4 = h2 * h2;
    let r1 = libm::fma(h4, r3, libm::fma(h2, r2, r1));
    let t = libm::fma(-r1, hfx, 3.0);
    let e = ((r1 - t) / libm::fma(-x, t, 6.0)) * hxs;
    if k == 0 {
        return x - libm::fma(e, x, -hxs);
    }
    let e = libm::fma(e - c, x, -c) - hxs;
    if k == -1 {
        return libm::fma(x - e, 0.5, -0.5);
    }
    if k == 1 {
        if x < -0.25 {
            return (e - (x + 0.5)) * -2.0;
        }
        return libm::fma(x - e, 2.0, ONE);
    }
    let kshift = (k as u32) << 20;
    if k <= -2 || k > 56 {
        let y = ONE - (e - x);
        return with_high(y, high(y).wrapping_add(kshift)) - ONE;
    }
    if k < 20 {
        let t = with_high(0.0, 0x3ff0_0000 - (0x0020_0000 >> k));
        let y = t - (e - x);
        with_high(y, high(y).wrapping_add(kshift))
    } else {
        let t = with_high(0.0, ((0x3ff - k) as u32) << 20);
        let y = (x - (e + t)) + ONE;
        with_high(y, high(y).wrapping_add(kshift))
    }
}

/// glibc `__tanh` (fdlibm `s_tanh.c`) as compiled in the reference `libm.so.6` (no contraction).
pub(crate) fn tanh(x: f64) -> f64 {
    let jx = high(x);
    let ix = jx & 0x7fff_ffff;
    let negative = jx & 0x8000_0000 != 0;
    if ix >= 0x7ff0_0000 {
        // tanh(+-inf) = +-1, tanh(NaN) = NaN
        return if negative { ONE / x - ONE } else { ONE / x + ONE };
    }
    let z;
    if ix < 0x4036_0000 {
        // |x| < 22
        if (ix | x.to_bits() as u32) == 0 {
            return x; // +-0
        }
        if ix < 0x3c80_0000 {
            return (x + ONE) * x; // |x| < 2**-55
        }
        let ax = libm::fabs(x);
        if ix >= 0x3ff0_0000 {
            let t = expm1(ax + ax);
            z = ONE - 2.0 / (t + 2.0);
        } else {
            let t = expm1(ax * -2.0);
            z = -t / (t + 2.0);
        }
    } else {
        z = ONE - TINY; // |x| >= 22: +-1
    }
    if negative { -z } else { z }
}
