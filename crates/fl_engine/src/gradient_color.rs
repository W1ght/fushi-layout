//! 渐变色标的颜色模型：解析 CSS Color 4 的颜色函数，按 Blink `Color` 的语义
//! 在插值色彩空间之间换算，并实现 `Color::InterpolateColors`（颜色提示、负偏移
//! 截断时用到的混色）。
//!
//! 这一层对应 Blink 侧的双精度计算；交给着色器之前统一转成扩展 sRGB 的 f32，
//! 由 `gradient_ramp.rs` 按 Skia 的流程再换到插值空间。
//! https://www.w3.org/TR/css-color-4/#interpolation
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/platform/graphics/color.cc

/// 插值色彩空间。`SrgbLegacy` 是不写 `in` 且色标全为旧式 sRGB 颜色时的默认空间。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Space {
    SrgbLegacy,
    Srgb,
    SrgbLinear,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    Lab,
    Oklab,
    XyzD50,
    XyzD65,
    Lch,
    Oklch,
    Hsl,
    Hwb,
}

/// CSS Color 4 §12.4 色相插值方法。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HueMethod {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

impl Space {
    /// 色相分量所在的下标；非极坐标空间没有色相。
    pub(crate) fn hue_index(self) -> Option<usize> {
        match self {
            Self::Lch | Self::Oklch => Some(2),
            Self::Hsl | Self::Hwb => Some(0),
            _ => None,
        }
    }

    /// `in <space>` 里的关键字。`srgb-legacy` 不能书写。
    pub(crate) fn parse(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "srgb" => Self::Srgb,
            "srgb-linear" => Self::SrgbLinear,
            "display-p3" => Self::DisplayP3,
            "a98-rgb" => Self::A98Rgb,
            "prophoto-rgb" => Self::ProphotoRgb,
            "rec2020" => Self::Rec2020,
            "lab" => Self::Lab,
            "oklab" => Self::Oklab,
            "xyz" | "xyz-d65" => Self::XyzD65,
            "xyz-d50" => Self::XyzD50,
            "lch" => Self::Lch,
            "oklch" => Self::Oklch,
            "hsl" => Self::Hsl,
            "hwb" => Self::Hwb,
            _ => return None,
        })
    }

    /// 旧式颜色（命名色、十六进制、rgb()、hsl()、hwb()）。Blink 的 `IsLegacyColorSpace`。
    fn legacy(self) -> bool {
        matches!(self, Self::SrgbLegacy | Self::Hsl | Self::Hwb)
    }
}

/// Blink 层的颜色：分量按 CSS 书写顺序与单位保存（百分号已换成数值），
/// `none` 记为缺失分量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Color {
    pub(crate) space: Space,
    pub(crate) c: [f64; 3],
    pub(crate) alpha: f64,
    pub(crate) missing: [bool; 4],
}

/// 色标颜色：`currentColor` 推迟到绘制时用元素的 color 求值。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StopColor {
    Current,
    Value(Color),
}

impl StopColor {
    pub(crate) fn parse(token: &str) -> Option<Self> {
        let t = token.trim();
        if t.eq_ignore_ascii_case("currentcolor") {
            return Some(Self::Current);
        }
        if let Some(rgba) = super::super::css_colors::parse_color(t) {
            return Some(Self::Value(Color::from_rgba8(rgba)));
        }
        parse_function(t).map(Self::Value)
    }

    pub(crate) fn resolve(self, current: [u8; 4]) -> Color {
        match self {
            Self::Current => Color::from_rgba8(current),
            Self::Value(c) => c,
        }
    }

    /// 是否为旧式 sRGB 颜色；决定不写 `in` 时的默认插值空间。
    pub(crate) fn legacy(self) -> bool {
        match self {
            Self::Current => true,
            Self::Value(c) => c.space.legacy(),
        }
    }
}

