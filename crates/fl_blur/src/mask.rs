//! 蒙版模糊：`SkMaskFilter::MakeBlur`（Blink 的 `box-shadow` 经 DrawLooper 设置）在 CPU 光栅上的实现。
//!
//! - 任意形状：`SkBlurMaskFilterImpl::filterMask` → `SkBlurMask::BoxBlur` → `SkMaskBlurFilter`（[`blur`]）。
//!   σ 先按 `kMaxBlurDeviceSigma` 截到 128，再按 `SkTPin` 截到 [0, 135]；
//!   σ < 1/3（`hasNoBlur`）时不模糊，Skia 改画原形状；σ < 2 走 `small_blur`（`SkGaussFilter`
//!   整数高斯核，先纵向后横向）；否则 `PlanGauss` 三次盒式（窗口按 f64 计算，先横向后纵向）。
//!   与图像模糊（[`crate::image`]）相比：阈值不同、σ < 2 不是盒式、盒式的取整也不同。
//! - 单个矩形：`filterRectsToNine` → `SkBlurMask::BlurRect` 的解析轮廓（[`BlurRect`]），
//!   九宫格的条件不满足时（矩形相对模糊太小）回到任意形状路径（[`rect_is_analytic`]）。
use alloc::vec;
use alloc::vec::Vec;

use crate::boxes::{rings, Boxes};
use crate::gauss;
use crate::image::saturate2int;

/// `SkBlurMaskFilterImpl` 的 `kMaxBlurDeviceSigma`。
pub const MAX_DEVICE_SIGMA: f32 = 128.0;
/// `SkMaskBlurFilter` 的 σ 上限：窗口 ≤ 255，三级累加和不溢出 u32。
const MAX_FILTER_SIGMA: f64 = 135.0;
/// `hasNoBlur` 的阈值（Chromium 没有定义 `SK_USE_LARGER_NO_BLUR_THRESHOLD`）。
const NO_WINDOW_SIGMA: f64 = 1.0 / 3.0;
/// 8.8 定点的 0.5。
const HALF: u16 = 0x80;

/// 模糊结果：比输入四周各大 `border` 的 A8 蒙版。输入左上角在结果中的位置是 `border`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blurred {
    pub width: usize,
    pub height: usize,
    /// `[横向, 纵向]` 外扩（Skia 的 margin）。
    pub border: [usize; 2],
    pub pixels: Vec<u8>,
}

/// `computeXformedDeviceSigma` 与 `SkMaskBlurFilter` 构造时的截取：设备空间 σ（f32）→ 滤波器 σ（f64）。
fn filter_sigma(sigma: f32) -> f64 {
    let device = if sigma < MAX_DEVICE_SIGMA {
        sigma
    } else {
        MAX_DEVICE_SIGMA
    };
    // SkTPin(x, 0, 135) = max(0, min(x, 135))。
    let s = f64::from(device);
    let s = if MAX_FILTER_SIGMA < s {
        MAX_FILTER_SIGMA
    } else {
        s
    };
    if s < 0.0 {
        0.0
    } else {
        s
    }
}

/// `SkMaskBlurFilter::hasNoBlur`：σ 太小时 Skia 不模糊，改画未模糊的形状。
pub fn has_no_blur(sigma: f32) -> bool {
    !sigma.is_finite() || filter_sigma(sigma) < NO_WINDOW_SIGMA
}

/// 模糊在每侧外扩的像素数（Skia `blur()` 返回的 margin）；不模糊时为 0。
pub fn border(sigma: f32) -> usize {
    if has_no_blur(sigma) {
        return 0;
    }
    let s = filter_sigma(sigma);
    if s < 2.0 {
        gauss::factors(s).0
    } else {
        plan(s).border
    }
}

/// `PlanGauss`：窗口 `max(1, floor(σ·3·sqrt(2π)/4 + 0.5))`，按 f64 计算（与图像模糊的 f32 不同）。
fn plan(sigma: f64) -> Boxes {
    let root = libm::sqrt(2.0 * core::f64::consts::PI);
    let window = libm::floor(sigma * 3.0 * root / 4.0 + 0.5) as i32;
    // σ ≥ 2 时窗口至少为 4。
    Boxes::three(window.max(2) as usize, true)
}

/// `SkMaskBlurFilter::blur`：A8 蒙版的模糊。`sigma` 是设备空间 σ（`SkBlurMaskFilterImpl` 的
/// `fSigma` 经 CTM 换算后的值）。σ 太小（[`has_no_blur`]）时返回 `None`，调用方应画未模糊的形状。
pub fn blur(src: &[u8], width: usize, height: usize, sigma: f32) -> Option<Blurred> {
    if has_no_blur(sigma) || src.len() != width * height {
        return None;
    }
    let s = filter_sigma(sigma);
    Some(if s < 2.0 {
        small(src, width, height, s)
    } else {
        large(src, width, height, s)
    })
}

