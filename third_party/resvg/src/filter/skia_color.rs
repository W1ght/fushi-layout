// fushi-layout 补丁 P4 新增的文件（见 PATCHES.md）。算法逐位移植自 Skia：skcms.cc（Copyright 2018
// Google Inc.）与 SkRasterPipeline_opts.h（Copyright 2018 Google LLC），BSD-3-Clause，许可全文见仓库
// crates/fl_blur/LICENSE-SKIA，并登记在 THIRD_PARTY_NOTICES。
//
// 补丁 P4：`color-interpolation-filters` 的颜色空间转换按 Chromium 的做法。
// Blink `InterpolationSpaceUtilities::CreateInterpolationSpaceFilter` 用
// `SkColorFilters::SRGBToLinearGamma()` / `LinearToSRGBGamma()`（SkColorSpaceXformColorFilter）：
// 在光栅流水线里逐像素做 load_8888 → unpremul → parametric（skcms 传递函数）→ premul → store_8888。
// 这里逐位移植这些阶段（Skia chrome/m158 的 SkRasterPipeline_opts.h 与 modules/skcms/skcms.cc）。
//
// 浮点约定：
// - 光栅流水线取 x86-64 运行时分派到的 HSW / SKX 阶段（以及 ARM64 NEON）：`mad` / `nmad` 是融合乘加，
//   这里用 `libm::fmaf`；`round` 是向最近偶数取整（`_mm256_cvtps_epi32`），用 `libm::rintf`。
// - skcms 本体按基线指令集编译、不合并乘加：逆传递函数的推导用普通四则运算。
// 全部走纯 Rust 的 libm，不经平台 C 库，各平台逐字节一致。

/// skcms 的参数化传递函数：`x < d ? c·x + f : (a·x + b)^g + e`。
#[derive(Clone, Copy, Debug)]
struct TransferFn {
    g: f32,
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    e: f32,
    f: f32,
}

/// `skcms_sRGB_TransferFunction()`。
const SRGB: TransferFn = TransferFn {
    g: 2.4,
    a: (1.0 / 1.055) as f32,
    b: (0.055 / 1.055) as f32,
    c: (1.0 / 12.92) as f32,
    d: 0.04045,
    e: 0.0,
    f: 0.0,
};

/// `skcms_sRGB_Inverse_TransferFunction()`：`skcms_TransferFunction_invert` 失败时
/// `SkColorSpace::computeLazyDstFields` 的后备值（sRGB 不会失败，只作兜底）。
const SRGB_INVERSE_FALLBACK: TransferFn = TransferFn {
    g: 0.416666657,
    a: 1.137283325,
    b: -0.0,
    c: 12.920000076,
    d: 0.003130805,
    e: -0.054969788,
    f: -0.0,
};

// ---- skcms.cc 的近似函数（基线编译，无乘加合并）----

/// skcms `floorf_`。
fn skcms_floorf(x: f32) -> f32 {
    let roundtrip = (x as i32) as f32;
    if roundtrip > x {
        roundtrip - 1.0
    } else {
        roundtrip
    }
}

/// skcms `log2f_`。
fn skcms_log2f(x: f32) -> f32 {
    let bits = x.to_bits() as i32;
    let e = bits as f32 * (1.0 / 8_388_608.0);
    let m = f32::from_bits(((bits & 0x007f_ffff) | 0x3f00_0000) as u32);
    e - 124.225_514_990 - 1.498_030_302 * m - 1.725_879_990 / (0.352_088_706_8 + m)
}

/// skcms `exp2f_`。
fn skcms_exp2f(x: f32) -> f32 {
    if x > 128.0 {
        return f32::INFINITY;
    } else if x < -127.0 {
        return 0.0;
    }
    let fract = x - skcms_floorf(x);
    let fbits = 8_388_608.0
        * (x + 121.274_057_500 - 1.490_129_070 * fract + 27.728_023_300 / (4.842_525_68 - fract));
    // (float)INT_MAX 舍入为 2³¹。
    if fbits >= 2_147_483_648.0 {
        return f32::INFINITY;
    } else if fbits < 0.0 {
        return 0.0;
    }
    f32::from_bits((fbits as i32) as u32)
}

