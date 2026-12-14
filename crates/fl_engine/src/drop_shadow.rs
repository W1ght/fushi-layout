//! `push_shadow` 图层出栈时的投影合成，两个绘制端共用。
//!
//! Blink 为带 `text-shadow` 的文字开一个带滤镜的图层：单个投影是
//! `DropShadowPaintFilter`，多个投影是倒序排列的仅投影滤镜加前景组成的 `MergePaintFilter`
//! （text_painter_base.cc `MakeTextShadowFilter`）。Skia 把投影展开成
//! 模糊 → SrcIn 着色 → 平移 → 与原图合并（SkDropShadowImageFilter `make_drop_shadow_graph`）。
//! 这里按同一顺序处理。模糊核移植 SkBlurEngine 的 CPU 实现：GaussPass 把三次盒式滤波
//! 合成为一趟整数滑窗，窗口过大时改用两次盒式的 TentPass。只用整数与 IEEE 754
//! 正确舍入的基本运算，不依赖平台 SIMD，全平台逐字节一致。
use super::DropShadow;

/// √(2π)。盒式窗口换算只需要这个常数，不经平台超越函数。
const SQRT_2PI: f64 = 2.506_628_274_631_000_5;

/// GaussPass 的窗口上限：三级累加和的峰值约为 window³·255，必须放得进 u32。
const GAUSS_WINDOW_LIMIT: usize = 255;
/// TentPass 的窗口上限，超出时按上限截断。
const TENT_WINDOW_LIMIT: usize = 4104;

/// Blink `BlurRadiusToStdDev`：标准差恰为 CSS 模糊半径的一半
/// （CSS Backgrounds 3 §7.2）。与 Blink 一样以 f32 计算。
pub fn blur_radius_to_std_dev(radius: f32) -> f32 {
    radius * 0.5
}

/// SkBlurEngine::BoxBlurWindow：与给定标准差等效的三次盒式窗口宽度，至少为 1。
pub fn box_blur_window(sigma: f64) -> usize {
    let window = libm::floor(sigma * 3. * SQRT_2PI / 4. + 0.5);
    if window >= 1. {
        // 截到 TentPass 能换算的范围，避免超大 σ 分配巨幅缓冲。
        (window as usize).min(TENT_WINDOW_LIMIT * 2 / 3)
    } else {
        1
    }
}

/// 一维模糊的级联盒式滑窗。`sizes` 是各级尾部环形缓冲的长度，盒宽为长度加一。
struct Pass {
    sizes: Vec<usize>,
    border: usize,
    factor: u64,
    half: u64,
}

impl Pass {
    fn new(sigma: f64) -> Option<Self> {
        if !sigma.is_finite() || sigma <= 0. {
            return None;
        }
        let window = box_blur_window(sigma);
        if window <= 1 {
            // 窗口为 1 的滤波是恒等变换。
            return None;
        }
        if window < GAUSS_WINDOW_LIMIT {
            // 偶数窗口时前两级向两侧交错，第三级加宽一格，使合成核对称、中心不漂移。
            let odd = window % 2 == 1;
            let third = if odd { window - 1 } else { window };
            let border = if odd {
                3 * ((window - 1) / 2)
            } else {
                3 * (window / 2) - 1
            };
            let w = window as u64;
            let divisor = if odd { w * w * w } else { w * w * w + w * w };
            return Some(Self::with(
                vec![window - 1, window - 1, third],
                border,
                divisor,
            ));
        }
        // 高斯窗口的有效覆盖约为 3 倍窗口，两次盒式约为 2 倍，故取 3/2。
        let tent = (3 * window / 2).min(TENT_WINDOW_LIMIT - 1);
        let w = tent as u64;
        Some(Self::with(vec![tent - 1, tent - 1], tent - 1, w * w))
    }

    /// 除法换成 32 位定点倒数乘法（skvx::ScaledDividerU32），累加和预置半个除数作舍入。
    fn with(sizes: Vec<usize>, border: usize, divisor: u64) -> Self {
        let factor = libm::round(4_294_967_296. / divisor as f64) as u64;
        Self {
            sizes,
            border,
            factor,
            half: (divisor + 1) >> 1,
        }
    }