/// 8.8 定点乘 0.16 定点，截去低 16 位（`skvx::mulhi`）。
fn mulhi(s: u16, g: u16) -> u16 {
    ((u32::from(s) * u32::from(g)) >> 16) as u16
}

/// `small_blur`：先纵向（写入外扩后的列 `r..r+w`），再就地横向。每个输出的累加器以 0x80
/// 起步，逐项加上截断后的 `S·G`（u16 回绕），最后取高字节。
fn small(src: &[u8], width: usize, height: usize, sigma: f64) -> Blurred {
    let (r, g) = gauss::factors(sigma);
    let (dw, dh) = (width + 2 * r, height + 2 * r);
    let mut dst = vec![0u8; dw * dh];
    // blur_y_radius_N：acc[i] 是还差 i + 1 行就完成的输出，新的一行以 HALF 起步。
    let tap = |t: usize| g[r.abs_diff(t)];
    for x in 0..width {
        let mut acc = [HALF; 8];
        for y in 0..height {
            let s = u16::from(src[y * width + x]) << 8;
            let answer = acc[0].wrapping_add(mulhi(s, g[r]));
            for i in 0..2 * r - 1 {
                acc[i] = acc[i + 1].wrapping_add(mulhi(s, g[(r - 1).abs_diff(i)]));
            }
            acc[2 * r - 1] = mulhi(s, g[r]).wrapping_add(HALF);
            dst[y * dw + r + x] = (answer >> 8) as u8;
        }
        for (i, v) in acc.iter().take(2 * r).enumerate() {
            dst[(height + i) * dw + r + x] = (v >> 8) as u8;
        }
    }
    // blur_x_radius_N：D[j] = HALF + Σₜ mulhi(S[j - t], G[|r - t|])，t ∈ [0, 2r]。
    let mut row = vec![0u8; width];
    for y in 0..dh {
        row.copy_from_slice(&dst[y * dw + r..y * dw + r + width]);
        for j in 0..dw {
            let mut d = HALF;
            for t in 0..=2 * r {
                if let Some(k) = j.checked_sub(t).filter(|&k| k < width) {
                    d = d.wrapping_add(mulhi(u16::from(row[k]) << 8, tap(t)));
                }
            }
            dst[y * dw + j] = (d >> 8) as u8;
        }
    }
    Blurred {
        width: dw,
        height: dh,
        border: [r, r],
        pixels: dst,
    }
}

/// `PlanGauss` 两趟：先横向（结果转置存入临时区），再纵向。`Scan::blur` 从左往右推完源像素后
/// 改从右往左补齐剩余输出；三次盒式的合成核对称，两种方向得到同一个整数卷积，这里按卷积直接算。
fn large(src: &[u8], width: usize, height: usize, sigma: f64) -> Blurred {
    let boxes = plan(sigma);
    let b = boxes.border;
    let (dw, dh) = (width + 2 * b, height + 2 * b);
    let mut buffers = rings();
    let mut line = vec![0u8; dw.max(dh)];
    let mut out = vec![0u8; dw.max(dh)];
    // 横向：每行补足两侧 border 个透明像素后滑窗。
    let mut tmp = vec![0u8; dw * height];
    for y in 0..height {
        line[..dw].fill(0);
        line[b..b + width].copy_from_slice(&src[y * width..(y + 1) * width]);
        boxes.run(&line[..dw], &mut tmp[y * dw..(y + 1) * dw], &mut buffers);
    }
    // 纵向。
    let mut dst = vec![0u8; dw * dh];
    for x in 0..dw {
        line[..dh].fill(0);
        for y in 0..height {
            line[b + y] = tmp[y * dw + x];
        }
        boxes.run(&line[..dh], &mut out[..dh], &mut buffers);
        for (y, v) in out[..dh].iter().enumerate() {
            dst[y * dw + x] = *v;
        }
    }
    Blurred {
        width: dw,
        height: dh,
        border: [b, b],
        pixels: dst,
    }
}

/// `sk_float_round2int`：`floor((double)x + 0.5)` 再截到 i32。
fn round2int(x: f32) -> i32 {
    saturate2int(libm::floor(f64::from(x) + 0.5) as f32)
}

