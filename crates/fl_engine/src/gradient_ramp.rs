//! 按 Skia 渐变着色器的光栅管线对 t 取色（单精度）：
//! - 构造：色标位置补首尾哑元、钉为单调；等距色标走 evenly_spaced 路径；
//!   色标颜色换到插值空间（`SkColor4fXformer`），处理无意义色相、色相方法与预乘；
//! - 取值：clamp_x_1 / repeat_x_1，`gradient` / `evenly_spaced_gradient` /
//!   `evenly_spaced_2_stop_gradient` 的 `t * F + B`（融合乘加）；
//! - 后处理：去预乘、换回 sRGB（css_*_to_* 与参数化传递函数的近似 pow）、再预乘；
//! - 抖动与写回：8×8 有序抖动 `(2M - 63) / 128 / 255`，截断到 [0, a] 后按就近偶数舍入。
//!
//! https://github.com/google/skia/blob/main/src/shaders/gradients/SkGradientBaseShader.cpp
//! https://github.com/google/skia/blob/main/src/opts/SkRasterPipeline_opts.h
use super::super::color_space::{
    gamut_a98, gamut_prophoto, gamut_srgb, mat_concat, mat_invert, tf_invert_skcms, Tf,
    GAMUT_DISPLAY_P3, GAMUT_REC2020, IDENTITY, M3, TF_2DOT2, TF_PROPHOTO, TF_REC2020, TF_SRGB,
};
use super::color::{HueMethod, Space};
use fl_blur::pipeline::{mad, nmad};

/// Skia `SkGradient::Interpolation::ColorSpace`。Blink（`Gradient::ResolveSkInterpolation`）把
/// xyz 系与 display-p3-linear 映射为 srgb-linear，srgb 与 srgb-legacy 都映射为 srgb；
/// `Destination` 只在着色器内部（单色）与单测中使用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SkSpace {
    Destination,
    SrgbLinear,
    Lab,
    Oklab,
    Lch,
    Oklch,
    Srgb,
    Hsl,
    Hwb,
    DisplayP3,
    Rec2020,
    ProphotoRgb,
    A98Rgb,
}

impl SkSpace {
    pub(crate) fn from_css(space: Space) -> Self {
        match space {
            Space::SrgbLegacy | Space::Srgb => Self::Srgb,
            Space::SrgbLinear | Space::DisplayP3Linear | Space::XyzD50 | Space::XyzD65 => {
                Self::SrgbLinear
            }
            Space::DisplayP3 => Self::DisplayP3,
            Space::A98Rgb => Self::A98Rgb,
            Space::ProPhotoRgb => Self::ProphotoRgb,
            Space::Rec2020 => Self::Rec2020,
            Space::Lab => Self::Lab,
            Space::Oklab => Self::Oklab,
            Space::Lch => Self::Lch,
            Space::Oklch => Self::Oklch,
            Space::Hsl => Self::Hsl,
            Space::Hwb => Self::Hwb,
        }
    }

    fn polar(self) -> bool {
        matches!(self, Self::Lch | Self::Oklch | Self::Hsl | Self::Hwb)
    }
}

/// 交给着色器的色标：位置已按 Blink 归一化，颜色为未预乘的扩展 sRGB。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Stops {
    pub(crate) pos: Vec<f32>,
    pub(crate) colors: Vec<[f32; 4]>,
    pub(crate) space: SkSpace,
    pub(crate) hue: HueMethod,
    pub(crate) repeat: bool,
}

// ---------------- 参数化传递函数（skcms_TransferFunction） ----------------
// 传递函数与色域矩阵的参数、求逆（`skcms_TransferFunction_invert` / `skcms_Matrix3x3_invert`）
// 和矩阵乘（`skcms_Matrix3x3_concat`）都用 color_space 里的 skcms 移植，这里只有流水线阶段。