impl Color {
    pub(crate) fn from_rgba8([r, g, b, a]: [u8; 4]) -> Self {
        Self {
            space: Space::SrgbLegacy,
            c: [r, g, b].map(|v| f64::from(v) / 255.),
            alpha: f64::from(a) / 255.,
            missing: [false; 4],
        }
    }

    /// 缺失分量按 0 参与换算（CSS Color 4 §4.4）。
    fn filled(&self) -> [f64; 3] {
        std::array::from_fn(|i| if self.missing[i] { 0. } else { self.c[i] })
    }

    /// 换到扩展 sRGB（不截断、不做色域映射），交给着色器。
    /// Blink 的 `toGradientStopSkColor4f` 同样把色域映射留给 Skia。
    pub(crate) fn to_srgb_f32(&self) -> [f32; 4] {
        let [r, g, b] = convert(self.space, self.filled(), Space::Srgb);
        let a = if self.missing[3] { 0. } else { self.alpha };
        [r as f32, g as f32, b as f32, a.clamp(0., 1.) as f32]
    }

    /// 换到另一空间。换到极坐标空间后若色相无意义（无彩色），标为缺失，
    /// 以便插值时取另一端的色相（CSS Color 4 §12.4 的 powerless 分量）。
    pub(crate) fn convert_to(&self, space: Space) -> Self {
        if self.space == space {
            return *self;
        }
        let c = convert(self.space, self.filled(), space);
        let mut missing = [false, false, false, self.missing[3]];
        if let Some(h) = space.hue_index() {
            missing[h] = powerless_hue(space, c);
        }
        // 同类分量（如 lch 与 oklch 的 L、C、H）缺失时沿用缺失标记。
        if analogous(self.space, space) {
            for (i, m) in missing.iter_mut().take(3).enumerate() {
                *m |= self.missing[i];
            }
        }
        Self {
            space,
            c,
            alpha: self.alpha,
            missing,
        }
    }

    /// Blink `Color::InterpolateColors`：换到插值空间、补齐缺失分量、预乘、
    /// 修正色相、线性插值，再去预乘。返回插值空间中的颜色。
    pub(crate) fn interpolate(a: &Self, b: &Self, space: Space, hue: HueMethod, t: f64) -> Self {
        let mut x = a.convert_to(space);
        let mut y = b.convert_to(space);
        for i in 0..4 {
            match (x.missing[i], y.missing[i]) {
                (true, false) => set(&mut x, i, get(&y, i)),
                (false, true) => set(&mut y, i, get(&x, i)),
                (true, true) => {
                    set(&mut x, i, 0.);
                    set(&mut y, i, 0.);
                }
                _ => {}
            }
        }
        let hue_index = space.hue_index();
        if let Some(h) = hue_index {
            let (h1, h2) = fix_hues(x.c[h], y.c[h], hue);
            x.c[h] = h1;
            y.c[h] = h2;
        }
        let premul = |c: &Color| -> [f64; 3] {
            std::array::from_fn(|i| {
                if Some(i) == hue_index {
                    c.c[i]
                } else {
                    c.c[i] * c.alpha
                }
            })
        };
        let (px, py) = (premul(&x), premul(&y));
        let alpha = x.alpha + (y.alpha - x.alpha) * t;
        let mut c: [f64; 3] = std::array::from_fn(|i| px[i] + (py[i] - px[i]) * t);
        if alpha != 0. {
            for (i, v) in c.iter_mut().enumerate() {
                if Some(i) != hue_index {
                    *v /= alpha;
                }
            }
        }
        if let Some(h) = hue_index {
            c[h] = c[h].rem_euclid(360.);
        }
        Self {
            space,
            c,
            alpha,
            missing: [false; 4],
        }
    }
}

fn get(c: &Color, i: usize) -> f64 {
    if i == 3 {
        c.alpha
    } else {
        c.c[i]
    }
}

fn set(c: &mut Color, i: usize, v: f64) {
    if i == 3 {
        c.alpha = v;
    } else {
        c.c[i] = v;
    }
    c.missing[i] = false;
}

