//! 纯色绘制源：Chrome 把 CSS 颜色交给 Skia 后，8 位像素到底怎么算出来。
//!
//! Blink 绘制纯色时把 `Color::toSkColor4f()`（扩展 sRGB、直通、单精度，不做色域映射）交给
//! `cc::PaintFlags` / `SkPaint::setColor4f`。CPU 栅格化时 `SkBlitter::Choose`（Skia
//! `70d936b6`，Chrome 158 的 DEPS）按 `UseLegacyBlitter` 二选一：
//!
//! - **旧式 32 位绘制器**（`SkARGB32_Blitter` 等）：源色是 `SkPaint::getColor()`，即对直通浮点色做
//!   `Sk4f_toL32`（`x*255+0.5` 截断）得到 8 位直通色，再 `SkPreMultiplyColor`
//!   （`SkMulDiv255Round`）预乘。条件是 src-over、不抖动、目标为 N32，且目标色彩空间为 sRGB 时
//!   颜色 `fitsInBytes()`（四个分量都在 [0, 1]）。Chrome 的栅格目标带 sRGB 色彩空间，所以
//!   **色域内**的颜色走这条：先量化直通色、再预乘——这正是引擎一直输出直通 RGBA8 的做法，
//!   两个绘制端按 8 位直通色绘制即逐位一致。
//! - **光栅流水线**（`SkRasterPipelineBlitter`）：颜色不 `fitsInBytes()`（分量越出 [0, 1]，
//!   `lab()` / `oklch()` / `color(display-p3 …)` / `color-mix()` 常见）时走这条，**先预乘再量化**：
//!   `SkColor4f::premul()`（单精度 `c*a`）→ 常量折叠 `appendClampIfNormalized`（只有 `clamp_01`，
//!   没有 `clamp_gamut`）→ `appendConstantColor`：三个分量都在 [0, a] 时进低精度流水线，
//!   `uniform_color` 存 `(p*255 + 0.5)` 截断的 16 位整数；否则（某分量 `c*a > a`，即 `c > 1` 且
//!   半透明）只能走高精度流水线 `unbounded_uniform_color`，源色保持浮点。混合也随之不同：
//!   低精度 src-over 是 `s + div255_accurate(d*(255-sa))`（Chrome 没有定义
//!   `SK_USE_INACCURATE_DIV255_IN_BLEND`），覆盖率用 `lerp`（`div255` 为 `(v+255)>>8`）；高精度是
//!   `mad(d, 1-sa, s)`、`lerp = mad(to-from, t, from)`，参考机器（x86-64，AVX2 / AVX-512）选的
//!   HSW / SKX 实现里 `mad` 是 FMA、`round` 是 `cvtps`（就近舍入到偶数），目标像素按
//!   `u8 * (1/255.0f)` 读入。不透明源（a = 1）的 src-over 被降为 src。
//!
//! 引擎在帧里给走光栅流水线的颜色附上 [`PaintColor::source`]（见 `docs/display.md`）：
//! 一组「交给 Skia 的直通浮点色」，由 [`skia_source`] 预先做掉 `clamp_01`，使 Skia 自己的
//! `premul()` 恰好得到 Chrome 折叠后的预乘值。Windows 原生端把它交给 Skia 并用一个不透明
//! 着色器裁剪强制走光栅流水线；tiny-skia 端没有可用的流水线入口，用 [`Source::blend`]
//! 逐像素按上面的运算混合。

use super::color_space::Color;

/// 一个纯色的绘制信息。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PaintColor {
    /// Chrome 走光栅流水线时，交给 Skia 的直通浮点色；走旧式绘制器时为 `None`
    /// （此时帧里的 `color`，即 `Sk4f_toL32` 量化的直通 RGBA8，就是旧式绘制器的源色）。
    pub source: Option<[f32; 4]>,
}

impl PaintColor {
    pub(crate) fn from_color(c: Color) -> Self {
        let [r, g, b] = c.to_srgb(false);
        Self {
            source: skia_source([r, g, b, c.alpha]),
        }
    }
}