/// 光栅管线的 `parametric` 级（`strip_sign` / `apply_sign` 按位处理符号），幂函数用近似 pow。
fn parametric(tf: &Tf, v: f32) -> f32 {
    let sign = v.to_bits() & 0x8000_0000;
    let x = f32::from_bits(v.to_bits() ^ sign);
    let r = if x <= tf.d {
        mad(tf.c, x, tf.f)
    } else {
        approx_powf(mad(tf.a, x, tf.b), tf.g) + tf.e
    };
    f32::from_bits(sign | r.to_bits())
}

// 光栅流水线的近似 log2 / pow2（`SkRasterPipeline_opts.h`），`nmad` 按全仓统一的指令集档位。
#[allow(clippy::excessive_precision)]
fn approx_log2(x: f32) -> f32 {
    let bits = x.to_bits();
    let e = bits as f32 * (1.0 / (1u32 << 23) as f32);
    let m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    nmad(m, 1.498030302, e - 124.225514990) - 1.725879990 / (0.3520887068 + m)
}

// `min(max(approx, 0), inf)` 照 Skia 的次序写（NaN 时与 clamp 的行为不同）。
#[allow(clippy::excessive_precision, clippy::manual_clamp)]
fn approx_pow2(x: f32) -> f32 {
    const INFINITY_BITS: f32 = 0x7f80_0000 as f32;
    let f = x - libm::floorf(x);
    let mut approx = nmad(f, 1.490129070, x + 121.274057500);
    approx += 27.728023300 / (4.84252568 - f);
    approx *= (1u32 << 23) as f32;
    approx = approx.max(0.).min(INFINITY_BITS);
    f32::from_bits(approx.round_ties_even() as u32)
}

fn approx_powf(x: f32, y: f32) -> f32 {
    if x == 0. || x == 1. {
        x
    } else {
        approx_pow2(approx_log2(x) * y)
    }
}

// ---------------- 中间色彩空间（SkGradientBaseShader `intermediate_color_space`） ----------------

/// 中间色彩空间：插值前色标换入的空间，插值后再换回目标 sRGB。`tf` 为 `None` 即线性。
#[derive(Clone, Copy)]
struct Intermediate {
    tf: Option<Tf>,
    gamut: M3,
}

fn intermediate(space: SkSpace) -> Intermediate {
    let (tf, gamut) = match space {
        SkSpace::Destination | SkSpace::Srgb | SkSpace::Hsl | SkSpace::Hwb => {
            (Some(TF_SRGB), gamut_srgb())
        }
        SkSpace::SrgbLinear | SkSpace::Oklab | SkSpace::Oklch => (None, gamut_srgb()),
        // `SkNamedGamut::kXYZ`。
        SkSpace::Lab | SkSpace::Lch => (None, IDENTITY),
        SkSpace::DisplayP3 => (Some(TF_SRGB), GAMUT_DISPLAY_P3),
        SkSpace::Rec2020 => (Some(TF_REC2020), GAMUT_REC2020),
        // `SkNamedPrimaries::kProPhotoRGB.toXYZD50`（skcms_PrimariesToXYZD50）。
        SkSpace::ProphotoRgb => (Some(TF_PROPHOTO), gamut_prophoto()),
        SkSpace::A98Rgb => (Some(TF_2DOT2), gamut_a98()),
    };
    Intermediate { tf, gamut }
}

/// `SkColorSpaceXformSteps`：线性化、色域矩阵、编码，相同的部分跳过。
struct Xform {
    linearize: Option<Tf>,
    gamut: Option<M3>,
    encode: Option<Tf>,
}