    /// 输出与输入逐格对齐：第 i 格的结果取自读入第 i + border 格之后的累加和。
    /// 越过末尾的前沿按透明（0）补齐。
    fn line(&self, src: &[u8], dst: &mut [u8], buffers: &mut [Vec<u64>]) {
        let n = src.len();
        let levels = self.sizes.len();
        let mut sums = [0u64; 3];
        sums[levels - 1] = self.half;
        let mut cursors = [0usize; 3];
        for (buffer, &size) in buffers.iter_mut().zip(&self.sizes) {
            buffer.clear();
            buffer.resize(size, 0);
        }
        for j in 0..n + self.border {
            let lead = src.get(j).map_or(0, |&v| u64::from(v));
            sums[0] += lead;
            for s in 1..levels {
                sums[s] += sums[s - 1];
            }
            if j >= self.border {
                dst[j - self.border] = ((sums[levels - 1] * self.factor) >> 32).min(255) as u8;
            }
            // 先在本轮减去下一轮要离开窗口的尾部。高一级的尾部是低一级尚未扣减的和。
            for s in (0..levels).rev() {
                let input = if s == 0 { lead } else { sums[s - 1] };
                let buffer = &mut buffers[s];
                let cursor = &mut cursors[s];
                sums[s] -= buffer[*cursor];
                buffer[*cursor] = input;
                *cursor += 1;
                if *cursor == buffer.len() {
                    *cursor = 0;
                }
            }
        }
    }

    /// 对单通道平面先横向后纵向各做一次，中间结果量化为 8 位，与 8888 图层一致。
    fn blur(&self, plane: &mut [u8], width: usize, height: usize) {
        let mut buffers = vec![Vec::new(); self.sizes.len()];
        let mut line = vec![0u8; width.max(height)];
        for row in plane.chunks_exact_mut(width) {
            line[..width].copy_from_slice(row);
            self.line(&line[..width], row, &mut buffers);
        }
        let mut column = vec![0u8; height];
        for x in 0..width {
            for (y, v) in line[..height].iter_mut().enumerate() {
                *v = plane[y * width + x];
            }
            self.line(&line[..height], &mut column, &mut buffers);
            for (y, v) in column.iter().enumerate() {
                plane[y * width + x] = *v;
            }
        }
    }
}

/// 交错存放的多通道平面（预乘 RGBA8 为 4 通道，蒙版为 1 通道）的两轴模糊，
/// 供 `push_effect` 的 `blur()`、`backdrop-filter` 与盒阴影共用本文件的同一个核。
/// Skia 8888 的 GaussPass 用四路向量同时处理四个通道，各路互不影响，
/// 这里逐通道运行同一滑窗，结果相同。先横向后纵向，每一轴单独取窗口
/// （SVG `stdDeviation` 与背景滤镜两轴可以不同），中间结果量化为 8 位。
/// σ 为设备像素；区域外按透明（0）处理，输出与输入逐格对齐。
pub fn blur_planes(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    channels: usize,
    sigma: [f64; 2],
) {
    if width == 0 || height == 0 || channels == 0 || pixels.len() != width * height * channels {
        return;
    }
    let [horizontal, vertical] = sigma.map(Pass::new);
    let mut src = vec![0u8; width.max(height)];
    let mut dst = vec![0u8; width.max(height)];
    if let Some(pass) = &horizontal {
        let mut buffers = vec![Vec::new(); pass.sizes.len()];
        for row in pixels.chunks_exact_mut(width * channels) {
            for c in 0..channels {
                for (x, v) in src[..width].iter_mut().enumerate() {
                    *v = row[x * channels + c];
                }
                pass.line(&src[..width], &mut dst[..width], &mut buffers);
                for (x, v) in dst[..width].iter().enumerate() {
                    row[x * channels + c] = *v;
                }
            }
        }
    }
    if let Some(pass) = &vertical {
        let mut buffers = vec![Vec::new(); pass.sizes.len()];
        let stride = width * channels;
        for x in 0..width {
            for c in 0..channels {
                for (y, v) in src[..height].iter_mut().enumerate() {
                    *v = pixels[y * stride + x * channels + c];
                }
                pass.line(&src[..height], &mut dst[..height], &mut buffers);
                for (y, v) in dst[..height].iter().enumerate() {
                    pixels[y * stride + x * channels + c] = *v;
                }
            }
        }
    }
}

/// 模糊核单侧影响的像素数（Skia 的 border）。σ 不产生模糊时为 0。
/// 背景滤镜按它决定镜像延拓的宽度。
pub fn blur_border(sigma: f64) -> usize {
    Pass::new(sigma).map_or(0, |p| p.border)
}

/// 合成结果：画布上的整数像素区域及其预乘 RGBA8。
pub struct Composite {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u8>,
}

/// 单个投影在设备像素中的参数。
struct Plan {
    pass: Option<Pass>,
    /// 平移的整数部分与小数部分。小数部分按双线性重采样，与 Skia 图像滤镜
    /// 对非整数平移的默认线性采样一致。
    shift: [i64; 2],
    frac: [f32; 2],
    /// 预乘的投影色。
    color: [u8; 4],
}