fn analogous(a: Space, b: Space) -> bool {
    use Space::*;
    let polar_lab = |s| matches!(s, Lch | Oklch);
    let rect_lab = |s| matches!(s, Lab | Oklab);
    let rgb = |s| {
        matches!(
            s,
            SrgbLegacy | Srgb | SrgbLinear | DisplayP3 | A98Rgb | ProphotoRgb | Rec2020
        )
    };
    let xyz = |s| matches!(s, XyzD50 | XyzD65);
    (polar_lab(a) && polar_lab(b))
        || (rect_lab(a) && rect_lab(b))
        || (rgb(a) && rgb(b))
        || (xyz(a) && xyz(b))
        || (matches!(a, Hsl | Hwb) && matches!(b, Hsl | Hwb))
}

/// 与 Skia 的 powerless 判定阈值保持一致（lch 1e-2、oklch 1e-6，hsl 饱和度为 0）。
fn powerless_hue(space: Space, c: [f64; 3]) -> bool {
    match space {
        Space::Lch => c[1] <= 1e-2,
        Space::Oklch => c[1] <= 1e-6,
        Space::Hsl => c[1] == 0.,
        Space::Hwb => c[1] + c[2] >= 100.,
        _ => false,
    }
}

/// CSS Color 4 §12.4，返回修正后的两端色相。
pub(crate) fn fix_hues(h1: f64, h2: f64, method: HueMethod) -> (f64, f64) {
    let theta = (h2 - h1).rem_euclid(360.);
    let d = match method {
        HueMethod::Shorter if theta > 180. => theta - 360.,
        HueMethod::Shorter => theta,
        HueMethod::Longer if theta == 0. => 360.,
        HueMethod::Longer if theta < 180. => theta - 360.,
        HueMethod::Longer => theta,
        HueMethod::Increasing => theta,
        HueMethod::Decreasing if theta == 0. => 0.,
        HueMethod::Decreasing => theta - 360.,
    };
    (h1, h1 + d)
}

type M3 = [[f64; 3]; 3];

fn mul(m: &M3, v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2])
}

pub(crate) fn invert(m: &M3) -> M3 {
    let [[a, b, c], [d, e, f], [g, h, i]] = *m;
    let det = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    let k = 1. / det;
    [
        [
            (e * i - f * h) * k,
            (c * h - b * i) * k,
            (b * f - c * e) * k,
        ],
        [
            (f * g - d * i) * k,
            (a * i - c * g) * k,
            (c * d - a * f) * k,
        ],
        [
            (d * h - e * g) * k,
            (b * g - a * h) * k,
            (a * e - b * d) * k,
        ],
    ]
}