impl Xform {
    fn new(src: Intermediate, dst: Intermediate) -> Self {
        let same_gamut = src.gamut == dst.gamut;
        if same_gamut && src.tf == dst.tf {
            return Self {
                linearize: None,
                gamut: None,
                encode: None,
            };
        }
        // `SkColorSpace::gamutTransformTo`：`concat(dst.fFromXYZD50, src.fToXYZD50)`，逆矩阵与
        // 逆传递函数由 `computeLazyDstFields` 求得，失败时退回 sRGB 的。
        let gamut = (!same_gamut).then(|| {
            let from_xyz = mat_invert(&dst.gamut)
                .or_else(|| mat_invert(&gamut_srgb()))
                .unwrap_or(IDENTITY);
            mat_concat(&from_xyz, &src.gamut)
        });
        let encode = dst.tf.map(|tf| {
            tf_invert_skcms(&tf)
                .or_else(|| tf_invert_skcms(&TF_SRGB))
                .unwrap_or(tf)
        });
        Self {
            linearize: src.tf,
            gamut,
            encode,
        }
    }

    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let mut v = c;
        if let Some(tf) = &self.linearize {
            v = v.map(|x| parametric(tf, x));
        }
        if let Some(m) = &self.gamut {
            // matrix_3x3 级：`mad(r, m0, mad(g, m3, b * m6))`，最内层是 b 项。
            v = std::array::from_fn(|i| mad(v[0], m[i][0], mad(v[1], m[i][1], v[2] * m[i][2])));
        }
        if let Some(tf) = &self.encode {
            v = v.map(|x| parametric(tf, x));
        }
        v
    }
}

// ---------------- 插值空间换算（色标侧，Skia 用精确函数） ----------------

fn srgb_to_hsl([r, g, b]: [f32; 3], powerless: &mut bool) -> [f32; 3] {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let (mut hue, mut sat) = (0f32, 0f32);
    let light = (mn + mx) / 2.;
    let d = mx - mn;
    if d != 0. {
        sat = if light == 0. || light == 1. {
            0.
        } else {
            (mx - light) / light.min(1. - light)
        };
        hue = if mx == r {
            (g - b) / d + if g < b { 6. } else { 0. }
        } else if mx == g {
            (b - r) / d + 2.
        } else {
            (r - g) / d + 4.
        };
        hue *= 60.;
    }
    if sat == 0. {
        *powerless = true;
    }
    [hue, sat * 100., light * 100.]
}

fn srgb_to_hwb(rgb: [f32; 3], powerless: &mut bool) -> [f32; 3] {
    let hsl = srgb_to_hsl(rgb, powerless);
    let white = rgb[0].min(rgb[1]).min(rgb[2]);
    let black = 1. - rgb[0].max(rgb[1]).max(rgb[2]);
    [hsl[0], white * 100., black * 100.]
}

const D50: [f32; 3] = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

fn xyzd50_to_lab(xyz: [f32; 3]) -> [f32; 3] {
    const E: f32 = 216.0 / 24389.;
    const K: f32 = 24389.0 / 27.;
    let f: [f32; 3] = std::array::from_fn(|i| {
        let v = xyz[i] / D50[i];
        if v > E {
            // SkGradientBaseShader 在 CPU 上调 C 库的 cbrtf。
            fl_blur::glibc_mathf::cbrtf(v)
        } else {
            (K * v + 16.) / 116.
        }
    });
    [
        116. * f[1] - 16.,
        500. * (f[0] - f[1]),
        200. * (f[1] - f[2]),
    ]
}

/// 色相放在首位（HCL），与 Skia 的极坐标布局一致。
fn lab_to_hcl(lab: [f32; 3], limit: f32, powerless: &mut bool) -> [f32; 3] {
    // SkGradientBaseShader 在 CPU 上调 C 库的 atan2f，再乘 180/π（`sk_float_radians_to_degrees`）。
    let hue = fl_blur::glibc_mathf::atan2f(lab[2], lab[1]) * (180. / std::f32::consts::PI);
    let chroma = libm::sqrtf(lab[1] * lab[1] + lab[2] * lab[2]);
    if chroma <= limit {
        *powerless = true;
    }
    [if hue >= 0. { hue } else { hue + 360. }, chroma, lab[0]]
}