/// `SkBlurMask::BlurRect` 用的分段三次积分曲线（盒式三次卷积的阶跃响应，按 Skia 原式写成
/// 1 减积分）。运算顺序与 C++ 源码相同，不做乘加合并。
fn gaussian_integral(x: f32) -> f32 {
    if x > 1.5 {
        return 0.0;
    }
    if x < -1.5 {
        return 1.0;
    }
    let x2 = x * x;
    let x3 = x2 * x;
    if x > 0.5 {
        return 0.5625 - (x3 / 6.0 - 3.0 * x2 * 0.25 + 1.125 * x);
    }
    if x > -0.5 {
        return 0.5 - (0.75 * x - x3 / 3.0);
    }
    0.4375 + (-x3 / 6.0 - 3.0 * x2 * 0.25 - 1.125 * x)
}

/// `SkBlurMask::ComputeBlurProfile`：半平面模糊后的轮廓（已取反，下标 0 为 255）。
fn profile(size: usize, sigma: f32) -> Vec<u8> {
    let center = (size >> 1) as i32;
    let invr = 1.0 / (2.0 * sigma);
    let mut out = vec![0u8; size];
    if let Some(first) = out.first_mut() {
        *first = 255;
    }
    for (x, p) in out.iter_mut().enumerate().skip(1) {
        let scaled_x = ((center - x as i32) as f32 - 0.5) * invr;
        let gi = gaussian_integral(scaled_x);
        *p = 255 - (255.0 * gi) as u8;
    }
    out
}

/// `SkBlurMask::ComputeBlurredScanline`：长 `width` 的一维模糊扫描线。`profile_size` 与
/// `sw` 按 C++ 的 `unsigned int` 回绕运算。
fn scanline(profile: &[u8], width: u32, sigma: f32) -> Vec<u8> {
    let profile_size = profile.len() as u32;
    let sw = width.wrapping_sub(profile_size);
    // 2 倍坐标下轮廓中心：不超过轮廓长度的最大奇数。
    let center = (profile_size & !1) as i32 - 1;
    let w = sw.wrapping_sub(center as u32) as i32;
    (0..width)
        .map(|x| {
            if profile_size <= sw {
                // ProfileLookup：离原边缘的距离（2 倍坐标）折半后查表。
                let dx = ((x as i32) * 2 + 1 - width as i32).wrapping_abs() - w;
                let ox = (dx >> 1).max(0) as usize;
                profile[ox.min(profile.len() - 1)]
            } else {
                let span = sw as f32 / (2.0 * sigma);
                let gi_x = 1.5 - (x as f32 + 0.5) / (2.0 * sigma);
                (255.0 * (gaussian_integral(gi_x) - gaussian_integral(gi_x + span))) as u8
            }
        })
        .collect()
}

/// `SkMulDiv255Round`。
fn mul_div_255_round(a: u8, b: u8) -> u8 {
    let prod = u32::from(a) * u32::from(b) + 128;
    ((prod + (prod >> 8)) >> 8) as u8
}

/// `SkBlurMask::BlurRect`（kNormal）：矩形的解析模糊，蒙版值是横纵两条扫描线之积。
/// 蒙版覆盖设备像素 `[left, left + width) × [top, top + height)`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlurRect {
    pub left: i32,
    pub top: i32,
    pub width: usize,
    pub height: usize,
    horizontal: Vec<u8>,
    vertical: Vec<u8>,
}

impl BlurRect {
    /// `rect` 为设备空间 `[left, top, right, bottom]`（f32，与 SkRect 同精度）。
    /// σ 不产生轮廓（`ceil(6σ) ≤ 0`）时返回 `None`。
    pub fn new(sigma: f32, rect: [f32; 4]) -> Option<Self> {
        let sigma = if sigma < MAX_DEVICE_SIGMA {
            sigma
        } else {
            MAX_DEVICE_SIGMA
        };
        let profile_size = saturate2int(libm::ceilf(6.0 * sigma));
        if profile_size <= 0 {
            return None;
        }
        let pad = profile_size / 2;
        let [l, t, r, b] = rect;
        let bounds = [
            round2int(l - pad as f32),
            round2int(t - pad as f32),
            round2int(r + pad as f32),
            round2int(b + pad as f32),
        ];
        let width = bounds[2].checked_sub(bounds[0]).filter(|&v| v > 0)? as u32;
        let height = bounds[3].checked_sub(bounds[1]).filter(|&v| v > 0)? as u32;
        let profile = profile(profile_size as usize, sigma);
        Some(Self {
            left: bounds[0],
            top: bounds[1],
            width: width as usize,
            height: height as usize,
            horizontal: scanline(&profile, width, sigma),
            vertical: scanline(&profile, height, sigma),
        })
    }

