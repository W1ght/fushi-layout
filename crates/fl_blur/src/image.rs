//! 图像模糊：SkBlurEngine 的 CPU 光栅实现（`RasterBlurEngine` → `Raster8888BlurAlgorithm`）。
//!
//! 选核（`Raster8888BlurAlgorithm::blur` 的 `makeMaker`，逐轴独立）：
//! 1. Chromium 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，跳过 σ < 2 的浮点 `GaussianPass`；
//! 2. `ThreeBoxApproxPass`：窗口 `BoxBlurWindow(σ) < 255`（σ ≲ 135）；窗口为 1 的一轴是恒等变换，
//!    `eval_blur_passes` 直接跳过；
//! 3. `TentPass`：窗口 `3·window/2 < 4104`。只有旧式（legacy）模糊会走到：非旧式模糊的
//!    `maxSigma()` 是 135，任一轴 σ > 135 时 `FilterResult::rescale` 先缩小图像，低分辨率上的
//!    σ' ≤ 135，仍是三次盒式（见 [`crate::rescale`]）。
//!
//! `eval_blur_passes` 先横向后纵向，两趟之间结果量化为 8 位（就地写回 8888 图层）；区域外按
//! 透明处理（decal）。8888 的四个通道在 skvx 四路向量里互不影响，逐通道运行同一滑窗结果相同。
use alloc::vec;

use crate::boxes::{rings, Boxes};

/// `ThreeBoxApproxPass` 的窗口上限：三级累加和的峰值约为 window³·255，必须放得进 u32。
const THREE_BOX_WINDOW_LIMIT: usize = 255;
/// `TentPass` 的窗口上限，超出时按上限截断（Skia 在这之前已经缩放）。
const TENT_WINDOW_LIMIT: usize = 4104;

/// `SK_MaxS32FitsInFloat`：f32 能精确表示的最大 i32。
const MAX_S32_FITS_IN_FLOAT: f32 = 2_147_483_520.0;

/// `sk_float_saturate2int`：截到 i32 能表示的范围，NaN 取上限。
pub(crate) fn saturate2int(x: f32) -> i32 {
    if x.is_nan() {
        return MAX_S32_FITS_IN_FLOAT as i32;
    }
    x.clamp(-MAX_S32_FITS_IN_FLOAT, MAX_S32_FITS_IN_FLOAT) as i32
}

/// `SkBlurEngine::BoxBlurWindow`：与 σ 等效的三次盒式窗口，至少为 1。
/// 按 f32 计算 `floor(σ·3·sqrt(2π)/4 + 0.5)`（`SK_FloatPI` 与 f32 的 π 相同）。
pub fn box_blur_window(sigma: f32) -> usize {
    let root = libm::sqrtf(2.0 * core::f32::consts::PI);
    let window = saturate2int(libm::floorf(sigma * 3.0 * root / 4.0 + 0.5));
    window.max(1) as usize
}

/// `SkBlurEngine::IsEffectivelyIdentity`。
pub fn is_effectively_identity(sigma: f32) -> bool {
    sigma <= 0.03
}

/// `SkBlurEngine::SigmaToRadius`：Skia 为一轴模糊额外分配的行数（`ceil(3σ)`）。
pub fn sigma_to_radius(sigma: f32) -> usize {
    if is_effectively_identity(sigma) {
        0
    } else {
        saturate2int(libm::ceilf(3.0 * sigma)).max(0) as usize
    }
}

/// 一轴的滑窗；`None` 表示这一轴不模糊。
fn pass(sigma: f32) -> Option<Boxes> {
    if !sigma.is_finite() || is_effectively_identity(sigma) {
        return None;
    }
    let window = box_blur_window(sigma);
    if window <= 1 {
        return None;
    }
    if window < THREE_BOX_WINDOW_LIMIT {
        return Some(Boxes::three(window, false));
    }
    // 高斯窗口的有效覆盖约为 3 倍窗口，两次盒式约为 2 倍，故取 3/2。
    let tent = (3 * window / 2).min(TENT_WINDOW_LIMIT - 1);
    Some(Boxes::tent(tent))
}

/// 模糊核单侧影响的像素数（Skia 的 border）。这一轴不模糊时为 0。
/// 调用方按它给输入四周补透明边（decal）或镜像延拓（`backdrop-filter` 的 kMirror）。
/// σ > 135 走缩放路径，输出区每侧比输入多 `ceil(3σ − 1e-3)`（`Builder::blur` 的半径），之外为 0。
pub fn border(sigma: f32) -> usize {
    if sigma > crate::rescale::MAX_SIGMA {
        return crate::rescale::radius(sigma);
    }
    pass(sigma).map_or(0, |p| p.border)
}

