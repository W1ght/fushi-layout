//! `push_shadow` 图层出栈时的投影合成，两个绘制端共用。
//!
//! Blink 为带 `text-shadow` 的文字开一个带滤镜的图层：单个投影是
//! `DropShadowPaintFilter`，多个投影是倒序排列的仅投影滤镜加前景组成的 `MergePaintFilter`
//! （text_painter_base.cc `MakeTextShadowFilter`）。Skia 把投影展开成
//! 模糊 → SrcIn 着色 → 平移 → 与原图合并（SkDropShadowImageFilter `make_drop_shadow_graph`）。
//! 这里按同一顺序处理。模糊核在 `fl_blur::image`：SkBlurEngine `Raster8888BlurAlgorithm`
//! 的整数滑窗（Chromium 定义了 `SK_AVOID_SLOW_RASTER_PIPELINE_BLURS`，任何 σ 都是三次盒式，
//! 窗口过大时改用两次盒式）。投影只用到模糊后的 alpha，8888 各通道的滑窗互不影响，
//! 所以单独模糊 alpha 平面与模糊整个图层后取 alpha 逐位相同。
use super::DropShadow;

/// Blink `BlurRadiusToStdDev`：标准差恰为 CSS 模糊半径的一半
/// （CSS Backgrounds 3 §7.2）。与 Blink 一样以 f32 计算。
pub fn blur_radius_to_std_dev(radius: f32) -> f32 {
    radius * 0.5
}

/// 交错存放的多通道平面（预乘 RGBA8 为 4 通道，蒙版为 1 通道）的两轴模糊，
/// 供 `push_effect` 的 `blur()`、`backdrop-filter` 与文字投影共用同一个核（`fl_blur::image`）。
/// σ 为设备像素，按 Skia 的 SkScalar 截成 f32；区域外按透明（0）处理，输出与输入逐格对齐。
pub fn blur_planes(
    pixels: &mut [u8],
    width: usize,
    height: usize,
    channels: usize,
    sigma: [f64; 2],
) {
    fl_blur::image::blur(pixels, width, height, channels, sigma.map(|s| s as f32));
}

/// 模糊核单侧影响的像素数（Skia 的 border）。σ 不产生模糊时为 0。
/// 背景滤镜按它决定镜像延拓的宽度。
pub fn blur_border(sigma: f64) -> usize {
    fl_blur::image::border(sigma as f32)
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
    /// 设备像素中的标准差（SkScalar）。
    sigma: f32,
    /// 平移的整数部分与小数部分。小数部分按双线性重采样，与 Skia 图像滤镜
    /// 对非整数平移的默认线性采样一致。
    shift: [i64; 2],
    frac: [f32; 2],
    /// 设备像素中的原始平移（σ > 135 的缩放路径把它并进放大变换）。
    offset: [f32; 2],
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
            sigma,
            shift: whole.map(|v| v as i64),
            frac: [offset[0] - whole[0], offset[1] - whole[1]],
            offset,
            color: [premul(r), premul(g), premul(b), a],
        })
    }

    fn border(&self) -> i64 {
        fl_blur::image::border(self.sigma) as i64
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
        if fl_blur::rescale::needs_rescale([plan.sigma; 2]) {
            rescaled_shadow(layer, width, ink, plan, [x0, y0, x1, y1], &mut out);
            continue;
        }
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
        fl_blur::image::blur(&mut alpha, sw, sh, 1, [plan.sigma; 2]);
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

/// σ > 135：Skia 先缩小图层、在低分辨率上模糊，SrcIn 着色与平移都推迟到放大绘制时
/// （`FilterResult` 的颜色滤镜与变换），所以按「双线性放大采样 → SrcIn → 覆盖率」的流水线顺序合成。
/// 输入图层边界取墨迹盒（Blink 文字投影图层的内容范围），输出区是合成区域。
fn rescaled_shadow(
    layer: &[u8],
    width: usize,
    ink: [i64; 4],
    plan: &Plan,
    region: [i64; 4],
    out: &mut [u8],
) {
    use fl_blur::rescale::{apply_coverage, IRect, Layer};
    let [ix0, iy0, ix1, iy1] = ink;
    let (iw, ih) = ((ix1 - ix0) as usize, (iy1 - iy0) as usize);
    let mut alpha = vec![0u8; iw * ih];
    for (row, dst) in alpha.chunks_exact_mut(iw).enumerate() {
        let y = iy0 as usize + row;
        for (col, a) in dst.iter_mut().enumerate() {
            *a = layer[(y * width + ix0 as usize + col) * 4 + 3];
        }
    }
    let src = Layer {
        pixels: &alpha,
        bounds: IRect::new(ix0 as i32, iy0 as i32, ix1 as i32, iy1 as i32),
        channels: 1,
    };
    let [x0, y0, x1, y1] = region.map(|v| v as i32);
    let output = IRect::new(x0, y0, x1, y1);
    let Some(res) = fl_blur::rescale::blur(&src, [plan.sigma; 2], plan.offset, output) else {
        return;
    };
    for (i, (&a, &cov)) in res.samples.iter().zip(&res.coverage).enumerate() {
        if cov == 0 || a == 0 {
            continue;
        }
        // lowp srcin：div255_accurate(颜色 · 采样 alpha)，再乘覆盖率。
        let px = plan.color.map(|c| {
            let v = u32::from(c) * u32::from(a) + 128;
            let tinted = ((v + (v >> 8)) >> 8) as u8;
            apply_coverage(tinted, cov)
        });
        if px[3] != 0 {
            over(&mut out[i * 4..i * 4 + 4], &px);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn huge_blur_goes_through_the_rescale_path() {
        // σ = 150 设备像素（blur 300px）：超过 135，按 Skia 先缩小再模糊再放大。
        let (w, h) = (900, 40);
        let mut layer = vec![0u8; w * h * 4];
        for y in 0..40 {
            for x in 300..600 {
                layer[(y * w + x) * 4..][..4].copy_from_slice(&[0, 0, 0, 255]);
            }
        }
        let out = compose(
            &layer,
            w,
            h,
            1.,
            &[DropShadow {
                offset: [0.5, 0.],
                blur: 300.,
                color: [0, 0, 255, 255],
            }],
        )
        .unwrap();
        // 输出区横向覆盖墨迹盒外 ceil(3σ) = 450 的范围（截到画布）。
        assert_eq!((out.x, out.width), (0, 900));
        // 墨迹左侧 100 像素处是淡蓝色投影（只有蓝与 alpha）。
        let i = (20 * out.width + 200) * 4;
        let p = &out.pixels[i..i + 4];
        assert!(p[0] == 0 && p[1] == 0 && p[3] > 0 && p[2] == p[3], "{p:?}");
    }
}
