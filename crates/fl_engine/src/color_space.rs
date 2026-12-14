//! CSS Color 4 / 5 的颜色空间、转换与插值。
//!
//! 逐行移植锁定版本 Chromium（分支 8127）的
//! - `third_party/blink/renderer/platform/graphics/color.cc`（`blink::Color`）
//! - `ui/gfx/color_conversions.cc`
//! - `skia/ext/skcms_ext.cc` 与 `third_party/skia/modules/skcms/skcms.cc`（矩阵求逆、白点适配、
//!   传递函数及其近似 `powf_`）
//!
//! 运算一律按 C++ 原式的单 / 双精度提升顺序书写（`float * double` 先升双精度再截回单精度），
//! Rust 不做浮点收缩，与 Chrome x86-64 基线（无 FMA）一致。Blink 调 C 库的 `powf` / `cosf` / `sinf` /
//! `atan2f` 走 [`fl_blur::glibc_mathf`]（参考端 glibc 2.43 的算法逐位移植），其余超越函数走 `libm`，各平台逐位相同。
//!
//! 色域映射：Blink 的 `kBakedGamutMapping` 在锁定版本默认关闭，`toSkColor4f()` 不做 CSS Color 4
//! 色域映射，越界分量留到绘制时由 Skia `Sk4f_toL32` 截断。这里照此实现（[`Color::to_rgba8`]）；
//! Blink 的实验性 Oklab 色域映射（`OklabGamutMap`）也一并移植，但只在显式要求时使用。
//!
//! 常数按上游源码原样书写（多出单精度的位数由编译器按同一规则舍入），所以放开 `excessive_precision`。
#![allow(clippy::excessive_precision)]

/// 3×3 单精度矩阵，行优先（与 `skcms_Matrix3x3` 相同）。
pub(crate) type M3 = [[f32; 3]; 3];
/// 三分量单精度向量。
pub(crate) type V3 = [f32; 3];

/// Blink `Color::ColorSpace`。`Rec2100Linear` 在锁定版本仍是实验特性，不对网页开放，故不列出。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Space {
    /// `rgb()` / 十六进制 / 命名颜色：分量 0–255。
    SrgbLegacy,
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProPhotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Oklab,
    Lch,
    Oklch,
    Hsl,
    Hwb,
}

impl Space {
    /// Blink `Color::HueComponentIndex`。
    pub(crate) fn hue_index(self) -> Option<usize> {
        match self {
            Space::Hsl | Space::Hwb => Some(0),
            Space::Lch | Space::Oklch => Some(2),
            _ => None,
        }
    }

    /// Blink `Color::IsLegacyColorSpace`：`rgb()` / 十六进制 / 命名颜色、`hsl()`、`hwb()`。
    pub(crate) fn is_legacy(self) -> bool {
        matches!(self, Space::SrgbLegacy | Space::Hsl | Space::Hwb)
    }

    fn lightness_first(self) -> bool {
        matches!(self, Space::Lab | Space::Oklab | Space::Lch | Space::Oklch)
    }

    fn chroma_second(self) -> bool {
        matches!(self, Space::Lch | Space::Oklch)
    }

    fn is_rgb_or_xyz(self) -> bool {
        matches!(
            self,
            Space::Srgb
                | Space::SrgbLinear
                | Space::DisplayP3
                | Space::DisplayP3Linear
                | Space::A98Rgb
                | Space::ProPhotoRgb
                | Space::Rec2020
                | Space::XyzD50
                | Space::XyzD65
                | Space::SrgbLegacy
        )
    }

    fn is_lab(self) -> bool {
        matches!(self, Space::Lab | Space::Oklab)
    }

    fn is_lch(self) -> bool {
        matches!(self, Space::Lch | Space::Oklch)
    }
}

/// Blink `Color::HueInterpolationMethod`。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum HueMethod {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

// ───────────────────────────── skcms ─────────────────────────────

/// `skcms_TransferFunction`：sRGB 型分段函数。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tf {
    pub(crate) g: f32,
    pub(crate) a: f32,
    pub(crate) b: f32,
    pub(crate) c: f32,
    pub(crate) d: f32,
    pub(crate) e: f32,
    pub(crate) f: f32,
}