/// skcms `powf_`。
fn skcms_powf(x: f32, y: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x == 1.0 {
        return 1.0;
    }
    skcms_exp2f(skcms_log2f(x) * y)
}

/// `skcms_TransferFunction_eval`（sRGBish 分支）。
fn skcms_eval(tf: &TransferFn, x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x * sign;
    sign * if x < tf.d {
        tf.c * x + tf.f
    } else {
        skcms_powf(tf.a * x + tf.b, tf.g) + tf.e
    }
}

/// `skcms_TransferFunction_invert`（sRGBish）。`SkColorSpace::MakeSRGB()` 作目标色彩空间时，
/// 流水线用的是这样算出来的逆函数，而不是 `skcms_sRGB_Inverse_TransferFunction` 的常量。
fn skcms_invert(src: &TransferFn) -> Option<TransferFn> {
    let d_l = src.c * src.d + src.f;
    let d_r = skcms_powf(src.a * src.d + src.b, src.g) + src.e;
    let diff = d_l - d_r;
    if (if diff < 0.0 { -diff } else { diff }) > 1.0 / 512.0 {
        return None;
    }
    let mut inv = TransferFn {
        g: 0.0,
        a: 0.0,
        b: 0.0,
        c: 0.0,
        d: d_l,
        e: 0.0,
        f: 0.0,
    };
    if inv.d > 0.0 {
        inv.c = 1.0 / src.c;
        inv.f = -src.f / src.c;
    }
    let k = skcms_powf(src.a, -src.g);
    inv.g = 1.0 / src.g;
    inv.a = k;
    inv.b = -k * src.e;
    inv.e = -src.b / src.a;
    if inv.a < 0.0 {
        return None;
    }
    if inv.a * inv.d + inv.b < 0.0 {
        inv.b = -inv.a * inv.d;
    }
    // 保持 inv(src(1)) == 1：按 src(1) 落在哪一段微调 e 或 f。
    let s = skcms_eval(src, 1.0);
    if !s.is_finite() {
        return None;
    }
    let sign = if s < 0.0 { -1.0 } else { 1.0 };
    let s = s * sign;
    if s < inv.d {
        inv.f = 1.0 - sign * inv.c * s;
    } else {
        inv.e = 1.0 - sign * skcms_powf(inv.a * s + inv.b, inv.g);
    }
    let sane = [inv.g, inv.a, inv.b, inv.c, inv.d, inv.e, inv.f]
        .iter()
        .all(|v| v.is_finite())
        && inv.a >= 0.0
        && inv.c >= 0.0
        && inv.d >= 0.0
        && inv.g >= 0.0
        && inv.a * inv.d + inv.b >= 0.0;
    sane.then_some(inv)
}

// ---- SkRasterPipeline_opts.h 的 highp 阶段（HSW：融合乘加）----

/// `mad(f, m, a) = f·m + a`（`_mm256_fmadd_ps`）。
fn mad(f: f32, m: f32, a: f32) -> f32 {
    libm::fmaf(f, m, a)
}

/// `nmad(f, m, a) = a - f·m`（`_mm256_fnmadd_ps`）。
fn nmad(f: f32, m: f32, a: f32) -> f32 {
    libm::fmaf(-f, m, a)
}

/// `approx_log2`。
fn approx_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = (bits as i32) as f32 * (1.0 / 8_388_608.0);
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    nmad(m, 1.498_030_302, e - 124.225_514_990) - 1.725_879_990 / (0.352_088_706_8 + m)
}