fn lin_srgb_to_oklab([r, g, b]: [f32; 3]) -> [f32; 3] {
    let cbrtf = fl_blur::glibc_mathf::cbrtf;
    let l = cbrtf(0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b);
    let m = cbrtf(0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b);
    let s = cbrtf(0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b);
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn to_space(space: SkSpace, c: [f32; 3], powerless: &mut bool) -> [f32; 3] {
    match space {
        SkSpace::Lab => xyzd50_to_lab(c),
        SkSpace::Lch => lab_to_hcl(xyzd50_to_lab(c), 1e-2, powerless),
        SkSpace::Oklab => lin_srgb_to_oklab(c),
        SkSpace::Oklch => lab_to_hcl(lin_srgb_to_oklab(c), 1e-6, powerless),
        SkSpace::Hsl => srgb_to_hsl(c, powerless),
        SkSpace::Hwb => srgb_to_hwb(c, powerless),
        _ => c,
    }
}

// ---------------- 插值空间换回（管线侧） ----------------

fn css_lab_to_xyz([l, a, b]: [f32; 3]) -> [f32; 3] {
    const K: f32 = 24389. / 27.;
    const E: f32 = 216. / 24389.;
    let f1 = (l + 16.) * (1. / 116.);
    let f0 = a * (1. / 500.) + f1;
    let f2 = f1 - b * (1. / 200.);
    let cube = |v: f32| v * v * v;
    [
        if cube(f0) > E {
            cube(f0)
        } else {
            (116. * f0 - 16.) * (1. / K)
        } * D50[0],
        if l > K * E { cube(f1) } else { l * (1. / K) } * D50[1],
        if cube(f2) > E {
            cube(f2)
        } else {
            (116. * f2 - 16.) * (1. / K)
        } * D50[2],
    ]
}

fn css_oklab_to_linear_srgb([l, a, b]: [f32; 3]) -> [f32; 3] {
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
    [
        4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s,
        -1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s,
        -0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s,
    ]
}

/// 光栅流水线的 `sin5q_`：sin(x·2π) 在 [-1/4, 1/4] 上的 5 次多项式。
#[allow(clippy::excessive_precision)]
fn sin5q(x: f32) -> f32 {
    const A: f32 = 6.28230858;
    const B: f32 = -41.1693687;
    const C: f32 = 74.4388885;
    let x2 = x * x;
    x * mad(mad(x2, C, B), x2, A)
}

/// 光栅流水线的 `sin_`（不是 C 库 sinf）。
fn rp_sin(x: f32) -> f32 {
    let one_over_pi2 = 1. / (2. * std::f32::consts::PI);
    let x = mad(x, -one_over_pi2, 0.25);
    sin5q(0.25 - (x - libm::floorf(x + 0.5)).abs())
}

/// 光栅流水线的 `cos_`。
fn rp_cos(x: f32) -> f32 {
    let one_over_pi2 = 1. / (2. * std::f32::consts::PI);
    let x = x * one_over_pi2;
    sin5q(0.25 - (x - libm::floorf(x + 0.5)).abs())
}

/// `css_hcl_to_lab` 级：色相乘 π/180 后用流水线自带的近似 sin / cos。
fn css_hcl_to_lab([h, c, l]: [f32; 3]) -> [f32; 3] {
    let rad = h * (std::f32::consts::PI / 180.);
    [l, c * rp_cos(rad), c * rp_sin(rad)]
}

fn css_hsl_to_srgb([h, s, l]: [f32; 3]) -> [f32; 3] {
    let h = h * (1. / 360.);
    let h = h - libm::floorf(h);
    let (s, l) = (s * (1. / 100.), l * (1. / 100.));
    let a = s * l.min(1. - l);
    [0f32, 8., 4.].map(|n| {
        let x = n + h * 12.;
        let k = x - libm::floorf(x * (1. / 12.)) * 12.;
        // 不能换成 `clamp`：NaN 经 `min` / `max` 得界值（`clamp` 会保留 NaN）。
        #[allow(clippy::manual_clamp)]
        let t = (k - 3.).min(9. - k).min(1.).max(-1.);
        l - a * t
    })
}

fn css_hwb_to_srgb([h, w, b]: [f32; 3]) -> [f32; 3] {
    let (w, b) = (w * 0.01, b * 0.01);
    let gray = w / (w + b);
    let rgb = css_hsl_to_srgb([h, 100., 50.]);
    if w + b >= 1. {
        [gray; 3]
    } else {
        rgb.map(|v| v * (1. - w - b) + w)
    }
}

fn from_space(space: SkSpace, c: [f32; 3]) -> [f32; 3] {
    match space {
        SkSpace::Lab => css_lab_to_xyz(c),
        SkSpace::Lch => css_lab_to_xyz(css_hcl_to_lab(c)),
        SkSpace::Oklab => css_oklab_to_linear_srgb(c),
        SkSpace::Oklch => css_oklab_to_linear_srgb(css_hcl_to_lab(c)),
        SkSpace::Hsl => css_hsl_to_srgb(c),
        SkSpace::Hwb => css_hwb_to_srgb(c),
        _ => c,
    }
}

// ---------------- 着色器 ----------------

/// 每个区间的 `t * F + B`。`ts[0]` 未用：下标 0 为首个色标之前的常色。
#[derive(Clone, Debug)]
struct Table {
    ts: Vec<f32>,
    factors: Vec<[f32; 4]>,
    biases: Vec<[f32; 4]>,
    evenly: bool,
}

#[derive(Clone, Debug)]
enum Eval {
    TwoStop { f: [f32; 4], b: [f32; 4] },
    Table(Table),
}

#[derive(Clone, Debug)]
pub(crate) struct Shader {
    eval: Eval,
    space: SkSpace,
    repeat: bool,
    clamp: bool,
    back: Xform,
}

impl std::fmt::Debug for Xform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Xform")
    }
}

