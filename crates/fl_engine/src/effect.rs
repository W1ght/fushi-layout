//! fl-display/2 `push_effect` 图层：CSS `filter`、`backdrop-filter`、`mix-blend-mode`
//! 与 `isolation` 的绘制语义，两个绘制端共用。
//!
//! Blink 把这些属性放进同一个 EffectPaintPropertyNode：滤镜先作用于元素的整组内容，
//! 然后是 clip-path，再乘整体透明度，最后按混合模式合成到父层
//! （Filter Effects 1 §1、Compositing 1 §3）。引擎据此拆成两层：
//! 外层（透明度、混合模式、背景滤镜）在 `push_path` 之外，
//! 内层（只有 `filter`）在 `push_path` 之内。
//!
//! 运算一律在设备像素、预乘 RGBA8 上进行：
//! - `blur()` 与 `drop-shadow()` 复用 [`super::drop_shadow`] 的 SkBlurEngine 整数滑窗；
//! - 颜色函数按 SkColorFilters::Matrix 在光栅流水线中的步骤：去预乘 → 4×5 矩阵 →
//!   钳到 [0, 1] → 预乘 → 乘 255 后舍入，各步都是 IEEE 754 正确舍入的 f32 基本运算；
//! - `url(#id)` 引用的 SVG 滤镜交给 resvg 的滤镜图（与 SVG 图片同一实现）。
//!
//! 混合模式由各绘制端的光栅库完成（tiny-skia 是 Skia 光栅流水线的移植，
//! windows-skia 直接使用 Skia），这里只给出协议值。
use super::{drop_shadow, DropShadow};
use crate::fragments::Rect;
use serde::{Deserialize, Serialize};

/// 单个滤镜函数。长度为 CSS px，绘制端乘 DPR 映射到设备像素。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "fn", rename_all = "snake_case")]
pub enum FilterOp {
    /// 行主序 4×5 颜色矩阵（共 20 项），作用于 sRGB 非预乘分量，
    /// 第五列的单位是 0..1（与 SkColorFilters::Matrix 相同）。
    Matrix { values: Vec<f32> },
    /// 两轴标准差（CSS px）。CSS `blur(<length>)` 的参数本身就是标准差。
    Blur { std_dev: [f64; 2] },
    /// `drop-shadow()`：模糊半径按 Blink `BlurRadiusToStdDev` 取一半作标准差，
    /// 与 `push_shadow` 的单个投影同义。
    DropShadow { shadow: DropShadow },
    /// `url(#id)` 引用的 SVG `<filter>`。`resource` 指向 `images` 表里的 SVG 文档，
    /// 文档内唯一的滤镜作用在一个位于原点、大小等于元素边框盒的矩形上；
    /// `origin` 是边框盒左上角在视口中的 CSS px 坐标（滤镜用户空间的原点）。
    Svg { resource: usize, origin: [f64; 2] },
}

/// Compositing 1 的混合模式。`normal` 即 source-over。
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
}

impl BlendMode {
    /// CSS 关键字（不区分大小写）。未知值返回 `None`，整条声明无效。
    pub fn parse(keyword: &str) -> Option<Self> {
        const ALL: [(&str, BlendMode); 17] = [
            ("normal", BlendMode::Normal),
            ("multiply", BlendMode::Multiply),
            ("screen", BlendMode::Screen),
            ("overlay", BlendMode::Overlay),
            ("darken", BlendMode::Darken),
            ("lighten", BlendMode::Lighten),
            ("color-dodge", BlendMode::ColorDodge),
            ("color-burn", BlendMode::ColorBurn),
            ("hard-light", BlendMode::HardLight),
            ("soft-light", BlendMode::SoftLight),
            ("difference", BlendMode::Difference),
            ("exclusion", BlendMode::Exclusion),
            ("hue", BlendMode::Hue),
            ("saturation", BlendMode::Saturation),
            ("color", BlendMode::Color),
            ("luminosity", BlendMode::Luminosity),
            ("plus-lighter", BlendMode::PlusLighter),
        ];
        ALL.iter()
            .find(|(name, _)| keyword.eq_ignore_ascii_case(name))
            .map(|&(_, mode)| mode)
    }
}

/// 背景滤镜的读取方式。Chromium 读取背景时以镜像方式延拓边缘
/// （cc::RenderSurfaceFilters 对 backdrop-filter 的模糊使用 SkTileMode::kMirror），
/// 元素自身的 `filter` 则按透明延拓（kDecal）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Decal,
    Mirror,
}

/// Skia 光栅流水线把 [0, 1] 浮点写回 8 位时乘 255 后取最近整数
/// （x86 的 `_mm_cvtps_epi32`，平局取偶）。
fn to_unorm(v: f32) -> u8 {
    (v.clamp(0., 1.) * 255.).round_ties_even() as u8
}