// CSS Color 4 §18 的示例换算矩阵。
const SRGB_TO_XYZ: M3 = [
    [0.41239079926595934, 0.357584339383878, 0.1804807884018343],
    [0.21263900587151027, 0.715168678767756, 0.07219231536073371],
    [0.01933081871559182, 0.11919477979462598, 0.9505321522496607],
];
const P3_TO_XYZ: M3 = [
    [0.4865709486482162, 0.26566769316909306, 0.1982172852343625],
    [0.2289745640697488, 0.6917385218365064, 0.079286914093745],
    [0.0, 0.04511338185890264, 1.043944368900976],
];
const A98_TO_XYZ: M3 = [
    [0.5766690429101305, 0.1855582379065463, 0.1882286462349947],
    [0.29734497525053605, 0.6273635662554661, 0.07529145849399788],
    [0.02703136138641234, 0.07068885253582723, 0.9913375368376388],
];
const PROPHOTO_TO_XYZ_D50: M3 = [
    [0.7977666449006423, 0.13518129740053308, 0.0313477341283922],
    [0.2880748288194013, 0.711835234241873, 0.00008993693872564],
    [0.0, 0.0, 0.8251046025104602],
];
const REC2020_TO_XYZ: M3 = [
    [0.6369580483012914, 0.14461690358620832, 0.1688809751641721],
    [0.2627002120112671, 0.6779980715188708, 0.05930171646986196],
    [0.0, 0.028072693049087428, 1.060985057710791],
];
const D50_TO_D65: M3 = [
    [
        0.9554734527042182,
        -0.023098536874261423,
        0.0632593086610217,
    ],
    [
        -0.028369706963208136,
        1.0099954580058226,
        0.021041398966943008,
    ],
    [
        0.012314001688319899,
        -0.020507696433477912,
        1.3303659366080753,
    ],
];
const D65_TO_D50: M3 = [
    [
        1.0479298208405488,
        0.022946793341019088,
        -0.05019222954313557,
    ],
    [
        0.029627815688159344,
        0.990434484573249,
        -0.01707382502938514,
    ],
    [
        -0.009243058152591178,
        0.015055144896577895,
        0.7518742899580008,
    ],
];
const XYZ_TO_LMS: M3 = [
    [0.8190224379967030, 0.3619062600528904, -0.1288737815209879],
    [0.0329836539323885, 0.9292868615863434, 0.0361446663506424],
    [0.0481771893596242, 0.2642395317527308, 0.6335478284694309],
];
const LMS_TO_OKLAB: M3 = [
    [0.2104542683093140, 0.7936177747023054, -0.0040720430116193],
    [1.9779985324311684, -2.4285922420485799, 0.4505937096174110],
    [0.0259040424655478, 0.7827717124575296, -0.8086757549230774],
];
const D50_WHITE: [f64; 3] = [0.3457 / 0.3585, 1.0, (1.0 - 0.3457 - 0.3585) / 0.3585];

fn signed(v: f64, f: impl Fn(f64) -> f64) -> f64 {
    if v < 0. {
        -f(-v)
    } else {
        f(v)
    }
}

fn srgb_decode(v: f64) -> f64 {
    signed(v, |a| {
        if a <= 0.04045 {
            a / 12.92
        } else {
            libm::pow((a + 0.055) / 1.055, 2.4)
        }
    })
}

fn srgb_encode(v: f64) -> f64 {
    signed(v, |a| {
        if a > 0.0031308 {
            1.055 * libm::pow(a, 1. / 2.4) - 0.055
        } else {
            12.92 * a
        }
    })
}

const REC_ALPHA: f64 = 1.09929682680944;
const REC_BETA: f64 = 0.018053968510807;

fn decode(space: Space, c: [f64; 3]) -> [f64; 3] {
    c.map(|v| match space {
        Space::A98Rgb => signed(v, |a| libm::pow(a, 563. / 256.)),
        Space::ProphotoRgb => signed(v, |a| {
            if a <= 16. / 512. {
                a / 16.
            } else {
                libm::pow(a, 1.8)
            }
        }),
        Space::Rec2020 => signed(v, |a| {
            if a < REC_BETA * 4.5 {
                a / 4.5
            } else {
                libm::pow((a + REC_ALPHA - 1.) / REC_ALPHA, 1. / 0.45)
            }
        }),
        _ => srgb_decode(v),
    })
}

fn encode(space: Space, c: [f64; 3]) -> [f64; 3] {
    c.map(|v| match space {
        Space::A98Rgb => signed(v, |a| libm::pow(a, 256. / 563.)),
        Space::ProphotoRgb => signed(v, |a| {
            if a >= 1. / 512. {
                libm::pow(a, 1. / 1.8)
            } else {
                16. * a
            }
        }),
        Space::Rec2020 => signed(v, |a| {
            if a > REC_BETA {
                REC_ALPHA * libm::pow(a, 0.45) - (REC_ALPHA - 1.)
            } else {
                4.5 * a
            }
        }),
        _ => srgb_encode(v),
    })
}