/// `approx_pow2`。
fn approx_pow2(x: f32) -> f32 {
    const INFINITY_BITS: f32 = 2_139_095_040.0;
    let f = x - libm::floorf(x);
    let mut approx = nmad(f, 1.490_129_070, x + 121.274_057_500);
    approx += 27.728_023_300 / (4.842_525_68 - f);
    approx *= 8_388_608.0;
    // max(approx, 0) / min(…, kInfinityBits)：maxps / minps 遇 NaN 取第二个操作数。
    approx = if approx > 0.0 { approx } else { 0.0 };
    approx = if approx < INFINITY_BITS {
        approx
    } else {
        INFINITY_BITS
    };
    f32::from_bits(libm::rintf(approx) as i32 as u32)
}

/// `approx_powf`。
fn approx_powf(x: f32, y: f32) -> f32 {
    if x == 0.0 || x == 1.0 {
        x
    } else {
        approx_pow2(approx_log2(x) * y)
    }
}

/// `parametric` 阶段：剥去符号位后按分段函数计算，再还原符号。
fn parametric(tf: &TransferFn, v: f32) -> f32 {
    let sign = v.to_bits() & 0x8000_0000;
    let v = f32::from_bits(v.to_bits() ^ sign);
    let r = if v <= tf.d {
        mad(tf.c, v, tf.f)
    } else {
        approx_powf(mad(tf.a, v, tf.b), tf.g) + tf.e
    };
    f32::from_bits(sign | r.to_bits())
}

/// `to_unorm(v, 255)`：截到 [0, 255] 后向最近偶数取整。
fn to_unorm(v: f32) -> u8 {
    let v = mad(v, 255.0, 0.0);
    let v = if v > 0.0 { v } else { 0.0 };
    let v = if v < 255.0 { v } else { 255.0 };
    libm::rintf(v) as u8
}

/// 对预乘 RGBA8 逐像素运行 load_8888 → unpremul → parametric → premul → store_8888。
fn apply(data: &mut [u8], tf: &TransferFn) {
    for px in data.chunks_exact_mut(4) {
        let a = f32::from(px[3]) * (1.0 / 255.0);
        let inv = 1.0 / a;
        let scale = if inv < f32::INFINITY { inv } else { 0.0 };
        for c in &mut px[..3] {
            let v = f32::from(*c) * (1.0 / 255.0) * scale;
            *c = to_unorm(parametric(tf, v) * a);
        }
        px[3] = to_unorm(a);
    }
}

/// `SkColorFilters::SRGBToLinearGamma()`：sRGB → linearRGB。`data` 为预乘 RGBA8。
pub(crate) fn srgb_to_linear(data: &mut [u8]) {
    apply(data, &SRGB);
}

/// `SkColorFilters::LinearToSRGBGamma()`：linearRGB → sRGB。`data` 为预乘 RGBA8。
pub(crate) fn linear_to_srgb(data: &mut [u8]) {
    let inverse = skcms_invert(&SRGB).unwrap_or(SRGB_INVERSE_FALLBACK);
    apply(data, &inverse);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_and_opaque_round_trip_stay_close() {
        let mut px = [0u8, 255, 128, 255];
        srgb_to_linear(&mut px);
        assert_eq!(px[0], 0);
        assert_eq!(px[1], 255);
        assert!((50..=60).contains(&px[2]), "sRGB 128 → {}", px[2]);
        linear_to_srgb(&mut px);
        assert_eq!(px[1], 255);
        assert!((126..=130).contains(&px[2]), "往返后 {}", px[2]);
        assert_eq!(px[3], 255);
    }

    #[test]
    fn inverse_matches_skcms_constants_closely() {
        let inv = skcms_invert(&SRGB).unwrap();
        assert!((inv.g - SRGB_INVERSE_FALLBACK.g).abs() < 1e-6);
        assert!((inv.c - SRGB_INVERSE_FALLBACK.c).abs() < 1e-3);
        assert!((inv.d - SRGB_INVERSE_FALLBACK.d).abs() < 1e-5);
    }

    #[test]
    fn transparent_pixels_become_zero() {
        let mut px = [7u8, 7, 7, 0];
        srgb_to_linear(&mut px);
        assert_eq!(px, [0, 0, 0, 0]);
    }
}