/// SkColorFilters::Matrix：去预乘 → 4×5 矩阵 → 钳制 → 预乘 → 写回。
fn color_matrix(pixels: &mut [u8], m: &[f32]) {
    if m.len() != 20 {
        return;
    }
    for p in pixels.chunks_exact_mut(4) {
        let a = f32::from(p[3]) / 255.;
        // 去预乘：a 为 0 时乘 0，与 Skia `unpremul` 阶段相同。
        let inv = if a == 0. { 0. } else { 1. / a };
        let c = [
            f32::from(p[0]) / 255. * inv,
            f32::from(p[1]) / 255. * inv,
            f32::from(p[2]) / 255. * inv,
            a,
        ];
        let mut out = [0f32; 4];
        for (i, o) in out.iter_mut().enumerate() {
            let row = &m[i * 5..i * 5 + 5];
            // 与流水线相同的乘加顺序：r·m0 + g·m1 + b·m2 + a·m3 + m4。
            *o = (row[0] * c[0] + row[1] * c[1] + row[2] * c[2] + row[3] * c[3] + row[4])
                .clamp(0., 1.);
        }
        let alpha = out[3];
        p[0] = to_unorm(out[0] * alpha);
        p[1] = to_unorm(out[1] * alpha);
        p[2] = to_unorm(out[2] * alpha);
        p[3] = to_unorm(alpha);
    }
}

/// 镜像延拓下标（Skia kMirror：…2 1 0 | 0 1 2 … n-1 | n-1 n-2 …）。
fn mirror(i: i64, n: i64) -> usize {
    let period = 2 * n;
    let k = i.rem_euclid(period);
    (if k < n { k } else { period - 1 - k }) as usize
}

/// 在 `[x0, y0, x1, y1)` 的设备区域内模糊。`Mirror` 时先按核宽镜像延拓再裁回。
fn blur_region(pixels: &mut [u8], width: usize, region: [usize; 4], sigma: [f64; 2], edge: Edge) {
    let [x0, y0, x1, y1] = region;
    let pad = match edge {
        Edge::Decal => [0, 0],
        Edge::Mirror => sigma.map(drop_shadow::blur_border),
    };
    let (rw, rh) = (x1 - x0, y1 - y0);
    let (bw, bh) = (rw + 2 * pad[0], rh + 2 * pad[1]);
    if rw == 0 || rh == 0 {
        return;
    }
    let mut buf = vec![0u8; bw * bh * 4];
    for by in 0..bh {
        let sy = y0 + mirror(by as i64 - pad[1] as i64, rh as i64);
        for bx in 0..bw {
            let sx = x0 + mirror(bx as i64 - pad[0] as i64, rw as i64);
            let s = (sy * width + sx) * 4;
            let d = (by * bw + bx) * 4;
            buf[d..d + 4].copy_from_slice(&pixels[s..s + 4]);
        }
    }
    // σ > 135 时 fl_blur 按 Skia 先缩小再模糊再放大，并以整个缓冲区为输入图层：Decal 下缓冲区就是
    // 滤镜区域，与 Skia 一致；Mirror（backdrop-filter）下 Skia 把周期平铺推迟到缩小之后
    // （FilterResult::rescale 的 deferPeriodicTiling），这里仍先镜像延拓再缩放，尚未移植。
    drop_shadow::blur_planes(&mut buf, bw, bh, 4, sigma);
    for y in 0..rh {
        let s = ((y + pad[1]) * bw + pad[0]) * 4;
        let d = ((y0 + y) * width + x0) * 4;
        pixels[d..d + rw * 4].copy_from_slice(&buf[s..s + rw * 4]);
    }
}

/// resvg 解析 `Svg` 资源并对整幅图层运行滤镜图。资源无效时按 Filter Effects 1
/// 「引用不存在的滤镜则不应用滤镜」保留原图。
fn svg_filter(
    pixels: &mut Vec<u8>,
    width: usize,
    height: usize,
    dpr: f64,
    source: &str,
    origin: [f64; 2],
) {
    let Ok(url) = crate::data_url::parse_data_url(source) else {
        return;
    };
    if url.media_type != "image/svg+xml" {
        return;
    }
    let Ok(tree) = crate::images::svg_tree(&url.decode_text()) else {
        return;
    };
    let Some(filter) = tree.filters().first() else {
        return;
    };
    let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
        return;
    };
    let Some(size) = tiny_skia::IntSize::from_wh(w, h) else {
        return;
    };
    let Some(mut layer) = tiny_skia::Pixmap::from_vec(std::mem::take(pixels), size) else {
        return;
    };
    let scale = dpr as f32;
    let ts = tiny_skia::Transform::from_row(
        scale,
        0.,
        0.,
        scale,
        (origin[0] * dpr) as f32,
        (origin[1] * dpr) as f32,
    );
    resvg::apply_filter(filter, ts, &mut layer);
    *pixels = layer.take();
}