/// CSS Color 4 §7.1 的 hsl → sRGB；s、l 以百分数计。
pub(crate) fn hsl_to_srgb([h, s, l]: [f64; 3]) -> [f64; 3] {
    let (s, l) = (s / 100., l / 100.);
    let h = h.rem_euclid(360.);
    let a = s * l.min(1. - l);
    [0., 8., 4.].map(|n: f64| {
        let k = (n + h / 30.).rem_euclid(12.);
        l - a * (k - 3.).min(9. - k).min(1.).max(-1.)
    })
}

fn hwb_to_srgb([h, w, b]: [f64; 3]) -> [f64; 3] {
    let (w, b) = (w / 100., b / 100.);
    if w + b >= 1. {
        let gray = w / (w + b);
        return [gray; 3];
    }
    hsl_to_srgb([h, 100., 50.]).map(|v| v * (1. - w - b) + w)
}

fn srgb_to_hsl([r, g, b]: [f64; 3]) -> [f64; 3] {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let (mut h, mut s) = (0., 0.);
    let l = (min + max) / 2.;
    let d = max - min;
    if d != 0. {
        s = if l == 0. || l == 1. {
            0.
        } else {
            (max - l) / l.min(1. - l)
        };
        h = if max == r {
            (g - b) / d + if g < b { 6. } else { 0. }
        } else if max == g {
            (b - r) / d + 2.
        } else {
            (r - g) / d + 4.
        };
        h *= 60.;
    }
    // 负饱和度（扩展色域）时把色相转半圈，保持同一颜色。
    if s < 0. {
        h += 180.;
        s = -s;
    }
    [h.rem_euclid(360.), s * 100., l * 100.]
}

fn srgb_to_hwb(rgb: [f64; 3]) -> [f64; 3] {
    let [h, _, _] = srgb_to_hsl(rgb);
    let w = rgb[0].min(rgb[1]).min(rgb[2]);
    let b = 1. - rgb[0].max(rgb[1]).max(rgb[2]);
    [h, w * 100., b * 100.]
}

fn lab_to_xyz_d50([l, a, b]: [f64; 3]) -> [f64; 3] {
    const K: f64 = 24389. / 27.;
    const E: f64 = 216. / 24389.;
    let f1 = (l + 16.) / 116.;
    let f0 = a / 500. + f1;
    let f2 = f1 - b / 200.;
    let x = if f0 * f0 * f0 > E {
        f0 * f0 * f0
    } else {
        (116. * f0 - 16.) / K
    };
    let y = if l > K * E { f1 * f1 * f1 } else { l / K };
    let z = if f2 * f2 * f2 > E {
        f2 * f2 * f2
    } else {
        (116. * f2 - 16.) / K
    };
    [x * D50_WHITE[0], y * D50_WHITE[1], z * D50_WHITE[2]]
}