impl Plan {
    fn new(shadow: &DropShadow, dpr: f64) -> Option<Self> {
        let [r, g, b, a] = shadow.color;
        if a == 0 {
            return None;
        }
        let scale = dpr as f32;
        let sigma = blur_radius_to_std_dev(shadow.blur.max(0.) as f32) * scale;
        let offset = shadow.offset.map(|v| v as f32 * scale);
        if !offset.iter().all(|v| v.is_finite() && v.abs() < 1.0e6) {
            return None;
        }
        let whole = offset.map(libm::floorf);
        let premul = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
        Some(Self {
            pass: Pass::new(f64::from(sigma)),
            shift: whole.map(|v| v as i64),
            frac: [offset[0] - whole[0], offset[1] - whole[1]],
            color: [premul(r), premul(g), premul(b), a],
        })
    }

    fn border(&self) -> i64 {
        self.pass.as_ref().map_or(0, |p| p.border as i64)
    }
}

/// 预乘 RGBA8 的 source-over，按 255 精确取整。
fn over(dst: &mut [u8], src: &[u8]) {
    let inverse = 255 - u32::from(src[3]);
    if inverse == 255 {
        return;
    }
    for c in 0..4 {
        dst[c] = (u32::from(src[c]) + (u32::from(dst[c]) * inverse + 127) / 255).min(255) as u8;
    }
}

/// 图层中透明度非零像素的包围盒 `[x0, y0, x1, y1)`。
fn ink_bounds(layer: &[u8], width: usize, height: usize) -> Option<[i64; 4]> {
    let mut bounds: Option<[i64; 4]> = None;
    for y in 0..height {
        let row = &layer[y * width * 4..(y + 1) * width * 4];
        let Some(first) = row.chunks_exact(4).position(|p| p[3] != 0) else {
            continue;
        };
        let last = row
            .chunks_exact(4)
            .rposition(|p| p[3] != 0)
            .unwrap_or(first);
        let [x0, y0, x1, _] = bounds.unwrap_or([first as i64, y as i64, last as i64 + 1, 0]);
        bounds = Some([
            x0.min(first as i64),
            y0,
            x1.max(last as i64 + 1),
            y as i64 + 1,
        ]);
    }
    bounds
}