impl Clone for Xform {
    fn clone(&self) -> Self {
        Self {
            linearize: self.linearize,
            gamut: self.gamut,
            encode: self.encode,
        }
    }
}

fn premul(c: [f32; 4], polar: bool) -> [f32; 4] {
    let a = c[3];
    [if polar { c[0] } else { c[0] * a }, c[1] * a, c[2] * a, a]
}

fn sub(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] - b[i])
}

/// `SkColor4fXformer` 第 4 步：按色相方法逐个调整后一个色标的色相，并把调整量累加到之后的
/// 色标上（单精度，与 Skia 相同）。
fn fix_hues(hues: &mut [f32], method: HueMethod, first_implicit: bool, last_implicit: bool) {
    let count = hues.len();
    let mut delta = 0f32;
    for i in 0..count.saturating_sub(1) {
        let h1 = hues[i];
        let mut h2 = hues[i + 1] + delta;
        match method {
            HueMethod::Shorter => {
                if h2 - h1 > 180. {
                    h2 -= 360.;
                    delta -= 360.;
                } else if h2 - h1 < -180. {
                    h2 += 360.;
                    delta += 360.;
                }
            }
            HueMethod::Longer => {
                if (i == 0 && first_implicit) || (i == count - 2 && last_implicit) {
                    // 隐式补的首尾色标不引入整圈（skbug.com/40044215）。
                } else if 0. < h2 - h1 && h2 - h1 < 180. {
                    h2 -= 360.;
                    delta -= 360.;
                } else if -180. < h2 - h1 && h2 - h1 <= 0. {
                    h2 += 360.;
                    delta += 360.;
                }
            }
            HueMethod::Increasing => {
                if h2 < h1 {
                    h2 += 360.;
                    delta += 360.;
                }
            }
            HueMethod::Decreasing => {
                if h1 < h2 {
                    h2 -= 360.;
                    delta -= 360.;
                }
            }
        }
        hues[i + 1] = h2;
    }
}