fn xyz_d50_to_lab(xyz: [f64; 3]) -> [f64; 3] {
    const K: f64 = 24389. / 27.;
    const E: f64 = 216. / 24389.;
    let f: [f64; 3] = std::array::from_fn(|i| {
        let v = xyz[i] / D50_WHITE[i];
        if v > E {
            libm::cbrt(v)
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

fn oklab_to_xyz(lab: [f64; 3]) -> [f64; 3] {
    let lms = mul(&invert(&LMS_TO_OKLAB), lab).map(|v| v * v * v);
    mul(&invert(&XYZ_TO_LMS), lms)
}

fn xyz_to_oklab(xyz: [f64; 3]) -> [f64; 3] {
    mul(&LMS_TO_OKLAB, mul(&XYZ_TO_LMS, xyz).map(libm::cbrt))
}

fn polar_to_rect([l, c, h]: [f64; 3]) -> [f64; 3] {
    let (s, co) = libm::sincos(h.to_radians());
    [l, c * co, c * s]
}

fn rect_to_polar([l, a, b]: [f64; 3]) -> [f64; 3] {
    let h = libm::atan2(b, a).to_degrees();
    [l, libm::hypot(a, b), h.rem_euclid(360.)]
}

fn to_xyz_d65(space: Space, c: [f64; 3]) -> [f64; 3] {
    match space {
        Space::SrgbLegacy | Space::Srgb => mul(&SRGB_TO_XYZ, decode(Space::Srgb, c)),
        Space::Hsl => to_xyz_d65(Space::Srgb, hsl_to_srgb(c)),
        Space::Hwb => to_xyz_d65(Space::Srgb, hwb_to_srgb(c)),
        Space::SrgbLinear => mul(&SRGB_TO_XYZ, c),
        Space::DisplayP3 => mul(&P3_TO_XYZ, decode(space, c)),
        Space::A98Rgb => mul(&A98_TO_XYZ, decode(space, c)),
        Space::Rec2020 => mul(&REC2020_TO_XYZ, decode(space, c)),
        Space::ProphotoRgb => mul(&D50_TO_D65, mul(&PROPHOTO_TO_XYZ_D50, decode(space, c))),
        Space::XyzD65 => c,
        Space::XyzD50 => mul(&D50_TO_D65, c),
        Space::Lab => mul(&D50_TO_D65, lab_to_xyz_d50(c)),
        Space::Lch => to_xyz_d65(Space::Lab, polar_to_rect(c)),
        Space::Oklab => oklab_to_xyz(c),
        Space::Oklch => oklab_to_xyz(polar_to_rect(c)),
    }
}

fn from_xyz_d65(space: Space, xyz: [f64; 3]) -> [f64; 3] {
    match space {
        Space::SrgbLegacy | Space::Srgb => encode(Space::Srgb, mul(&invert(&SRGB_TO_XYZ), xyz)),
        Space::Hsl => srgb_to_hsl(from_xyz_d65(Space::Srgb, xyz)),
        Space::Hwb => srgb_to_hwb(from_xyz_d65(Space::Srgb, xyz)),
        Space::SrgbLinear => mul(&invert(&SRGB_TO_XYZ), xyz),
        Space::DisplayP3 => encode(space, mul(&invert(&P3_TO_XYZ), xyz)),
        Space::A98Rgb => encode(space, mul(&invert(&A98_TO_XYZ), xyz)),
        Space::Rec2020 => encode(space, mul(&invert(&REC2020_TO_XYZ), xyz)),
        Space::ProphotoRgb => encode(
            space,
            mul(&invert(&PROPHOTO_TO_XYZ_D50), mul(&D65_TO_D50, xyz)),
        ),
        Space::XyzD65 => xyz,
        Space::XyzD50 => mul(&D65_TO_D50, xyz),
        Space::Lab => xyz_d50_to_lab(mul(&D65_TO_D50, xyz)),
        Space::Lch => rect_to_polar(xyz_d50_to_lab(mul(&D65_TO_D50, xyz))),
        Space::Oklab => xyz_to_oklab(xyz),
        Space::Oklch => rect_to_polar(xyz_to_oklab(xyz)),
    }
}

/// 任意两空间之间换算。sRGB 系（含 hsl / hwb）之间直接换算，不经 XYZ，避免舍入漂移。
pub(crate) fn convert(from: Space, c: [f64; 3], to: Space) -> [f64; 3] {
    let srgb_family = |s| matches!(s, Space::SrgbLegacy | Space::Srgb | Space::Hsl | Space::Hwb);
    if from == to
        || (matches!(from, Space::SrgbLegacy | Space::Srgb)
            && matches!(to, Space::SrgbLegacy | Space::Srgb))
    {
        return c;
    }
    if srgb_family(from) && srgb_family(to) {
        let rgb = match from {
            Space::Hsl => hsl_to_srgb(c),
            Space::Hwb => hwb_to_srgb(c),
            _ => c,
        };
        return match to {
            Space::Hsl => srgb_to_hsl(rgb),
            Space::Hwb => srgb_to_hwb(rgb),
            _ => rgb,
        };
    }
    from_xyz_d65(to, to_xyz_d65(from, c))
}

// ---------------- 颜色函数解析 ----------------

enum Unit {
    /// 百分号对应的满值。
    Percent(f64),
    Hue,
}

fn component(token: &str, unit: &Unit) -> Option<(f64, bool)> {
    let t = token.trim().to_ascii_lowercase();
    if t == "none" {
        return Some((0., true));
    }
    let number = |s: &str| s.parse::<f64>().ok().filter(|v| v.is_finite());
    let value = match unit {
        Unit::Percent(full) => match t.strip_suffix('%') {
            Some(p) => number(p)? / 100. * full,
            None => number(&t)?,
        },
        Unit::Hue => {
            let mut out = None;
            for (suffix, scale) in [
                ("deg", 1.),
                ("grad", 0.9),
                ("rad", 180. / std::f64::consts::PI),
                ("turn", 360.),
            ] {
                if let Some(n) = t.strip_suffix(suffix) {
                    out = Some(number(n)? * scale);
                    break;
                }
            }
            match out {
                Some(v) => v,
                None => number(&t)?,
            }
        }
    };
    Some((value, false))
}

fn split_args(inner: &str) -> Option<(Vec<&str>, Option<&str>, bool)> {
    let legacy = inner.contains(',');
    if legacy {
        let mut parts: Vec<_> = inner.split(',').map(str::trim).collect();
        let alpha = if parts.len() == 4 { parts.pop() } else { None };
        return Some((parts, alpha, true));
    }
    let (body, alpha) = match inner.split_once('/') {
        Some((b, a)) => (b, Some(a.trim())),
        None => (inner, None),
    };
    Some((body.split_ascii_whitespace().collect(), alpha, false))
}

fn alpha_of(token: Option<&str>) -> Option<(f64, bool)> {
    match token {
        None => Some((1., false)),
        Some(t) => component(t, &Unit::Percent(1.)).map(|(v, m)| (v.clamp(0., 1.), m)),
    }
}

/// 解析 hsl() / hwb() / lab() / lch() / oklab() / oklch() / color()。
fn parse_function(raw: &str) -> Option<Color> {
    let lower = raw.to_ascii_lowercase();
    let (name, rest) = lower.split_once('(')?;
    let inner = rest.strip_suffix(')')?.trim();
    let (space, units): (Space, [Unit; 3]) = match name.trim() {
        "hsl" | "hsla" => (
            Space::Hsl,
            [Unit::Hue, Unit::Percent(100.), Unit::Percent(100.)],
        ),
        "hwb" => (
            Space::Hwb,
            [Unit::Hue, Unit::Percent(100.), Unit::Percent(100.)],
        ),
        "lab" => (
            Space::Lab,
            [
                Unit::Percent(100.),
                Unit::Percent(125.),
                Unit::Percent(125.),
            ],
        ),
        "lch" => (
            Space::Lch,
            [Unit::Percent(100.), Unit::Percent(150.), Unit::Hue],
        ),
        "oklab" => (
            Space::Oklab,
            [Unit::Percent(1.), Unit::Percent(0.4), Unit::Percent(0.4)],
        ),
        "oklch" => (
            Space::Oklch,
            [Unit::Percent(1.), Unit::Percent(0.4), Unit::Hue],
        ),
        "color" => return parse_color_fn(inner),
        _ => return None,
    };
    let (parts, alpha, legacy) = split_args(inner)?;
    if parts.len() != 3 || (legacy && !matches!(space, Space::Hsl)) {
        return None;
    }
    let mut c = [0.; 3];
    let mut missing = [false; 4];
    for i in 0..3 {
        // 旧式逗号语法的 hsl() 要求饱和度与亮度带百分号，且不接受 none。
        if legacy && (i > 0 && !parts[i].ends_with('%') || parts[i] == "none") {
            return None;
        }
        let (v, m) = component(parts[i], &units[i])?;
        c[i] = v;
        missing[i] = m;
    }
    let (alpha, ma) = alpha_of(alpha)?;
    missing[3] = ma;
    match space {
        Space::Lab | Space::Lch => c[0] = c[0].clamp(0., 100.),
        Space::Oklab | Space::Oklch => c[0] = c[0].clamp(0., 1.),
        _ => {}
    }
    if matches!(space, Space::Lch | Space::Oklch) {
        c[1] = c[1].max(0.);
    }
    if matches!(space, Space::Hsl) {
        c[1] = c[1].max(0.);
    }
    // 旧式 hsl / hwb 在 Blink 中解析即换成 sRGB；保留 Hsl / Hwb 标签只为判定「旧式」。
    Some(Color {
        space,
        c,
        alpha,
        missing,
    })
}

fn parse_color_fn(inner: &str) -> Option<Color> {
    let (body, alpha) = match inner.split_once('/') {
        Some((b, a)) => (b, Some(a.trim())),
        None => (inner, None),
    };
    let mut fields = body.split_ascii_whitespace();
    let space = match fields.next()? {
        "srgb" => Space::Srgb,
        "srgb-linear" => Space::SrgbLinear,
        "display-p3" => Space::DisplayP3,
        "a98-rgb" => Space::A98Rgb,
        "prophoto-rgb" => Space::ProphotoRgb,
        "rec2020" => Space::Rec2020,
        "xyz" | "xyz-d65" => Space::XyzD65,
        "xyz-d50" => Space::XyzD50,
        _ => return None,
    };
    let parts: Vec<_> = fields.collect();
    if parts.len() != 3 {
        return None;
    }
    let mut c = [0.; 3];
    let mut missing = [false; 4];
    for i in 0..3 {
        let (v, m) = component(parts[i], &Unit::Percent(1.))?;
        c[i] = v;
        missing[i] = m;
    }
    let (alpha, ma) = alpha_of(alpha)?;
    missing[3] = ma;
    Some(Color {
        space,
        c,
        alpha,
        missing,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6)
    }

    #[test]
    fn modern_functions_parse_and_round_trip() {
        let StopColor::Value(c) = StopColor::parse("oklch(70% 0.1 200 / 50%)").unwrap() else {
            panic!()
        };
        assert_eq!(c.space, Space::Oklch);
        assert!((c.c[0] - 0.7).abs() < 1e-12 && (c.alpha - 0.5).abs() < 1e-12);
        let back = c.convert_to(Space::Srgb).convert_to(Space::Oklch);
        assert!(close(back.c, c.c));
        assert!(StopColor::parse("lab(50 none 20)").is_some());
        assert!(StopColor::parse("color(display-p3 1 0 0)").is_some());
        assert!(StopColor::parse("hsl(120, 50%, 25%)").unwrap().legacy());
        assert!(!StopColor::parse("lab(50 10 20)").unwrap().legacy());
        assert!(StopColor::parse("hsl(120, 50, 25%)").is_none());
    }

    #[test]
    fn hsl_matches_css_sample_code() {
        assert!(close(hsl_to_srgb([120., 100., 25.]), [0., 0.5, 0.]));
        assert!(close(srgb_to_hsl([0., 0.5, 0.]), [120., 100., 25.]));
    }

    #[test]
    fn hue_methods_follow_css_color_4() {
        assert_eq!(fix_hues(10., 350., HueMethod::Shorter), (10., -10.));
        assert_eq!(fix_hues(10., 350., HueMethod::Longer), (10., 350.));
        assert_eq!(fix_hues(350., 10., HueMethod::Increasing), (350., 370.));
        assert_eq!(fix_hues(10., 350., HueMethod::Decreasing), (10., -10.));
    }

    #[test]
    fn achromatic_hue_takes_the_other_endpoint() {
        let white = Color::from_rgba8([255; 4]);
        let blue = Color::from_rgba8([0, 0, 255, 255]);
        let mid = Color::interpolate(&white, &blue, Space::Oklch, HueMethod::Shorter, 0.5);
        let blue_h = blue.convert_to(Space::Oklch).c[2];
        assert!((mid.c[2] - blue_h).abs() < 1e-6);
    }
}