/// `SkColor4f::fitsInBytes()`。
fn fits_in_bytes(c: [f32; 4]) -> bool {
    c.iter().all(|&v| (0.0..=1.0).contains(&v))
}

/// 光栅流水线路径下交给 Skia 的直通浮点色；色域内（旧式绘制器）返回 `None`。
///
/// 返回值 `s` 满足：Skia 对 `s` 做 `premul()`（`s*a`，单精度）得到的值与 Chrome 对原色做
/// `premul()` 再 `clamp_01` 的结果逐位相同：负分量取 0（`0*a = 0`），[0, 1] 内原样，
/// 大于 1 的分量在 `c*a <= 1` 时原样（乘积相同），`c*a > 1` 时取一个 `s` 使 `s*a` 舍入为 1；
/// 不透明时 `clamp_01` 后整色都在 [0, 1]，直接截到 1。
pub(crate) fn skia_source([r, g, b, a]: [f32; 4]) -> Option<[f32; 4]> {
    if fits_in_bytes([r, g, b, a]) || a.is_nan() || a <= 0.0 {
        return None;
    }
    let a = a.min(1.0);
    let channel = |x: f32| -> f32 {
        if x.is_nan() || x <= 0.0 {
            0.0
        } else if a == 1.0 {
            x.min(1.0)
        } else if x * a <= 1.0 {
            x
        } else {
            reciprocal_hitting_one(a)
        }
    };
    Some([channel(r), channel(g), channel(b), a])
}

/// 找一个 `y` 使单精度 `y*a` 恰好舍入为 1（a 在 (0, 1)）。从 `1/a` 附近逐个试；个别 `a` 不存在
/// 这样的 `y` 时取乘积大于 1 的最小者：全覆盖像素经 `store` 截到 255 与 Chrome 相同，只有抗锯齿
/// 边缘的插值可能差一个单精度末位。
fn reciprocal_hitting_one(a: f32) -> f32 {
    let guess = 1.0 / a;
    let mut above = None;
    for k in -8i32..=8 {
        let y = f32::from_bits((guess.to_bits() as i32 + k) as u32);
        let p = y * a;
        if p == 1.0 {
            return y;
        }
        if p > 1.0 && above.is_none() {
            above = Some(y);
        }
    }
    above.unwrap_or(guess)
}

/// Chrome 折叠后的常量源色。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    /// 低精度流水线：`uniform_color` 的预乘 8 位值（存在 16 位里）；`opaque` 时 src-over 降为 src。
    Lowp { rgba: [u16; 4], opaque: bool },
    /// 高精度流水线：预乘浮点源色（某分量大于 alpha），alpha 小于 1。
    Highp([f32; 4]),
}

impl Source {
    /// 由帧里的 `source`（[`skia_source`] 的结果）还原 Skia `appendConstantColor` 选的流水线。
    pub fn from_skia_input([r, g, b, a]: [f32; 4]) -> Self {
        let p = [r * a, g * a, b * a, a];
        let lowp = p[..3].iter().all(|&v| (0.0..=a).contains(&v));
        if lowp {
            // `color * 255.0f + 0.5f` 后转 uint16_t（截断）。
            Self::Lowp {
                rgba: p.map(|v| (v * 255.0 + 0.5) as u16),
                opaque: a == 1.0,
            }
        } else {
            Self::Highp(p)
        }
    }