impl Shader {
    pub(crate) fn new(stops: &Stops) -> Option<Self> {
        let n = stops.colors.len();
        if n == 0 || stops.pos.len() != n {
            return None;
        }
        if n == 1 {
            return Some(Self::solid(stops.colors[0]));
        }
        // SkGradientBaseShader 构造：首尾不在 0 / 1 时补哑元，位置钉为单调。
        let mut colors = Vec::with_capacity(n + 2);
        let mut pos = Vec::with_capacity(n + 2);
        let needs_first = stops.pos[0] != 0.;
        let needs_last = stops.pos[n - 1] != 1.;
        if needs_first {
            colors.push(stops.colors[0]);
        }
        colors.extend_from_slice(&stops.colors);
        if needs_last {
            colors.push(stops.colors[n - 1]);
        }
        let mut prev = 0f32;
        pos.push(prev);
        let start = usize::from(!needs_first);
        let count = n + usize::from(needs_last);
        let step = stops.pos[start.min(n - 1)] - prev;
        let mut uniform = true;
        // Skia `fFirstStopIsImplicit` / `fLastStopIsImplicit`（色相方法 longer 用到）：末色标之前
        // 已被钉到 1 时，末尾补的色标不再算隐式。
        let first_implicit = needs_first;
        let mut last_implicit = needs_last;
        for i in start..count {
            // i == n 是末尾补的隐式色标，位置恒为 1。
            let curr = match stops.pos.get(i) {
                Some(&p) if i < n => {
                    let curr = p.clamp(prev, 1.);
                    if curr == 1. {
                        last_implicit = false;
                    }
                    curr
                }
                _ => 1.,
            };
            uniform &= (step - (curr - prev)).abs() <= 1. / 4096.;
            pos.push(curr);
            prev = curr;
        }
        let mut positions = (!uniform).then_some(pos);

        // SkColor4fXformer：换到中间空间，再换到插值空间。
        let space = stops.space;
        let inter = intermediate(space);
        let to = Xform::new(intermediate(SkSpace::Destination), inter);
        let mut powerless = vec![false; colors.len()];
        let mut xformed: Vec<[f32; 4]> = colors
            .iter()
            .zip(powerless.iter_mut())
            .map(|(c, p)| {
                let v = to_space(space, to.apply([c[0], c[1], c[2]]), p);
                [v[0], v[1], v[2], c[3]]
            })
            .collect();
        if space.polar() && powerless.iter().any(|p| *p) {
            // 无意义的色相取相邻色标的色相；两侧都有邻居时复制该色标。
            let even = |i: usize, len: usize| i as f32 / (len - 1) as f32;
            let len = xformed.len();
            let mut out: Vec<[f32; 4]> = Vec::with_capacity(len * 2);
            let mut out_pos = Vec::with_capacity(len * 2);
            for i in 0..len {
                let cur = xformed[i];
                let p = positions.as_ref().map_or_else(|| even(i, len), |v| v[i]);
                if powerless[i] {
                    if i > 0 {
                        let prev_h = out.last().map_or(cur[0], |c: &[f32; 4]| c[0]);
                        out.push([prev_h, cur[1], cur[2], cur[3]]);
                        out_pos.push(p);
                    }
                    if i + 1 < len {
                        out.push([xformed[i + 1][0], cur[1], cur[2], cur[3]]);
                        out_pos.push(p);
                    }
                } else {
                    out.push(cur);
                    out_pos.push(p);
                }
            }
            xformed = out;
            positions = Some(out_pos);
        }
        if space.polar() {
            let mut hues: Vec<f32> = xformed.iter().map(|c| c[0]).collect();
            fix_hues(&mut hues, stops.hue, first_implicit, last_implicit);
            for (c, h) in xformed.iter_mut().zip(hues) {
                c[0] = h;
            }
        }
        let prepared: Vec<[f32; 4]> = xformed.iter().map(|c| premul(*c, space.polar())).collect();
        let count = prepared.len();
        let eval = match &positions {
            None if count == 2 => Eval::TwoStop {
                f: sub(prepared[1], prepared[0]),
                b: prepared[0],
            },
            None => {
                let gaps = (count - 1) as f32;
                let mut factors = Vec::with_capacity(count);
                let mut biases = Vec::with_capacity(count);
                for i in 0..count - 1 {
                    let (l, r) = (prepared[i], prepared[i + 1]);
                    let f: [f32; 4] = std::array::from_fn(|c| (r[c] - l[c]) * gaps);
                    let b: [f32; 4] = std::array::from_fn(|c| l[c] - f[c] * (i as f32 / gaps));
                    factors.push(f);
                    biases.push(b);
                }
                factors.push([0.; 4]);
                biases.push(prepared[count - 1]);
                Eval::Table(Table {
                    ts: vec![],
                    factors,
                    biases,
                    evenly: true,
                })
            }
            Some(p) => {
                // 去掉构造时补的首尾哑元：搜索本身就能处理区间外的 t。
                let (first, last) = if count > 2 {
                    (
                        if prepared[0] != prepared[1] { 0 } else { 1 },
                        if prepared[count - 2] != prepared[count - 1] {
                            count - 1
                        } else {
                            count - 2
                        },
                    )
                } else {
                    (0, 1)
                };
                let mut table = Table {
                    ts: vec![0.],
                    factors: vec![[0.; 4]],
                    biases: vec![prepared[first]],
                    evenly: false,
                };
                let mut t_l = p[first];
                let mut c_l = prepared[first];
                for i in first..last {
                    let t_r = p[i + 1];
                    let c_r = prepared[i + 1];
                    if t_l < t_r {
                        let f: [f32; 4] = std::array::from_fn(|c| (c_r[c] - c_l[c]) / (t_r - t_l));
                        let b: [f32; 4] = std::array::from_fn(|c| c_l[c] - f[c] * t_l);
                        table.ts.push(t_l);
                        table.factors.push(f);
                        table.biases.push(b);
                    }
                    t_l = t_r;
                    c_l = c_r;
                }
                table.ts.push(t_l);
                table.factors.push([0.; 4]);
                table.biases.push(c_l);
                Eval::Table(table)
            }
        };
        Some(Self {
            clamp: !stops.repeat && positions.is_none(),
            eval,
            space,
            repeat: stops.repeat,
            back: Xform::new(inter, intermediate(SkSpace::Destination)),
        })
    }