/// 交错存放的多通道平面（预乘 RGBA8 为 4 通道，单独的覆盖率平面为 1 通道）的两轴模糊。
/// `sigma` 为设备像素中的 `[横向, 纵向]` 标准差。就地写回，输出与输入逐格对齐，
/// 区域外按透明处理：需要模糊外溢到区域外的结果时，调用方先在四周留出 [`border`] 宽的透明边。
///
/// 任一轴 σ > 135 时按 [`crate::rescale::blur`] 缩小、模糊、放大，整个缓冲区既当输入图层
/// 也当输出区。输入图层边界与缓冲区不同（例如缓冲区含透明边）时，缩放的几何与 Skia 不同，
/// 调用方应改用 [`crate::rescale::blur`] 传入真实的图层边界。
pub fn blur(pixels: &mut [u8], width: usize, height: usize, channels: usize, sigma: [f32; 2]) {
    if width == 0 || height == 0 || channels == 0 || pixels.len() != width * height * channels {
        return;
    }
    if crate::rescale::needs_rescale(sigma) {
        let bounds = crate::rescale::IRect::new(0, 0, width as i32, height as i32);
        let layer = crate::rescale::Layer {
            pixels: &*pixels,
            bounds,
            channels,
        };
        let result = crate::rescale::blur(&layer, sigma, [0.0; 2], bounds);
        match result {
            Some(r) => pixels.copy_from_slice(&r.finish()),
            None => pixels.fill(0),
        }
        return;
    }
    blur_direct(pixels, width, height, channels, sigma);
}

/// 不缩放的两轴模糊（σ ≤ 135 时 Skia 直接在原分辨率上跑 `eval_blur_passes`）。
pub(crate) fn blur_direct(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    channels: usize,
    sigma: [f32; 2],
) {
    if width == 0 || height == 0 || channels == 0 || pixels.len() != width * height * channels {
        return;
    }
    let [horizontal, vertical] = sigma.map(pass);
    let mut src = vec![0u8; width.max(height)];
    let mut dst = vec![0u8; width.max(height)];
    let mut buffers = rings();
    if let Some(pass) = &horizontal {
        for row in pixels.chunks_exact_mut(width * channels) {
            for c in 0..channels {
                for (x, v) in src[..width].iter_mut().enumerate() {
                    *v = row[x * channels + c];
                }
                pass.run(&src[..width], &mut dst[..width], &mut buffers);
                for (x, v) in dst[..width].iter().enumerate() {
                    row[x * channels + c] = *v;
                }
            }
        }
    }
    if let Some(pass) = &vertical {
        let stride = width * channels;
        for x in 0..width {
            for c in 0..channels {
                for (y, v) in src[..height].iter_mut().enumerate() {
                    *v = pixels[y * stride + x * channels + c];
                }
                pass.run(&src[..height], &mut dst[..height], &mut buffers);
                for (y, v) in dst[..height].iter().enumerate() {
                    pixels[y * stride + x * channels + c] = *v;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_matches_skia_box_blur_window() {
        // floor(σ·3·√(2π)/4 + 0.5)，至少为 1。
        assert_eq!(box_blur_window(0.), 1);
        assert_eq!(box_blur_window(0.5), 1);
        assert_eq!(box_blur_window(1.), 2);
        assert_eq!(box_blur_window(2.), 4);
        assert_eq!(box_blur_window(3.), 6);
        assert_eq!(box_blur_window(10.), 19);
        assert_eq!(box_blur_window(135.), 254);
    }

    #[test]
    fn small_sigma_still_uses_boxes() {
        // SK_AVOID_SLOW_RASTER_PIPELINE_BLURS：σ < 2 也是盒式，窗口 2 的核为 [1,3,3,1]/8 的变体。
        assert_eq!(border(1.0), 2);
        assert_eq!(border(0.79), 0);
        assert_eq!(border(0.8), 2);
    }

    #[test]
    fn transparent_outside_and_mass_kept_inside() {
        let (w, h) = (21, 21);
        let mut plane = vec![0u8; w * h];
        for y in 5..16 {
            for x in 5..16 {
                plane[y * w + x] = 255;
            }
        }
        blur(&mut plane, w, h, 1, [2.0, 2.0]);
        assert_eq!(plane[10 * w + 10], 255);
        assert_eq!(plane[0], 0);
        assert!(plane[10 * w + 4] > 0 && plane[10 * w + 4] < 255);
    }
}