    /// 把源色以 `coverage`（0..=255，抗锯齿或字形蒙版的覆盖率）混合到预乘 RGBA8 像素 `dst`。
    pub fn blend(self, dst: [u8; 4], coverage: u8) -> [u8; 4] {
        if coverage == 0 {
            return dst;
        }
        match self {
            Self::Lowp { rgba, opaque } => {
                let sa = rgba[3];
                let mut out = [0u8; 4];
                for i in 0..4 {
                    let d = u16::from(dst[i]);
                    let blended = if opaque {
                        rgba[i]
                    } else {
                        rgba[i] + div255_accurate(d * (255 - sa))
                    };
                    let v = if coverage == 255 {
                        blended
                    } else {
                        let c = u16::from(coverage);
                        div255(d * (255 - c) + blended * c)
                    };
                    out[i] = v.min(255) as u8;
                }
                out
            }
            Self::Highp(s) => {
                let inv = 1.0 - s[3];
                let c = f32::from(coverage) * (1.0 / 255.0);
                let mut out = [0u8; 4];
                for i in 0..4 {
                    let d = f32::from(dst[i]) * (1.0 / 255.0);
                    let blended = libm::fmaf(d, inv, s[i]);
                    let v = if coverage == 255 {
                        blended
                    } else {
                        libm::fmaf(blended - d, c, d)
                    };
                    // store_8888：to_unorm = round(min(max(0, v*255), 255))，cvtps 就近舍入到偶数。
                    let v = libm::fmaf(v, 255.0, 0.0);
                    let v = if v > 0.0 { v } else { 0.0 };
                    let v = if v < 255.0 { v } else { 255.0 };
                    out[i] = v.round_ties_even() as u8;
                }
                out
            }
        }
    }
}

/// Skia 低精度 `div255`（x86）：`(v + 255) / 256`。
fn div255(v: u16) -> u16 {
    (v + 255) >> 8
}

/// Skia 低精度 `div255_accurate`：`v += 128; (v + v/256) / 256`。
fn div255_accurate(v: u16) -> u16 {
    let v = v + 128;
    (v + (v >> 8)) >> 8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_gamut_colors_keep_the_legacy_path() {
        assert_eq!(skia_source([0.2, 0.4, 0.6, 0.5]), None);
        assert_eq!(skia_source([1.0, 0.0, 0.0, 1.0]), None);
    }

    #[test]
    fn negative_channels_clamp_and_stay_lowp() {
        let s = skia_source([-0.01, 0.5, 0.3, 0.5]).unwrap();
        assert_eq!(s, [0.0, 0.5, 0.3, 0.5]);
        // 预乘后量化：0.5*0.5 = 0.25 → 64；先量化直通色（128）再预乘也是 64，
        // 但 0.3*0.5 = 0.15 → 38.75 截断前 +0.5 → 38；直通 77 预乘为 round(77*128/255) = 39。
        let Source::Lowp { rgba, opaque } = Source::from_skia_input(s) else {
            panic!();
        };
        assert!(!opaque);
        assert_eq!(rgba, [0, 64, 38, 128]);
    }

    #[test]
    fn super_luminous_translucent_channels_go_highp() {
        let s = skia_source([1.2, 0.5, 0.0, 0.5]).unwrap();
        assert_eq!(s[0], 1.2);
        assert!(matches!(Source::from_skia_input(s), Source::Highp(_)));
        let s = skia_source([3.0, 0.5, 0.0, 0.5]).unwrap();
        assert_eq!(s[0] * 0.5, 1.0);
        // 不透明时整体截到 [0, 1]，回到低精度。
        let s = skia_source([1.2, -0.1, 0.5, 1.0]).unwrap();
        assert_eq!(s, [1.0, 0.0, 0.5, 1.0]);
        assert_eq!(
            Source::from_skia_input(s),
            Source::Lowp {
                rgba: [255, 0, 128, 255],
                opaque: true
            }
        );
    }

    #[test]
    fn lowp_blend_uses_accurate_div255_for_src_over() {
        let src = Source::Lowp {
            rgba: [0, 64, 38, 128],
            opaque: false,
        };
        // 白底：255 + ... 分量 = s + div255_accurate(255*127) = s + 127。
        assert_eq!(src.blend([255; 4], 255), [127, 191, 165, 255]);
        assert_eq!(src.blend([10, 20, 30, 255], 0), [10, 20, 30, 255]);
        let half = src.blend([255; 4], 128);
        assert_eq!(half[3], 255);
    }

    #[test]
    fn highp_blend_saturates_like_store_8888() {
        let src = Source::from_skia_input(skia_source([1.6, 0.5, 0.0, 0.8]).unwrap());
        let out = src.blend([255, 255, 255, 255], 255);
        assert_eq!(out[0], 255);
        assert_eq!(out[3], 255);
        // 0.5*0.8 = 0.4；0.4 + 1*(1-0.8) = 0.6 → 153。
        assert_eq!(out[1], 153);
    }
}