    /// 单色（退化渐变）：按同样的换算流程得到预乘 sRGB。
    fn solid(c: [f32; 4]) -> Self {
        let p = premul(c, false);
        Self {
            eval: Eval::TwoStop { f: [0.; 4], b: p },
            space: SkSpace::Destination,
            repeat: false,
            clamp: true,
            back: Xform::new(
                intermediate(SkSpace::Destination),
                intermediate(SkSpace::Destination),
            ),
        }
    }

    /// 返回预乘的目标 sRGB（0..1，未抖动）。
    pub(crate) fn shade(&self, t: f32) -> [f32; 4] {
        let mut t = if t.is_nan() { 0. } else { t };
        if self.repeat {
            t = (t - libm::floorf(t)).clamp(0., 1.);
        } else if self.clamp {
            t = t.clamp(0., 1.);
        }
        let (f, b) = match &self.eval {
            Eval::TwoStop { f, b } => (*f, *b),
            Eval::Table(table) => {
                let idx = if table.evenly {
                    let n = table.factors.len() as f32 - 1.;
                    ((t * n) as i64).clamp(0, table.factors.len() as i64 - 1) as usize
                } else {
                    table.ts[1..].iter().filter(|&&s| t >= s).count()
                };
                (table.factors[idx], table.biases[idx])
            }
        };
        let c: [f32; 4] = std::array::from_fn(|i| mad(t, f[i], b[i]));
        // srgb 的中间空间就是目标 sRGB：`AppendInterpolatedToDstStages` 不为它加 `unpremul`，
        // `SkColorSpaceXformSteps` 没有线性化 / 色域 / 编码步骤，预乘与去预乘也随之省去。
        if matches!(self.space, SkSpace::Destination | SkSpace::Srgb) {
            return c;
        }
        // 去预乘（极坐标空间跳过色相）、换回 sRGB、再预乘。
        let polar = self.space.polar();
        let a = c[3];
        // `unpremul` / `unpremul_polar`：`1/a < inf` 时取倒数，否则 0。
        let inv = if 1. / a < f32::INFINITY { 1. / a } else { 0. };
        let un = [
            if polar { c[0] } else { c[0] * inv },
            c[1] * inv,
            c[2] * inv,
        ];
        let rgb = self.back.apply(from_space(self.space, un));
        [rgb[0] * a, rgb[1] * a, rgb[2] * a, a]
    }
}