const fn tf(g: f32, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Tf {
    Tf {
        g,
        a,
        b,
        c,
        d,
        e,
        f,
    }
}

/// `SkNamedTransferFn::kSRGB`：`(float)(1/1.055)` 等按双精度求值后截成单精度。
pub(crate) const TF_SRGB: Tf = tf(
    2.4,
    (1.0f64 / 1.055) as f32,
    (0.055f64 / 1.055) as f32,
    (1.0f64 / 12.92) as f32,
    0.04045,
    0.0,
    0.0,
);
const TF_LINEAR: Tf = tf(1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0);
pub(crate) const TF_2DOT2: Tf = tf(2.2, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0);
pub(crate) const TF_REC2020: Tf = tf(2.22222, 0.909672, 0.0903276, 0.222222, 0.0812429, 0.0, 0.0);
pub(crate) const TF_PROPHOTO: Tf = tf(1.8, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0);

pub(crate) const IDENTITY: M3 = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// `SkFixedToFloat`：16.16 定点除以 2^16，结果精确。
fn fixed(x: i32) -> f32 {
    x as f32 * (1.0 / 65536.0)
}

/// `SkNamedGamut::kSRGB`（ICC 16.16 定点值）。
pub(crate) fn gamut_srgb() -> M3 {
    [
        [fixed(0x6FA2), fixed(0x6299), fixed(0x24A0)],
        [fixed(0x38F5), fixed(0xB785), fixed(0x0F84)],
        [fixed(0x0390), fixed(0x18DA), fixed(0xB6CF)],
    ]
}

/// `SkNamedGamut::kAdobeRGB`。
pub(crate) fn gamut_a98() -> M3 {
    [
        [fixed(0x9c18), fixed(0x348d), fixed(0x2631)],
        [fixed(0x4fa5), fixed(0xa02c), fixed(0x102f)],
        [fixed(0x04fc), fixed(0x0f95), fixed(0xbe9c)],
    ]
}

pub(crate) const GAMUT_DISPLAY_P3: M3 = [
    [0.515102, 0.291965, 0.157153],
    [0.241182, 0.692236, 0.0665819],
    [-0.00104941, 0.0418818, 0.784378],
];

pub(crate) const GAMUT_REC2020: M3 = [
    [0.673459, 0.165661, 0.125100],
    [0.279033, 0.675338, 0.0456288],
    [-0.00193139, 0.0299794, 0.797162],
];

/// `skcms` 的 `mv_mul` 与 `skcms::Matrix3x3_apply`：逐行按 `((m0*v0 + m1*v1) + m2*v2)` 累加。
fn mat_apply(m: &M3, v: V3) -> V3 {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

/// `skcms_Matrix3x3_concat(A, B)` = A·B。
pub(crate) fn mat_concat(a: &M3, b: &M3) -> M3 {
    let mut m = [[0.0f32; 3]; 3];
    for (r, row) in m.iter_mut().enumerate() {
        for (c, cell) in row.iter_mut().enumerate() {
            *cell = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
        }
    }
    m
}

/// `skcms_Matrix3x3_invert`：内部用双精度，结果截回单精度。
pub(crate) fn mat_invert(src: &M3) -> Option<M3> {
    let a00 = f64::from(src[0][0]);
    let a01 = f64::from(src[1][0]);
    let a02 = f64::from(src[2][0]);
    let a10 = f64::from(src[0][1]);
    let a11 = f64::from(src[1][1]);
    let a12 = f64::from(src[2][1]);
    let a20 = f64::from(src[0][2]);
    let a21 = f64::from(src[1][2]);
    let a22 = f64::from(src[2][2]);

    let mut b0 = a00 * a11 - a01 * a10;
    let mut b1 = a00 * a12 - a02 * a10;
    let mut b2 = a01 * a12 - a02 * a11;
    let mut b3 = a20;
    let mut b4 = a21;
    let mut b5 = a22;

    let determinant = b0 * b5 - b1 * b4 + b2 * b3;
    if determinant == 0.0 {
        return None;
    }
    let invdet = 1.0 / determinant;
    if invdet > f64::from(f32::MAX) || invdet < -f64::from(f32::MAX) || !(invdet as f32).is_finite()
    {
        return None;
    }
    b0 *= invdet;
    b1 *= invdet;
    b2 *= invdet;
    b3 *= invdet;
    b4 *= invdet;
    b5 *= invdet;

    let mut dst = [[0.0f32; 3]; 3];
    dst[0][0] = (a11 * b5 - a12 * b4) as f32;
    dst[1][0] = (a02 * b4 - a01 * b5) as f32;
    dst[2][0] = b2 as f32;
    dst[0][1] = (a12 * b3 - a10 * b5) as f32;
    dst[1][1] = (a00 * b5 - a02 * b3) as f32;
    dst[2][1] = (-b1) as f32;
    dst[0][2] = (a10 * b4 - a11 * b3) as f32;
    dst[1][2] = (a01 * b3 - a00 * b4) as f32;
    dst[2][2] = b0 as f32;
    dst.iter().flatten().all(|v| v.is_finite()).then_some(dst)
}

/// `skcms::Matrix3x3_apply_inverse`：单位阵直接返回，否则先求逆再乘。
fn mat_apply_inverse(m: &M3, v: V3) -> V3 {
    if *m == IDENTITY {
        return v;
    }
    // Chrome 在求逆失败时 CHECK 崩溃；这里用到的矩阵都可逆，失败时按单位阵处理。
    mat_apply(&mat_invert(m).unwrap_or(IDENTITY), v)
}

fn is_zero_to_one(x: f32) -> bool {
    (0.0..=1.0).contains(&x)
}

/// `skcms_AdaptToXYZD50`：Bradford 色适应。
fn adapt_to_xyzd50(wx: f32, wy: f32) -> Option<M3> {
    if !is_zero_to_one(wx) || !is_zero_to_one(wy) || wy == 0.0 {
        return None;
    }
    let w_xyz = [wx / wy, 1.0, (1.0 - wx - wy) / wy];
    let w_xyz_d50 = [0.96422f32, 1.0, 0.82521];
    let xyz_to_lms: M3 = [
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ];
    let lms_to_xyz: M3 = [
        [0.9869929, -0.1470543, 0.1599627],
        [0.4323053, 0.5183603, 0.0492912],
        [-0.0085287, 0.0400428, 0.9684867],
    ];
    let src_cone = mat_apply(&xyz_to_lms, w_xyz);
    let dst_cone = mat_apply(&xyz_to_lms, w_xyz_d50);
    if src_cone.contains(&0.0) {
        return None;
    }
    let m: M3 = [
        [dst_cone[0] / src_cone[0], 0.0, 0.0],
        [0.0, dst_cone[1] / src_cone[1], 0.0],
        [0.0, 0.0, dst_cone[2] / src_cone[2]],
    ];
    let m = mat_concat(&m, &xyz_to_lms);
    let m = mat_concat(&lms_to_xyz, &m);
    m.iter().flatten().all(|v| v.is_finite()).then_some(m)
}

/// `skcms_PrimariesToXYZD50`。
#[allow(clippy::too_many_arguments)]
fn primaries_to_xyzd50(
    rx: f32,
    ry: f32,
    gx: f32,
    gy: f32,
    bx: f32,
    by: f32,
    wx: f32,
    wy: f32,
) -> Option<M3> {
    let primaries: M3 = [
        [rx, gx, bx],
        [ry, gy, by],
        [1.0 - rx - ry, 1.0 - gx - gy, 1.0 - bx - by],
    ];
    let inv = mat_invert(&primaries)?;
    let w_xyz = [wx / wy, 1.0, (1.0 - wx - wy) / wy];
    let xyz = mat_apply(&inv, w_xyz);
    let to_xyz: M3 = [[xyz[0], 0.0, 0.0], [0.0, xyz[1], 0.0], [0.0, 0.0, xyz[2]]];
    let to_xyz = mat_concat(&primaries, &to_xyz);
    let dx_to_d50 = adapt_to_xyzd50(wx, wy)?;
    let m = mat_concat(&dx_to_d50, &to_xyz);
    m.iter().flatten().all(|v| v.is_finite()).then_some(m)
}

/// D65 → D50 的 Bradford 矩阵（`getXYDZ65toXYZD50matrix`）。
fn d65_to_d50() -> M3 {
    adapt_to_xyzd50(0.3127, 0.3290).unwrap_or(IDENTITY)
}

/// `SkNamedPrimaries::kProPhotoRGB.toXYZD50`。
pub(crate) fn gamut_prophoto() -> M3 {
    primaries_to_xyzd50(
        0.7347, 0.2653, 0.1596, 0.8404, 0.0366, 0.0001, 0.34567, 0.35850,
    )
    .unwrap_or(IDENTITY)
}

/// C++ `std::max(a, 0.f)`：`a < 0 ? 0 : a`，NaN 原样保留。
fn max0(a: f32) -> f32 {
    if a < 0.0 {
        0.0
    } else {
        a
    }
}

/// `skia/ext/skcms_ext.cc` 的 `TransferFunction_eval`（精确 `powf`）。
fn tf_eval_ext(t: &Tf, x: f32) -> f32 {
    let sign = if x < 0.0 { -1.0f32 } else { 1.0 };
    let abs_x = x.abs();
    if abs_x <= t.d {
        return sign * (t.c * abs_x + t.f);
    }
    let base = max0(t.a * abs_x + t.b);
    if t.g == 1.0 {
        return sign * (base + t.e);
    }
    sign * (super::glibc_mathf::powf(base, t.g) + t.e)
}

/// `skia/ext/skcms_ext.cc` 的 `TransferFunction_invert`。
fn tf_invert_ext(src: &Tf) -> Option<Tf> {
    let mut inv = tf(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let d_l = src.c * src.d + src.f;
    let d_r = super::glibc_mathf::powf(src.a * src.d + src.b, src.g) + src.e;
    if (d_l - d_r).abs() > 1.0 / 512.0 {
        return None;
    }
    inv.d = d_l;
    if inv.d > 0.0 {
        inv.c = 1.0 / src.c;
        inv.f = -src.f / src.c;
    }
    let k = super::glibc_mathf::powf(src.a, -src.g);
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
    let mut s = tf_eval_ext(src, 1.0);
    if !s.is_finite() {
        return None;
    }
    let sign = if s < 0.0 { -1.0f32 } else { 1.0 };
    s *= sign;
    if s < inv.d {
        inv.f = 1.0 - sign * inv.c * s;
    } else {
        inv.e = 1.0 - sign * super::glibc_mathf::powf(inv.a * s + inv.b, inv.g);
    }
    Some(inv)
}

fn tf_apply(t: &Tf, v: V3) -> V3 {
    v.map(|x| tf_eval_ext(t, x))
}

/// `skcms::TransferFunction_apply_inverse`：线性函数直接返回。
fn tf_apply_inverse(t: &Tf, v: V3) -> V3 {
    if *t == TF_LINEAR {
        return v;
    }
    match tf_invert_ext(t) {
        Some(inv) => tf_apply(&inv, v),
        None => v,
    }
}

// skcms.cc 的便携近似数学：sRGB 线性 → sRGB 只在这里走近似 `powf_`（crbug.com/450045076）。

fn floorf_(x: f32) -> f32 {
    let roundtrip = (x as i32) as f32;
    if roundtrip > x {
        roundtrip - 1.0
    } else {
        roundtrip
    }
}

fn log2f_(x: f32) -> f32 {
    let bits = x.to_bits() as i32;
    let e = bits as f32 * (1.0 / (1u32 << 23) as f32);
    let m = f32::from_bits(((bits & 0x007f_ffff) | 0x3f00_0000) as u32);
    e - 124.225514990 - 1.498030302 * m - 1.725879990 / (0.3520887068 + m)
}

fn exp2f_(x: f32) -> f32 {
    if x > 128.0 {
        return f32::INFINITY;
    } else if x < -127.0 {
        return 0.0;
    }
    let fract = x - floorf_(x);
    let fbits = (1.0f32 * (1u32 << 23) as f32)
        * (x + 121.274057500 - 1.490129070 * fract + 27.728023300 / (4.84252568 - fract));
    if fbits >= i32::MAX as f32 {
        return f32::INFINITY;
    } else if fbits < 0.0 {
        return 0.0;
    }
    f32::from_bits((fbits as i32) as u32)
}

fn powf_(x: f32, y: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x == 1.0 {
        return 1.0;
    }
    exp2f_(log2f_(x) * y)
}

/// skcms `classify` 中 sRGB 型函数的合法性检查。
fn srgbish(t: &Tf) -> bool {
    (t.a + t.b + t.c + t.d + t.e + t.f + t.g).is_finite()
        && t.a >= 0.0
        && t.c >= 0.0
        && t.d >= 0.0
        && t.g >= 0.0
        && t.a * t.d + t.b >= 0.0
}

/// `skcms_TransferFunction_eval`（C 版，近似 `powf_`）。只用于 sRGB 型函数。
fn tf_eval_skcms(t: &Tf, x: f32) -> f32 {
    if !srgbish(t) {
        return 0.0;
    }
    let sign = if x < 0.0 { -1.0f32 } else { 1.0 };
    let x = x * sign;
    sign * if x < t.d {
        t.c * x + t.f
    } else {
        powf_(t.a * x + t.b, t.g) + t.e
    }
}

/// `skcms_TransferFunction_invert`（C 版）的 sRGB 型分支。
pub(crate) fn tf_invert_skcms(src: &Tf) -> Option<Tf> {
    if !srgbish(src) {
        return None;
    }
    let mut inv = tf(0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    let d_l = src.c * src.d + src.f;
    let d_r = powf_(src.a * src.d + src.b, src.g) + src.e;
    if (d_l - d_r).abs() > 1.0 / 512.0 {
        return None;
    }
    inv.d = d_l;
    if inv.d > 0.0 {
        inv.c = 1.0 / src.c;
        inv.f = -src.f / src.c;
    }
    let k = powf_(src.a, -src.g);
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
    if !srgbish(&inv) {
        return None;
    }
    let mut s = tf_eval_skcms(src, 1.0);
    if !s.is_finite() {
        return None;
    }
    let sign = if s < 0.0 { -1.0f32 } else { 1.0 };
    s *= sign;
    if s < inv.d {
        inv.f = 1.0 - sign * inv.c * s;
    } else {
        inv.e = 1.0 - sign * powf_(inv.a * s + inv.b, inv.g);
    }
    srgbish(&inv).then_some(inv)
}

/// Blink `GetSkColorSpaceParams`：可由 SkColorSpace 表示的空间的到 XYZD50 矩阵与传递函数。
fn sk_params(space: Space) -> (M3, Tf) {
    match space {
        Space::Srgb => (gamut_srgb(), TF_SRGB),
        Space::SrgbLinear => (gamut_srgb(), TF_LINEAR),
        Space::DisplayP3 => (GAMUT_DISPLAY_P3, TF_SRGB),
        Space::DisplayP3Linear => (GAMUT_DISPLAY_P3, TF_LINEAR),
        Space::A98Rgb => (gamut_a98(), TF_2DOT2),
        Space::ProPhotoRgb => (gamut_prophoto(), TF_PROPHOTO),
        Space::Rec2020 => (GAMUT_REC2020, TF_REC2020),
        Space::XyzD50 => (IDENTITY, TF_LINEAR),
        Space::XyzD65 => (d65_to_d50(), TF_LINEAR),
        // 其余空间不经 SkColorSpace（Blink 此处 NOTREACHED）。
        _ => (IDENTITY, TF_LINEAR),
    }
}

// ───────────────────────── gfx::color_conversions ─────────────────────────

const D50_X: f32 = 0.9642;
const D50_Y: f32 = 1.0;
const D50_Z: f32 = 0.8251;

const XYZD65_TO_LMS: M3 = [
    [0.8190224432164319, 0.3619062562801221, -0.12887378261216414],
    [0.0329836671980271, 0.9292868468965546, 0.03614466816999844],
    [
        0.048177199566046255,
        0.26423952494422764,
        0.6335478258136937,
    ],
];

const OKLAB_TO_LMS: M3 = [
    [
        0.99999999845051981432,
        0.39633779217376785678,
        0.21580375806075880339,
    ],
    [
        1.0000000088817607767,
        -0.1055613423236563494,
        -0.063854174771705903402,
    ],
    [
        1.0000000546724109177,
        -0.089484182094965759684,
        -1.2914855378640917399,
    ],
];

fn pow_ext(x: f32, p: f32) -> f32 {
    if x < 0.0 {
        -super::glibc_mathf::powf(-x, p)
    } else {
        super::glibc_mathf::powf(x, p)
    }
}

/// `base::DegToRad<float>`：`deg * (pi_v<float> / 180)`。
fn deg_to_rad(deg: f32) -> f32 {
    deg * (std::f32::consts::PI / 180.0)
}

/// `base::RadToDeg<float>`：`rad * (180 / pi_v<float>)`。
fn rad_to_deg(rad: f32) -> f32 {
    rad * (180.0 / std::f32::consts::PI)
}

pub(crate) fn lab_to_xyzd50(l: f32, a: f32, b: f32) -> V3 {
    let y = (l + 16.0) / 116.0;
    let x = y + a / 500.0;
    let z = y - b / 200.0;
    let inv = |t: f32| -> f32 {
        let delta: f32 = 24.0 / 116.0;
        if t <= delta {
            return (108.0f32 / 841.0) * (t - (16.0f32 / 116.0));
        }
        t * t * t
    };
    [inv(x) * D50_X, inv(y) * D50_Y, inv(z) * D50_Z]
}

pub(crate) fn xyzd50_to_lab(x: f32, y: f32, z: f32) -> V3 {
    let f = |t: f32| -> f32 {
        let r: f32 = 24.0 / 116.0;
        let delta_limit = r * r * r;
        if t <= delta_limit {
            (841.0f32 / 108.0) * t + (16.0f32 / 116.0)
        } else {
            super::glibc_mathf::powf(t, 1.0f32 / 3.0)
        }
    };
    let x = f(x / D50_X);
    let y = f(y / D50_Y);
    let z = f(z / D50_Z);
    [116.0 * y - 16.0, 500.0 * (x - y), 200.0 * (y - z)]
}

fn dot2(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// Blink `gfx::OklabGamutMap`（`kBakedGamutMapping` 打开时才使用）。
pub(crate) fn oklab_gamut_map(l: f32, a: f32, b: f32) -> V3 {
    let normal_r = [0.409702f32, -0.912219];
    let normal_m = [-0.397919f32, -0.917421];
    let normal_b = [-0.906800f32, 0.421562];
    let normal_c = [-0.171122f32, 0.985250];
    let normal_g = [0.460276f32, 0.887776];
    let normal_y = [0.947925f32, 0.318495];
    let yr = (
        0.091132f32,
        [0.070370f32, 0.034139],
        [0.018170f32, 0.378550],
    );
    let rm = (
        0.113902f32,
        [0.090836f32, 0.036251],
        [0.226781f32, 0.018764],
    );
    let mb = (
        0.161739f32,
        [-0.008202f32, -0.264819],
        [0.187156f32, -0.284304],
    );
    let bc = (
        0.102047f32,
        [-0.014804f32, -0.162608],
        [-0.276786f32, 0.004193],
    );
    let cg = (
        0.092029f32,
        [-0.038533f32, -0.001650],
        [-0.232572f32, -0.094331],
    );
    let gy = (
        0.081709f32,
        [-0.034601f32, -0.002215],
        [0.012185f32, 0.338031],
    );

    // `const float one_minus_L = 1.0 - L;`：先升双精度再截回。
    let one_minus_l = (1.0f64 - f64::from(l)) as f32;
    let ab = [a, b];
    let (c0, cw, ck) = if dot2(ab, normal_r) < 0.0 {
        if dot2(ab, normal_g) < 0.0 {
            if dot2(ab, normal_c) < 0.0 {
                bc
            } else {
                cg
            }
        } else if dot2(ab, normal_y) < 0.0 {
            gy
        } else {
            yr
        }
    } else if dot2(ab, normal_b) < 0.0 {
        if dot2(ab, normal_m) < 0.0 {
            rm
        } else {
            mb
        }
    } else {
        bc
    };
    let mut alpha = 1.0f32;
    let w_denom = dot2(cw, ab);
    if w_denom > 0.0 {
        let w_num = c0 * one_minus_l;
        if w_num < w_denom {
            alpha = alpha.min(w_num / w_denom);
        }
    }
    let k_denom = dot2(ck, ab);
    if k_denom > 0.0 {
        let k_num = c0 * l;
        if k_num < k_denom {
            alpha = alpha.min(k_num / k_denom);
        }
    }
    [l, alpha * a, alpha * b]
}

pub(crate) fn oklab_to_xyzd50(l: f32, a: f32, b: f32, gamut_map: bool) -> V3 {
    let [l, a, b] = if gamut_map {
        oklab_gamut_map(l, a, b)
    } else {
        [l, a, b]
    };
    let lms = mat_apply(&OKLAB_TO_LMS, [l, a, b]);
    let cubed = lms.map(|v| v * v * v);
    let xyz_d65 = mat_apply_inverse(&XYZD65_TO_LMS, cubed);
    mat_apply(&d65_to_d50(), xyz_d65)
}

pub(crate) fn xyzd50_to_oklab(x: f32, y: f32, z: f32) -> V3 {
    let xyz_d65 = mat_apply_inverse(&d65_to_d50(), [x, y, z]);
    let cubed = mat_apply(&XYZD65_TO_LMS, xyz_d65);
    let lms = cubed.map(|v| pow_ext(v, 1.0f32 / 3.0));
    mat_apply_inverse(&OKLAB_TO_LMS, lms)
}

pub(crate) fn lch_to_lab(l: f32, c: f32, h: f32) -> V3 {
    [
        l,
        c * super::glibc_mathf::cosf(deg_to_rad(h)),
        c * super::glibc_mathf::sinf(deg_to_rad(h)),
    ]
}

pub(crate) fn lab_to_lch(l: f32, a: f32, b: f32) -> V3 {
    [
        l,
        (a * a + b * b).sqrt(),
        rad_to_deg(super::glibc_mathf::atan2f(b, a)),
    ]
}

/// `r / 255.0`：双精度除法后截回单精度。
fn srgb_legacy_to_srgb(v: V3) -> V3 {
    v.map(|x| (f64::from(x) / 255.0) as f32)
}

fn srgb_to_srgb_legacy(v: V3) -> V3 {
    v.map(|x| (f64::from(x) * 255.0) as f32)
}

fn xyzd50_to_srgb(v: V3) -> V3 {
    let c = mat_apply_inverse(&gamut_srgb(), v);
    tf_apply_inverse(&TF_SRGB, c)
}

fn srgb_to_xyzd50(v: V3) -> V3 {
    let c = tf_apply(&TF_SRGB, v);
    mat_apply(&gamut_srgb(), c)
}

pub(crate) fn hsl_to_srgb(h: f32, s: f32, l: f32) -> V3 {
    if s == 0.0 {
        return [l, l, l];
    }
    let f = |n: f32| -> f32 {
        // `fmod(n + h / 30.0f, 12.0)`：第二个参数是 double，整式按双精度 fmod 再截回。
        let k = libm::fmod(f64::from(n + h / 30.0), 12.0) as f32;
        let a = s * l.min(1.0 - l);
        l - a * (-1.0f32).max((k - 3.0).min(9.0 - k).min(1.0))
    };
    [f(0.0), f(8.0), f(4.0)]
}

/// C++ `std::min({a, b, c})`：依次 `(b < a) ? b : a`。
fn min3(a: f32, b: f32, c: f32) -> f32 {
    let m = if b < a { b } else { a };
    if c < m {
        c
    } else {
        m
    }
}

/// C++ `std::max({a, b, c})`：依次 `(a < b) ? b : a`。
fn max3(a: f32, b: f32, c: f32) -> f32 {
    let m = if a < b { b } else { a };
    if m < c {
        c
    } else {
        m
    }
}

pub(crate) fn srgb_to_hsl(r: f32, g: f32, b: f32) -> V3 {
    let min = min3(r, g, b);
    let max = max3(r, g, b);
    let mut hue = 0.0f32;
    let mut saturation = 0.0f32;
    // `std::midpoint`：常规量级下即 `(a + b) / 2`。
    let lightness = (min + max) / 2.0;
    let d = max - min;
    if d != 0.0 {
        saturation = if lightness == 0.0 || lightness == 1.0 {
            0.0
        } else {
            (max - lightness) / lightness.min(1.0 - lightness)
        };
        if max == r {
            hue = (g - b) / d + if g < b { 6.0 } else { 0.0 };
        } else if max == g {
            hue = (b - r) / d + 2.0;
        } else {
            hue = (r - g) / d + 4.0;
        }
        hue *= 60.0;
    }
    if saturation < 0.0 {
        hue += 180.0;
        saturation = saturation.abs();
    }
    if hue >= 360.0 {
        hue -= 360.0;
    }
    [hue, saturation, lightness]
}

pub(crate) fn hwb_to_srgb(h: f32, w: f32, b: f32) -> V3 {
    if w + b >= 1.0 {
        let gray = w / (w + b);
        return [gray, gray, gray];
    }
    let [mut red, mut green, mut blue] = hsl_to_srgb(h, 1.0, 0.5);
    red += w - (w + b) * red;
    green += w - (w + b) * green;
    blue += w - (w + b) * blue;
    [red, green, blue]
}

fn srgb_to_hue(r: f32, g: f32, b: f32) -> f32 {
    let min = min3(r, g, b);
    let max = max3(r, g, b);
    let mut hue = 0.0f32;
    let d = max - min;
    if d != 0.0 {
        if max == r {
            hue = (g - b) / d + if g < b { 6.0 } else { 0.0 };
        } else if max == g {
            hue = (b - r) / d + 2.0;
        } else {
            hue = (r - g) / d + 4.0;
        }
        hue *= 60.0;
    }
    if hue >= 360.0 {
        hue -= 360.0;
    }
    hue
}

pub(crate) fn srgb_to_hwb(r: f32, g: f32, b: f32) -> V3 {
    [srgb_to_hue(r, g, b), min3(r, g, b), 1.0 - max3(r, g, b)]
}

// ───────────────────────────── blink::Color ─────────────────────────────

/// lch / oklch 的色度低于此值视为无彩色（Blink `kAchromaticChromaThreshold`）。
const ACHROMATIC_CHROMA_THRESHOLD: f32 = 0.02;

/// Blink `AngleToUnitCircleDegrees`。
pub(crate) fn angle_to_unit_circle_degrees(angle: f32) -> f32 {
    libm::fmodf(libm::fmodf(angle, 360.0) + 360.0, 360.0)
}

/// Blink `Blend(float, float, double)`：差值先按单精度，再与进度按双精度运算。
fn blend(from: f32, to: f32, progress: f64) -> f32 {
    (f64::from(from) + f64::from(to - from) * progress) as f32
}

/// 一个 CSS 颜色：颜色空间、三个分量与 alpha，各自可为 `none`（与 `blink::Color` 同构）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Color {
    pub(crate) space: Space,
    pub(crate) p: [f32; 3],
    pub(crate) alpha: f32,
    pub(crate) none: [bool; 3],
    pub(crate) alpha_none: bool,
}

impl Color {
    /// `Color(RGBA32)`：传统 sRGB，分量 0–255，alpha 为 `a / 255.f`。
    pub(crate) fn from_rgba8(c: [u8; 4]) -> Self {
        Color {
            space: Space::SrgbLegacy,
            p: [f32::from(c[0]), f32::from(c[1]), f32::from(c[2])],
            alpha: f32::from(c[3]) / 255.0,
            none: [false; 3],
            alpha_none: false,
        }
    }

    /// Blink `Color::HasNoneParams`：任一分量或 alpha 为 `none`。
    pub(crate) fn has_none(&self) -> bool {
        self.none.contains(&true) || self.alpha_none
    }

    /// Blink `Color::IsLegacy`：旧式颜色空间且没有 `none` 分量。
    pub(crate) fn is_legacy(&self) -> bool {
        self.space.is_legacy() && !self.has_none()
    }

    /// Blink `Color::GetColorInterpolationSpace`：旧式颜色在 srgb-legacy 中插值，其余用 oklab。
    pub(crate) fn interpolation_space(&self) -> Space {
        if self.is_legacy() {
            Space::SrgbLegacy
        } else {
            Space::Oklab
        }
    }

    /// Blink `Color::FromColorSpace`：钳制 alpha、亮度与色度。
    pub(crate) fn from_space(space: Space, p: [Option<f32>; 3], alpha: Option<f32>) -> Self {
        let mut c = Color {
            space,
            p: p.map(|v| v.unwrap_or(0.0)),
            alpha: alpha.map_or(0.0, |a| a.clamp(0.0, 1.0)),
            none: p.map(|v| v.is_none()),
            alpha_none: alpha.is_none(),
        };
        if space.lightness_first() && !c.p[0].is_nan() {
            let top: f32 = if matches!(space, Space::Lab | Space::Lch) {
                100.0
            } else {
                1.0
            };
            c.p[0] = top.min(max0(c.p[0]));
        }
        if space.chroma_second() {
            c.p[1] = max0(c.p[1]);
        }
        c
    }

    /// Blink `Color::ToSRGB(gamut_map)`。
    pub(crate) fn to_srgb(self, gamut_map: bool) -> V3 {
        let [p0, p1, p2] = self.p;
        match self.space {
            Space::Srgb => self.p,
            Space::SrgbLegacy => srgb_legacy_to_srgb(self.p),
            Space::SrgbLinear => {
                // Blink 在这里有意保留 skcms 近似逆函数的结果（crbug.com/450045076）。
                match tf_invert_skcms(&TF_SRGB) {
                    Some(inv) => self.p.map(|x| tf_eval_skcms(&inv, x)),
                    None => self.p,
                }
            }
            Space::Hsl => hsl_to_srgb(p0, p1, p2),
            Space::Hwb => hwb_to_srgb(p0, p1, p2),
            _ => {
                let xyz = self.to_xyzd50(gamut_map);
                xyzd50_to_srgb(xyz)
            }
        }
    }

    /// Blink `Color::ToXYZD50(gamut_map)`。
    pub(crate) fn to_xyzd50(self, gamut_map: bool) -> V3 {
        let [p0, p1, p2] = self.p;
        match self.space {
            Space::SrgbLegacy => srgb_to_xyzd50(srgb_legacy_to_srgb(self.p)),
            Space::Srgb
            | Space::SrgbLinear
            | Space::DisplayP3
            | Space::DisplayP3Linear
            | Space::A98Rgb
            | Space::ProPhotoRgb
            | Space::Rec2020
            | Space::XyzD50
            | Space::XyzD65 => {
                let (m, t) = sk_params(self.space);
                mat_apply(&m, tf_apply(&t, self.p))
            }
            Space::Lab => lab_to_xyzd50(p0, p1, p2),
            Space::Oklab => oklab_to_xyzd50(p0, p1, p2, gamut_map),
            Space::Lch => {
                let [l, a, b] = lch_to_lab(p0, p1, p2);
                lab_to_xyzd50(l, a, b)
            }
            Space::Oklch => {
                let [l, a, b] = lch_to_lab(p0, p1, p2);
                oklab_to_xyzd50(l, a, b, gamut_map)
            }
            Space::Hsl => srgb_to_xyzd50(hsl_to_srgb(p0, p1, p2)),
            Space::Hwb => srgb_to_xyzd50(hwb_to_srgb(p0, p1, p2)),
        }
    }

    /// Blink `Color::ResolveMissingComponents`：插值以外 `none` 按 0 处理。
    fn resolve_missing(&mut self) {
        for i in 0..3 {
            if self.none[i] {
                self.p[i] = 0.0;
                self.none[i] = false;
            }
        }
    }

    /// Blink `Color::ConvertToColorSpace(dst, resolve_missing_components = true)`。
    pub(crate) fn convert(&mut self, dst: Space) {
        if self.space == dst {
            return;
        }
        self.resolve_missing();
        let [p0, p1, p2] = self.p;
        match dst {
            Space::XyzD65
            | Space::XyzD50
            | Space::SrgbLinear
            | Space::DisplayP3
            | Space::DisplayP3Linear
            | Space::A98Rgb
            | Space::ProPhotoRgb
            | Space::Rec2020 => {
                let (m, t) = sk_params(dst);
                let xyz = self.to_xyzd50(false);
                let c = mat_apply_inverse(&m, xyz);
                self.p = tf_apply_inverse(&t, c);
            }
            Space::Lab => {
                self.p = if self.space == Space::Lch {
                    lch_to_lab(p0, p1, p2)
                } else {
                    let [x, y, z] = self.to_xyzd50(false);
                    xyzd50_to_lab(x, y, z)
                };
            }
            Space::Oklab => {
                if self.space == Space::Oklch {
                    self.p = lch_to_lab(p0, p1, p2);
                } else {
                    let [x, y, z] = self.to_xyzd50(false);
                    self.p = xyzd50_to_oklab(x, y, z);
                }
            }
            Space::Lch => {
                self.p = if self.space == Space::Lab {
                    lab_to_lch(p0, p1, p2)
                } else {
                    let [x, y, z] = self.to_xyzd50(false);
                    let [l, a, b] = xyzd50_to_lab(x, y, z);
                    lab_to_lch(l, a, b)
                };
                self.p[2] = angle_to_unit_circle_degrees(self.p[2]);
                if self.p[1] <= ACHROMATIC_CHROMA_THRESHOLD {
                    self.none[2] = true;
                }
            }
            Space::Oklch => {
                if self.space == Space::Oklab {
                    // Blink 此分支不把色相规范到 [0, 360)。
                    self.p = lab_to_lch(p0, p1, p2);
                } else {
                    let [x, y, z] = self.to_xyzd50(false);
                    let [l, a, b] = xyzd50_to_oklab(x, y, z);
                    self.p = lab_to_lch(l, a, b);
                    self.p[2] = angle_to_unit_circle_degrees(self.p[2]);
                }
                if self.p[1] <= ACHROMATIC_CHROMA_THRESHOLD {
                    self.none[2] = true;
                }
            }
            Space::Srgb => self.p = self.to_srgb(false),
            Space::SrgbLegacy => self.p = srgb_to_srgb_legacy(self.to_srgb(false)),
            Space::Hsl => {
                let [r, g, b] = self.to_srgb(false);
                self.p = srgb_to_hsl(r, g, b);
                if self.p[1] == 0.0 {
                    self.none[0] = true;
                }
            }
            Space::Hwb => {
                let [r, g, b] = self.to_srgb(false);
                self.p = srgb_to_hwb(r, g, b);
                if self.p[1] + self.p[2] >= 1.0 {
                    self.none[0] = true;
                }
            }
        }
        self.space = dst;
    }

    /// Blink `Color::GetAnalogousMissingComponents`。
    fn analogous_missing(&self, dst: Space) -> [bool; 3] {
        let [n0, n1, n2] = self.none;
        if n0 && n1 && n2 {
            return self.none;
        }
        let src = self.space;
        if src.is_rgb_or_xyz() {
            if dst.is_rgb_or_xyz() {
                return self.none;
            }
        } else if src.is_lab() {
            if dst.is_lab() {
                return self.none;
            }
            if dst.is_lch() {
                let set = n1 && n2;
                return [n0, set, set];
            }
            if dst == Space::Hsl {
                let set = n1 && n2;
                return [set, set, n0];
            }
        } else if src.is_lch() {
            if dst.is_lch() {
                return self.none;
            }
            if dst == Space::Hsl {
                return [n2, n1, n0];
            }
            if dst == Space::Hwb {
                let set = n0 && n1;
                return [n2, set, set];
            }
            if dst.is_lab() {
                let set = n1 && n2;
                return [n0, set, set];
            }
        } else if src == Space::Hsl {
            if dst.is_lch() {
                return [n2, n1, n0];
            }
            if dst.is_lab() {
                let set = n0 && n1;
                return [n2, set, set];
            }
            if dst == Space::Hwb {
                let set = n1 && n2;
                return [n0, set, set];
            }
        } else if src == Space::Hwb {
            if dst == Space::Hsl {
                let set = n1 && n2;
                return [n0, set, set];
            }
            if dst.is_lch() {
                let set = n1 && n2;
                return [set, set, n0];
            }
        }
        [false; 3]
    }

    /// Blink `Color::ConvertToColorSpaceForInterpolation`：转换后重新带上类比分量的 `none`。
    pub(crate) fn convert_for_interpolation(&mut self, dst: Space) {
        if self.space == dst {
            return;
        }
        let analogous = self.analogous_missing(dst);
        self.convert(dst);
        for (i, &missing) in analogous.iter().enumerate() {
            if missing {
                self.p[i] = 0.0;
                self.none[i] = true;
            }
        }
    }

    /// Blink `Color::PremultiplyColor`：色相不预乘；返回原 alpha。
    fn premultiply(&mut self) -> f32 {
        if self.alpha_none {
            return self.alpha;
        }
        let hue = self.space.hue_index();
        let alpha = self.alpha;
        if hue != Some(0) {
            self.p[0] *= alpha;
        }
        self.p[1] *= alpha;
        if hue != Some(2) {
            self.p[2] *= alpha;
        }
        self.alpha = 1.0;
        alpha
    }

    fn unpremultiply(&mut self) {
        if self.alpha_none || self.alpha == 0.0 {
            return;
        }
        let hue = self.space.hue_index();
        if hue != Some(0) {
            self.p[0] /= self.alpha;
        }
        self.p[1] /= self.alpha;
        if hue != Some(2) {
            self.p[2] /= self.alpha;
        }
    }

    /// Blink `Color::InterpolateColors`。`percentage` 是第二个颜色的权重。
    pub(crate) fn interpolate(
        space: Space,
        hue: Option<HueMethod>,
        mut c1: Color,
        mut c2: Color,
        percentage: f32,
    ) -> Color {
        c1.convert_for_interpolation(space);
        c2.convert_for_interpolation(space);
        substitute_missing(&mut c1, &mut c2);
        let alpha1 = c1.premultiply();
        let alpha2 = c2.premultiply();
        let method = hue.unwrap_or(HueMethod::Shorter);
        let hue_index = space.hue_index();
        let progress = f64::from(percentage);
        let channel = |i: usize| -> Option<f32> {
            if c1.none[i] && c2.none[i] {
                None
            } else if hue_index == Some(i) {
                Some(hue_interpolation(c1.p[i], c2.p[i], progress, method))
            } else {
                Some(blend(c1.p[i], c2.p[i], progress))
            }
        };
        let p = [channel(0), channel(1), channel(2)];
        let alpha = if c1.alpha_none && c2.alpha_none {
            None
        } else {
            Some(blend(alpha1, alpha2, progress))
        };
        let mut result = Color::from_space(space, p, alpha);
        result.unpremultiply();
        result
    }

    /// Blink `Color::FromColorMix`。
    pub(crate) fn mix(
        space: Space,
        hue: Option<HueMethod>,
        c1: Color,
        c2: Color,
        percentage: f32,
        alpha_multiplier: f32,
    ) -> Color {
        let mut result = Color::interpolate(space, hue, c1, c2, percentage);
        result.alpha *= alpha_multiplier;
        result
    }

    /// Blink `Color::ToGradientStopSkColor4f`：不做色域映射的扩展 sRGB 直通色（色域映射留给 Skia
    /// 逐像素处理），alpha 原样。
    pub(crate) fn to_gradient_stop(self) -> [f32; 4] {
        let [r, g, b] = self.to_srgb(false);
        [r, g, b, self.alpha]
    }

    /// `toSkColor4f()`（不做色域映射）后按 Skia `Sk4f_toL32` 量化为直通 RGBA8：
    /// `pin(x * 255 + 0.5, 0, 255)` 后截断（src/core/SkSwizzlePriv.h）。
    pub(crate) fn to_rgba8(self) -> [u8; 4] {
        let [r, g, b] = self.to_srgb(false);
        let q = |x: f32| -> u8 {
            let v = x * 255.0 + 0.5;
            // skvx::pin = min(max(v, lo), hi)；NaN 经 max 取 lo。
            let v = if v > 0.0 { v } else { 0.0 };
            let v = if v < 255.0 { v } else { 255.0 };
            v as u8
        };
        [q(r), q(g), q(b), q(self.alpha)]
    }
}

/// Blink `Color::SubstituteMissingParameters`：一侧 `none` 取另一侧的值。
fn substitute_missing(c1: &mut Color, c2: &mut Color) {
    for i in 0..3 {
        if c1.none[i] && !c2.none[i] {
            c1.p[i] = c2.p[i];
            c1.none[i] = false;
        } else if c2.none[i] && !c1.none[i] {
            c2.p[i] = c1.p[i];
            c2.none[i] = false;
        }
    }
    if c1.alpha_none && !c2.alpha_none {
        c1.alpha = c2.alpha;
        c1.alpha_none = false;
    } else if c2.alpha_none && !c1.alpha_none {
        c2.alpha = c1.alpha;
        c2.alpha_none = false;
    }
}

/// Blink `Color::HueInterpolation`。
fn hue_interpolation(mut v1: f32, mut v2: f32, progress: f64, method: HueMethod) -> f32 {
    match method {
        HueMethod::Shorter => {
            let diff = v2 - v1;
            if diff > 180.0 {
                v1 += 360.0;
            } else if diff < -180.0 {
                v2 += 360.0;
            }
        }
        HueMethod::Longer => {
            let diff = v2 - v1;
            if diff > 0.0 && diff < 180.0 {
                v1 += 360.0;
            } else if diff > -180.0 && diff <= 0.0 {
                v2 += 360.0;
            }
        }
        HueMethod::Increasing => {
            if v2 < v1 {
                v2 += 360.0;
            }
        }
        HueMethod::Decreasing => {
            if v1 < v2 {
                v1 += 360.0;
            }
        }
    }
    angle_to_unit_circle_degrees(blend(v1, v2, progress))
}

/// Blink `Color::BlendWithWhite`：不透明颜色换成与白色混合后观感相同的半透明颜色。
pub(crate) fn blend_with_white(c: [u8; 4]) -> [u8; 4] {
    if c[3] != 255 {
        return c;
    }
    let component = |v: u8, a: i32| -> i32 {
        let alpha = a as f32 / 255.0;
        let white_blend = 255 - a;
        let v = i32::from(v) - white_blend;
        (v as f32 / alpha) as i32
    };
    let clamp = |x: i32| x.clamp(0, 255) as u8;
    let mut out = c;
    let mut alpha = 153;
    while alpha <= 204 {
        let r = component(c[0], alpha);
        let g = component(c[1], alpha);
        let b = component(c[2], alpha);
        out = [clamp(r), clamp(g), clamp(b), alpha as u8];
        if r >= 0 && g >= 0 && b >= 0 {
            break;
        }
        alpha += 17;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(space: Space, p: [f32; 3]) -> [u8; 4] {
        Color::from_space(space, p.map(Some), Some(1.0)).to_rgba8()
    }

    #[test]
    fn primaries_round_trip_through_every_space() {
        // 原色在各空间往返后仍量化回原值。
        for c in [
            [255u8, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 0, 255, 255],
            [18, 52, 86, 255],
        ] {
            for space in [
                Space::Srgb,
                Space::SrgbLinear,
                Space::DisplayP3,
                Space::A98Rgb,
                Space::ProPhotoRgb,
                Space::Rec2020,
                Space::XyzD50,
                Space::XyzD65,
                Space::Lab,
                Space::Oklab,
                Space::Lch,
                Space::Oklch,
                Space::Hsl,
                Space::Hwb,
            ] {
                let mut color = Color::from_rgba8(c);
                color.convert(space);
                assert_eq!(color.to_rgba8(), c, "{space:?}");
            }
        }
    }

    #[test]
    fn white_and_black_in_perceptual_spaces() {
        assert_eq!(rgba(Space::Oklab, [1.0, 0.0, 0.0]), [255, 255, 255, 255]);
        assert_eq!(rgba(Space::Oklch, [0.0, 0.0, 0.0]), [0, 0, 0, 255]);
        assert_eq!(rgba(Space::Lab, [100.0, 0.0, 0.0]), [255, 255, 255, 255]);
        assert_eq!(rgba(Space::Hsl, [0.0, 1.0, 0.5]), [255, 0, 0, 255]);
        assert_eq!(rgba(Space::Hwb, [120.0, 0.0, 0.0]), [0, 255, 0, 255]);
    }

    #[test]
    fn out_of_gamut_components_clip_at_quantization() {
        // oklch 高色度超出 sRGB：不做色域映射，分量在量化时截断。
        let c = rgba(Space::Oklch, [0.7, 0.4, 30.0]);
        assert_eq!(c[0], 255);
        assert_eq!(c[2], 0);
    }

    #[test]
    fn highlight_blends_with_white_like_blink() {
        assert_eq!(blend_with_white([0x19, 0x67, 0xD2, 255]), [0, 65, 198, 204]);
    }

    #[test]
    fn hue_interpolation_methods() {
        assert_eq!(hue_interpolation(350.0, 10.0, 0.5, HueMethod::Shorter), 0.0);
        assert_eq!(
            hue_interpolation(350.0, 10.0, 0.5, HueMethod::Longer),
            180.0
        );
        assert_eq!(
            hue_interpolation(10.0, 350.0, 0.5, HueMethod::Increasing),
            180.0
        );
        assert_eq!(
            hue_interpolation(10.0, 350.0, 0.5, HueMethod::Decreasing),
            0.0
        );
    }
}