/// 按投影列表合成图层。`layer` 是整幅画布大小的预乘 RGBA8。
/// 第一个投影在最上，所以从列表末尾开始画，最后覆盖图层本身。
/// 图层全透明时返回 `None`。
pub fn compose(
    layer: &[u8],
    width: usize,
    height: usize,
    dpr: f64,
    shadows: &[DropShadow],
) -> Option<Composite> {
    if layer.len() != width * height * 4 {
        return None;
    }
    let ink = ink_bounds(layer, width, height)?;
    let plans: Vec<Plan> = shadows.iter().filter_map(|s| Plan::new(s, dpr)).collect();
    // 输出区域是墨迹与各投影可达范围的并集，截到画布。区域外的模糊结果必为 0。
    let mut region = ink;
    for plan in &plans {
        let border = plan.border();
        let [sx, sy] = plan.shift;
        let [fx, fy] = plan.frac.map(|f| i64::from(f > 0.));
        region = [
            region[0].min(ink[0] - border + sx),
            region[1].min(ink[1] - border + sy),
            region[2].max(ink[2] + border + sx + fx),
            region[3].max(ink[3] + border + sy + fy),
        ];
    }
    let [x0, y0, x1, y1] = [
        region[0].max(0),
        region[1].max(0),
        region[2].min(width as i64),
        region[3].min(height as i64),
    ];
    let (out_w, out_h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let mut out = vec![0u8; out_w * out_h * 4];
    for plan in plans.iter().rev() {
        // 采样区：墨迹盒四周各留出模糊核的半宽，画布外按透明处理。
        let border = plan.border();
        let [sx0, sy0] = [ink[0] - border, ink[1] - border];
        let (sw, sh) = (
            (ink[2] - ink[0] + 2 * border) as usize,
            (ink[3] - ink[1] + 2 * border) as usize,
        );
        let mut alpha = vec![0u8; sw * sh];
        for (row, dst) in alpha.chunks_exact_mut(sw).enumerate() {
            let y = sy0 + row as i64;
            if y < 0 || y >= height as i64 {
                continue;
            }
            for (col, a) in dst.iter_mut().enumerate() {
                let x = sx0 + col as i64;
                if x >= 0 && x < width as i64 {
                    *a = layer[(y as usize * width + x as usize) * 4 + 3];
                }
            }
        }
        if let Some(pass) = &plan.pass {
            pass.blur(&mut alpha, sw, sh);
        }
        // SrcIn 着色：投影色的预乘分量乘以模糊后的覆盖率。
        let tinted: Vec<[u8; 4]> = alpha
            .iter()
            .map(|&a| {
                plan.color
                    .map(|c| ((u32::from(c) * u32::from(a) + 127) / 255) as u8)
            })
            .collect();
        let sample = |u: i64, v: i64| -> [f32; 4] {
            if u < 0 || v < 0 || u >= sw as i64 || v >= sh as i64 {
                [0.; 4]
            } else {
                tinted[v as usize * sw + u as usize].map(f32::from)
            }
        };
        let [fx, fy] = plan.frac;
        let weights = [
            (0, 0, (1. - fx) * (1. - fy)),
            (1, 0, fx * (1. - fy)),
            (0, 1, (1. - fx) * fy),
            (1, 1, fx * fy),
        ];
        for oy in 0..out_h {
            for ox in 0..out_w {
                // 输出像素 (x, y) 取平移前的 (x - shift - frac)，双线性落在 u 与 u - 1 之间。
                let u = x0 + ox as i64 - plan.shift[0] - sx0;
                let v = y0 + oy as i64 - plan.shift[1] - sy0;
                let mut acc = [0f32; 4];
                for &(du, dv, w) in &weights {
                    if w == 0. {
                        continue;
                    }
                    for (sum, channel) in acc.iter_mut().zip(sample(u - du, v - dv)) {
                        *sum += w * channel;
                    }
                }
                let px = acc.map(|v| (v + 0.5).clamp(0., 255.) as u8);
                if px[3] != 0 {
                    let i = (oy * out_w + ox) * 4;
                    over(&mut out[i..i + 4], &px);
                }
            }
        }
    }
    // 前景最后覆盖。
    for oy in 0..out_h {
        let y = y0 as usize + oy;
        for ox in 0..out_w {
            let x = x0 as usize + ox;
            let s = &layer[(y * width + x) * 4..(y * width + x) * 4 + 4];
            if s[3] != 0 {
                let i = (oy * out_w + ox) * 4;
                over(&mut out[i..i + 4], s);
            }
        }
    }
    Some(Composite {
        x: x0 as usize,
        y: y0 as usize,
        width: out_w,
        height: out_h,
        pixels: out,
    })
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
    }

    #[test]
    fn gauss_pass_preserves_mass_and_symmetry() {
        for sigma in [1., 1.5, 2., 3.3, 7.] {
            let pass = Pass::new(sigma).unwrap();
            let n = 2 * pass.border + 1;
            let mut src = vec![0u8; n];
            src[pass.border] = 255;
            let mut dst = vec![0u8; n];
            pass.line(&src, &mut dst, &mut vec![Vec::new(); pass.sizes.len()]);
            assert!(
                dst.iter().eq(dst.iter().rev()),
                "σ={sigma} 的核不对称：{dst:?}"
            );
            // 满幅输入在核完全落入时保持 255。
            let wide = vec![255u8; 4 * n];
            let mut out = vec![0u8; 4 * n];
            pass.line(&wide, &mut out, &mut vec![Vec::new(); pass.sizes.len()]);
            assert_eq!(out[2 * n], 255);
        }
    }

    #[test]
    fn first_shadow_is_painted_on_top() {
        let (w, h) = (6, 1);
        let mut layer = vec![0u8; w * h * 4];
        layer[..4].copy_from_slice(&[0, 0, 0, 255]);
        let shadow = |dx: f64, color: [u8; 4]| DropShadow {
            offset: [dx, 0.],
            blur: 0.,
            color,
        };
        let out = compose(
            &layer,
            w,
            h,
            1.,
            &[shadow(1., [255, 0, 0, 255]), shadow(1., [0, 0, 255, 255])],
        )
        .unwrap();
        assert_eq!((out.x, out.width), (0, 2));
        assert_eq!(&out.pixels[4..8], &[255, 0, 0, 255]);
        assert_eq!(&out.pixels[..4], &[0, 0, 0, 255]);
    }

    #[test]
    fn fractional_offset_splits_coverage_between_neighbours() {
        let (w, h) = (4, 1);
        let mut layer = vec![0u8; w * h * 4];
        layer[..4].copy_from_slice(&[0, 0, 0, 255]);
        let out = compose(
            &layer,
            w,
            h,
            1.5,
            &[DropShadow {
                offset: [1., 0.],
                blur: 0.,
                color: [0, 0, 0, 255],
            }],
        )
        .unwrap();
        // 1.5 设备像素：第 1、2 格各得一半覆盖。
        assert_eq!(out.pixels[7], 128);
        assert_eq!(out.pixels[11], 128);
    }
}