/// 抖动、截断与写回 8 位。`noise` 为 `gradient_noise::dither` 的取值（以 1/255 为单位），
/// `coverage` 为裁剪轮廓的抗锯齿覆盖率。
pub(crate) fn store(c: [f32; 4], noise: f32, coverage: f32) -> [u8; 4] {
    let a = c[3].clamp(0., 1.);
    let rate = 1. / 255.;
    let mut out = [0u8; 4];
    for i in 0..3 {
        let v = mad(noise, rate, c[i]).min(a).max(0.);
        out[i] = ((v * coverage).clamp(0., 1.) * 255.).round_ties_even() as u8;
    }
    out[3] = ((a * coverage).clamp(0., 1.) * 255.).round_ties_even() as u8;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stops(pos: &[f32], colors: &[[f32; 4]], space: SkSpace) -> Stops {
        Stops {
            pos: pos.to_vec(),
            colors: colors.to_vec(),
            space,
            hue: HueMethod::Shorter,
            repeat: false,
        }
    }

    #[test]
    fn two_evenly_spaced_stops_use_fused_lerp() {
        let s = Shader::new(&stops(
            &[0., 1.],
            &[[1., 0., 0., 1.], [0., 0., 1., 1.]],
            SkSpace::Destination,
        ))
        .unwrap();
        assert!(matches!(s.eval, Eval::TwoStop { .. }));
        assert_eq!(s.shade(0.5), [0.5, 0., 0.5, 1.]);
        assert_eq!(s.shade(-1.), [1., 0., 0., 1.]);
    }

    #[test]
    fn hard_stops_switch_at_the_stop() {
        let s = Shader::new(&stops(
            &[0., 0.5, 0.5, 1.],
            &[
                [1., 0., 0., 1.],
                [1., 0., 0., 1.],
                [0., 0., 1., 1.],
                [0., 0., 1., 1.],
            ],
            SkSpace::Destination,
        ))
        .unwrap();
        assert_eq!(s.shade(0.499)[0], 1.);
        assert_eq!(s.shade(0.5)[2], 1.);
    }

    #[test]
    fn hue_methods_follow_css_color_4() {
        let fixed = |h1: f32, h2: f32, method| {
            let mut h = [h1, h2];
            fix_hues(&mut h, method, false, false);
            (h[0], h[1])
        };
        assert_eq!(fixed(10., 350., HueMethod::Shorter), (10., -10.));
        assert_eq!(fixed(10., 350., HueMethod::Longer), (10., 350.));
        assert_eq!(fixed(350., 10., HueMethod::Increasing), (350., 370.));
        assert_eq!(fixed(10., 350., HueMethod::Decreasing), (10., -10.));
        // 调整量累加到之后的色标；隐式补的首色标不为 longer 引入整圈。
        let mut h = [0., 90., 180.];
        fix_hues(&mut h, HueMethod::Longer, true, false);
        assert_eq!(h, [0., 90., -180.]);
    }

    #[test]
    fn dither_keeps_exact_endpoints() {
        assert_eq!(store([1., 1., 1., 1.], 63. / 128., 1.), [255; 4]);
        assert_eq!(store([0., 0., 0., 1.], -63. / 128., 1.), [0, 0, 0, 255]);
    }

    #[test]
    fn oklab_endpoints_round_trip() {
        let s = Shader::new(&stops(
            &[0., 1.],
            &[[1., 0., 0., 1.], [0., 0., 1., 1.]],
            SkSpace::Oklab,
        ))
        .unwrap();
        let start = store(s.shade(0.), 0., 1.);
        assert!(start[0] >= 254 && start[2] <= 1);
    }
}