    /// 设备像素 `(x, y)` 处的蒙版值，蒙版外为 0。
    pub fn at(&self, x: i64, y: i64) -> u8 {
        let (u, v) = (x - i64::from(self.left), y - i64::from(self.top));
        if u < 0 || v < 0 || u >= self.width as i64 || v >= self.height as i64 {
            return 0;
        }
        mul_div_255_round(self.horizontal[u as usize], self.vertical[v as usize])
    }
}

/// `filterRectsToNine`（单个矩形、kNormal）能否走 [`BlurRect`] 九宫格。不能时 Skia 回到
/// `filterPath` 的通用路径：把抗锯齿矩形画进 A8 蒙版再 [`blur`]。
pub fn rect_is_analytic(sigma: f32, rect: [f32; 4]) -> bool {
    let [l, t, r, b] = rect;
    let limit = 32767.0;
    // rect_exceeds：坐标或尺寸超过 32767 的走旧路径。
    if l < -limit || t < -limit || r > limit || b > limit || r - l > limit || b - t > limit {
        return false;
    }
    let Some(blurred) = BlurRect::new(sigma, rect) else {
        return false;
    };
    // srcM.fBounds = rect.roundOut()。
    let src = [
        saturate2int(libm::floorf(l)),
        saturate2int(libm::floorf(t)),
        saturate2int(libm::ceilf(r)),
        saturate2int(libm::ceilf(b)),
    ];
    let (src_w, src_h) = (src[2] - src[0], src[3] - src[1]);
    // 九宫格最小矩形：两侧各一个可能的小数边缘像素，加一个可拉伸的中间行列。
    let small_w = blurred.width as i32 - src_w + 2 + 1;
    let small_h = blurred.height as i32 - src_h + 2 + 1;
    let (dx, dy) = (src_w - small_w, src_h - small_h);
    if dx < 0 || dy < 0 {
        return false;
    }
    // smallR 的宽高须至少为 2。
    (r - dx as f32) - l >= 2.0 && (b - dy as f32) - t >= 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(n: usize, inset: usize) -> Vec<u8> {
        let mut m = vec![0u8; n * n];
        for y in inset..n - inset {
            for x in inset..n - inset {
                m[y * n + x] = 255;
            }
        }
        m
    }

    #[test]
    fn thresholds_follow_sk_mask_blur_filter() {
        assert!(has_no_blur(0.3));
        assert!(!has_no_blur(0.34));
        assert_eq!(border(1.0), gauss::factors(1.0).0);
        // σ = 2 起是 PlanGauss：窗口 floor(2·1.88 + 0.5) = 4，border = 3·2 - 1。
        assert_eq!(border(2.0), 5);
        // 设备 σ 截到 128。
        assert_eq!(border(500.0), border(128.0));
    }

    #[test]
    fn blur_grows_by_border_and_keeps_interior() {
        for sigma in [0.5f32, 1.0, 1.9, 2.0, 4.5] {
            let n = 40;
            let out = blur(&square(n, 4), n, n, sigma).unwrap();
            let b = out.border[0];
            assert_eq!(out.width, n + 2 * b);
            let center = (out.height / 2) * out.width + out.width / 2;
            assert_eq!(out.pixels[center], 255, "σ={sigma}");
            assert_eq!(out.pixels[0], 0, "σ={sigma}");
            // 关于中心对称。
            let row: Vec<u8> = out.pixels[center - out.width / 2..][..out.width].to_vec();
            assert!(row.iter().eq(row.iter().rev()), "σ={sigma}：{row:?}");
        }
    }

    #[test]
    fn blur_rect_is_symmetric_and_opaque_inside() {
        let blurred = BlurRect::new(3.0, [10.0, 10.0, 60.0, 40.0]).unwrap();
        assert_eq!(blurred.left, 1);
        assert_eq!(blurred.width, 68);
        assert_eq!(blurred.at(35, 25), 255);
        assert_eq!(blurred.at(-5, 25), 0);
        for x in 0..blurred.width as i64 {
            let l = blurred.at(blurred.left as i64 + x, 25);
            let r = blurred.at(blurred.left as i64 + blurred.width as i64 - 1 - x, 25);
            assert_eq!(l, r);
        }
    }

    #[test]
    fn small_rects_fall_back_to_the_mask_path() {
        assert!(rect_is_analytic(2.0, [0.0, 0.0, 100.0, 100.0]));
        assert!(!rect_is_analytic(10.0, [0.0, 0.0, 20.0, 20.0]));
    }
}