/// 对整幅画布大小的预乘 RGBA8 图层依次运行滤镜链。
/// `region` 限定作用范围（设备像素 `[x0, y0, x1, y1)`）；背景滤镜传入元素边框盒
/// 的整数外包区域并用 `Edge::Mirror`，元素滤镜传入整幅图层并用 `Edge::Decal`。
#[allow(clippy::too_many_arguments)]
pub fn apply(
    pixels: &mut Vec<u8>,
    width: usize,
    height: usize,
    dpr: f64,
    ops: &[FilterOp],
    images: &[String],
    region: [usize; 4],
    edge: Edge,
) {
    if pixels.len() != width * height * 4 {
        return;
    }
    let [x0, y0, x1, y1] = [
        region[0].min(width),
        region[1].min(height),
        region[2].min(width),
        region[3].min(height),
    ];
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    for op in ops {
        match op {
            FilterOp::Matrix { values } => {
                for y in y0..y1 {
                    let row = &mut pixels[(y * width + x0) * 4..(y * width + x1) * 4];
                    color_matrix(row, values);
                }
            }
            FilterOp::Blur { std_dev } => {
                let sigma = std_dev.map(|v| v.max(0.) * dpr);
                blur_region(pixels, width, [x0, y0, x1, y1], sigma, edge);
            }
            FilterOp::DropShadow { shadow } => {
                let Some(out) = drop_shadow::compose(pixels, width, height, dpr, &[*shadow]) else {
                    continue;
                };
                // compose 的输出覆盖墨迹与投影的并集，其余位置必为透明。
                pixels.fill(0);
                for row in 0..out.height {
                    let s = row * out.width * 4;
                    let d = ((out.y + row) * width + out.x) * 4;
                    pixels[d..d + out.width * 4].copy_from_slice(&out.pixels[s..s + out.width * 4]);
                }
            }
            FilterOp::Svg { resource, origin } => {
                if let Some(source) = images.get(*resource) {
                    svg_filter(pixels, width, height, dpr, source, *origin);
                }
            }
        }
    }
}

/// 元素边框盒映射到设备像素后的整数外包区域，截到画布。
pub fn device_region(rect: &Rect, dpr: f64, width: usize, height: usize) -> [usize; 4] {
    let clamp = |v: f64, max: usize| v.max(0.).min(max as f64) as usize;
    [
        clamp((rect.x * dpr).floor(), width),
        clamp((rect.y * dpr).floor(), height),
        clamp(((rect.x + rect.width) * dpr).ceil(), width),
        clamp(((rect.y + rect.height) * dpr).ceil(), height),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_unpremultiplies_before_and_premultiplies_after() {
        // invert(1) 作用于半透明白：非预乘白变黑，透明度不变。
        let mut px = vec![128, 128, 128, 128];
        let invert = [
            -1., 0., 0., 0., 1., 0., -1., 0., 0., 1., 0., 0., -1., 0., 1., 0., 0., 0., 1., 0.,
        ];
        color_matrix(&mut px, &invert);
        assert_eq!(px, vec![0, 0, 0, 128]);
    }

    #[test]
    fn mirror_reflects_edges_without_repeating_the_far_side() {
        let n = 3;
        let seq: Vec<usize> = (-3..6).map(|i| mirror(i, n)).collect();
        assert_eq!(seq, vec![2, 1, 0, 0, 1, 2, 2, 1, 0]);
    }

    #[test]
    fn blend_keywords_round_trip() {
        assert_eq!(BlendMode::parse("Color-Dodge"), Some(BlendMode::ColorDodge));
        assert_eq!(BlendMode::parse("plus-darker"), None);
    }

    #[test]
    fn mirrored_blur_keeps_a_flat_backdrop_flat() {
        // 镜像延拓下均匀背景模糊后不变暗；透明延拓则在边缘变暗。
        let (w, h) = (12, 12);
        let mut flat = vec![200u8; w * h * 4];
        apply(
            &mut flat,
            w,
            h,
            1.,
            &[FilterOp::Blur { std_dev: [3., 3.] }],
            &[],
            [0, 0, w, h],
            Edge::Mirror,
        );
        assert!(flat.iter().all(|&v| v == 200));
    }

    #[test]
    fn huge_backdrop_blur_is_clamped_to_skia_max_sigma() {
        // backdrop-filter: blur(100000px)：σ 按 SkBlurImageFilter 的 kMaxSigma 截到 532，镜像延拓
        // 每侧至多 ceil(3·532) = 1596 像素，缓冲区有界（未截断时每侧 30 万像素、约 360 GB）。
        let border = drop_shadow::blur_border(100_000.);
        assert_eq!(border, drop_shadow::blur_border(532.));
        assert_eq!(border, 1596);
        assert_eq!(drop_shadow::blur_border(f64::INFINITY), border);
        assert_eq!(drop_shadow::blur_border(f64::NAN), 0);
        let (w, h) = (16, 16);
        let mut flat = vec![200u8; w * h * 4];
        apply(
            &mut flat,
            w,
            h,
            2.,
            &[FilterOp::Blur {
                std_dev: [100_000., 100_000.],
            }],
            &[],
            [0, 0, w, h],
            Edge::Mirror,
        );
        // 与截到上限的 σ 结果逐位相同。
        let mut capped = vec![200u8; w * h * 4];
        apply(
            &mut capped,
            w,
            h,
            1.,
            &[FilterOp::Blur {
                std_dev: [532., 532.],
            }],
            &[],
            [0, 0, w, h],
            Edge::Mirror,
        );
        assert_eq!(flat, capped);
    }
}
