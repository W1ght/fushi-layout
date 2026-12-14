//! 图片缩放采样。两个绘制端共用同一份决策：先按 Blink 与 cc 的规则把
//! `image-rendering` 换算成实际采样方式和 mip 层，再由各端执行。
//!
//! - Blink `ComputedStyle::GetInterpolationQuality`：`pixelated` 为 None，
//!   `-webkit-optimize-contrast` 为 Low，其余为桌面默认的 High。
//! - cc `SoftwareImageDecodeCache` 的 `CacheKey::FromDrawImage`：High 缩小时降为 Medium，
//!   Medium 在两个方向都放大或 mip 层为 0 时降为 Low；Medium 先把整幅图解码到
//!   `MipMapUtil::GetLevelForSize` 选中的 mip 层，再以 Low（双线性）绘制。
//! - `PaintFlags::FilterQualityToSkSamplingOptions`：High 为 Catmull-Rom 三次插值，
//!   Low 为双线性，None 为最近邻。
//!
//! mip 层按 Skia `SkMipmap` 的 8888 下采样器逐位生成（整数 1-1 / 1-2-1 权重，截断右移），
//! Skia 端直接把这一层交给 Skia 绘制。可移植端的 [`draw`] 是确定性的纯整数 / IEEE 基本运算
//! 实现，不调用平台超越函数，跨平台逐字节一致；它不保证与 Skia 光栅管线逐位相同。
//!
//! 参考：
//! https://chromium.googlesource.com/chromium/src/+/main/cc/tiles/software_image_decode_cache_utils.cc
//! https://chromium.googlesource.com/chromium/src/+/main/cc/paint/paint_flags.cc
//! https://github.com/google/skia/blob/main/src/core/SkMipmap.cpp

use crate::fragments::Rect;
use crate::frame::Interpolation;
use std::borrow::Cow;
use tiny_skia::Pixmap;

/// 实际采样滤镜。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    Nearest,
    Linear,
    /// Skia `SkCubicResampler::CatmullRom()`，B = 0、C = 1/2。
    CatmullRom,
}

/// 一次绘制的采样计划：先取第 `mip_level` 层（0 为原图），再用 `filter` 采样。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    pub filter: Filter,
    pub mip_level: u32,
}

/// `src` 是源矩形在图片自然坐标中的尺寸，`dst` 是目标在设备像素中的尺寸。
pub fn plan(quality: Interpolation, src: [f64; 2], dst: [f64; 2]) -> Plan {
    let original = |filter| Plan {
        filter,
        mip_level: 0,
    };
    let valid = src.iter().chain(&dst).all(|v| v.is_finite() && *v > 0.);
    if !valid || quality == Interpolation::None {
        return original(Filter::Nearest);
    }
    // 自然尺寸绘制时没有缩放，Skia 对整数平移本来也退化为最近邻。
    if src == dst {
        return original(Filter::Nearest);
    }
    let scale = [dst[0] / src[0], dst[1] / src[1]];
    match quality {
        Interpolation::Low => original(Filter::Linear),
        Interpolation::None => original(Filter::Nearest),
        Interpolation::Default => {
            if scale[0] >= 1. && scale[1] >= 1. {
                // 两个方向都放大时保留 High。
                return original(Filter::CatmullRom);
            }
            // High 缩小降为 Medium，Medium 按 mip 层解码后以 Low 绘制。
            let src_px = src.map(|v| v.ceil().max(1.) as u32);
            let target = [
                (src[0] * scale[0]).ceil().max(1.) as u32,
                (src[1] * scale[1]).ceil().max(1.) as u32,
            ];
            Plan {
                filter: Filter::Linear,
                mip_level: level_for_size(src_px, target),
            }
        }
    }
}

/// cc `MipMapUtil::GetLevelForSize`：总是取不小于目标的最低分辨率层，只缩小不放大。
pub fn level_for_size(src: [u32; 2], target: [u32; 2]) -> u32 {
    let [src_w, src_h] = src;
    let [target_w, target_h] = target;
    let (mut next_w, mut next_h) = (src_w, src_h);
    let mut level = 0;
    loop {
        let (mip_w, mip_h) = (next_w, next_h);
        if level >= 31 {
            return level;
        }
        next_w = (src_w >> (level + 1)).max(1);
        next_h = (src_h >> (level + 1)).max(1);
        if next_h < target_h || next_w < target_w {
            return level;
        }
        if mip_w == 1 && mip_h == 1 {
            return level;
        }
        level += 1;
    }
}

/// cc `MipMapUtil::GetSizeForLevel`。
pub fn size_for_level(src: [u32; 2], level: u32) -> [u32; 2] {
    src.map(|v| v.checked_shr(level).unwrap_or(0).max(1))
}

/// Skia `SkMipmap` 的 8888 下采样：各轴源尺寸为 1 时单抽头，偶数时 (1, 1)，
/// 大于 1 的奇数时 (1, 2, 1)；按通道整数求和后截断右移。输入输出均为预乘 RGBA。
pub fn mip_level(image: &Pixmap, level: u32) -> Option<Pixmap> {
    let mut current = image.clone();
    for _ in 0..level {
        let (sw, sh) = (current.width(), current.height());
        if sw == 1 && sh == 1 {
            break;
        }
        let (dw, dh) = ((sw >> 1).max(1), (sh >> 1).max(1));
        let taps = |n: u32| -> &'static [u32] {
            if n == 1 {
                &[1]
            } else if n % 2 == 0 {
                &[1, 1]
            } else {
                &[1, 2, 1]
            }
        };
        let (tx, ty) = (taps(sw), taps(sh));
        let shift = (tx.iter().sum::<u32>() * ty.iter().sum::<u32>()).trailing_zeros();
        let mut next = Pixmap::new(dw, dh)?;
        let src = current.data();
        let stride = sw as usize * 4;
        let out = next.data_mut();
        for y in 0..dh as usize {
            for x in 0..dw as usize {
                let mut sum = [0u32; 4];
                for (j, wy) in ty.iter().enumerate() {
                    let row = (2 * y + j).min(sh as usize - 1);
                    for (i, wx) in tx.iter().enumerate() {
                        let col = (2 * x + i).min(sw as usize - 1);
                        let p = &src[row * stride + col * 4..row * stride + col * 4 + 4];
                        for c in 0..4 {
                            sum[c] += u32::from(p[c]) * wx * wy;
                        }
                    }
                }
                let o = (y * dw as usize + x) * 4;
                for c in 0..4 {
                    out[o + c] = (sum[c] >> shift) as u8;
                }
            }
        }
        current = next;
    }
    Some(current)
}

/// 截取整数像素子图。越界部分按图片边界裁掉。
pub fn crop(image: &Pixmap, [x, y, w, h]: [u32; 4]) -> Option<Pixmap> {
    let x1 = x.checked_add(w)?.min(image.width());
    let y1 = y.checked_add(h)?.min(image.height());
    if x >= x1 || y >= y1 {
        return None;
    }
    let (cw, ch) = (x1 - x, y1 - y);
    let mut out = Pixmap::new(cw, ch)?;
    let stride = image.width() as usize * 4;
    let bytes = cw as usize * 4;
    for (row, dst) in out.data_mut().chunks_exact_mut(bytes).enumerate() {
        let start = (y as usize + row) * stride + x as usize * 4;
        dst.copy_from_slice(&image.data()[start..start + bytes]);
    }
    Some(out)
}

/// 源矩形取整到像素：子图必须是整数像素块，平铺时才会在子图内回绕。
pub fn pixel_source(source: [f64; 4], size: [u32; 2]) -> Option<[u32; 4]> {
    if source.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let x0 = source[0].round().clamp(0., f64::from(size[0]));
    let y0 = source[1].round().clamp(0., f64::from(size[1]));
    let x1 = (source[0] + source[2]).round().clamp(0., f64::from(size[0]));
    let y1 = (source[1] + source[3]).round().clamp(0., f64::from(size[1]));
    (x1 > x0 && y1 > y0).then(|| [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

/// 平铺参数（设备像素）。`tile` 为一个图块的左上与尺寸，图块步长为尺寸加 `gap`。
#[derive(Debug, Clone, Copy)]
pub struct Tiling {
    pub tile: [f64; 4],
    pub gap: [f64; 2],
}

/// 可移植端的确定性绘制。`image` 为预乘 RGBA；`src` 为源矩形（图片像素），
/// `dst` 为目标矩形（设备像素）。平铺时 `dst` 是铺满区域，源矩形映射到每个图块。
/// 只绘制像素中心落在目标内的像素，相当于关闭抗锯齿的 drawImageRect / drawRect。
pub fn draw(
    target: &mut Pixmap,
    image: &Pixmap,
    src: [f64; 4],
    dst: [f64; 4],
    filter: Filter,
    tiling: Option<Tiling>,
) {
    let (tw, th) = (target.width() as i64, target.height() as i64);
    let [dx, dy, dw, dh] = dst;
    if !(dw > 0. && dh > 0. && src[2] > 0. && src[3] > 0.) {
        return;
    }
    // 像素中心 i + 0.5 落在 [dx, dx + dw) 内。
    let first = |v: f64| (v - 0.5).ceil();
    let x0 = first(dx).max(0.) as i64;
    let y0 = first(dy).max(0.) as i64;
    let x1 = (first(dx + dw).max(0.) as i64).min(tw);
    let y1 = (first(dy + dh).max(0.) as i64).min(th);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sampler = Sampler::new(image, src, filter, tiling.is_some() && tiling_has_no_gap(tiling));
    let width = target.width() as usize;
    let data = target.data_mut();
    for py in y0..y1 {
        let cy = py as f64 + 0.5;
        let Some(v) = map_axis(cy, dy, dh, src[1], src[3], tiling.map(|t| (t.tile[1], t.tile[3], t.gap[1])))
        else {
            continue;
        };
        for px in x0..x1 {
            let cx = px as f64 + 0.5;
            let Some(u) = map_axis(cx, dx, dw, src[0], src[2], tiling.map(|t| (t.tile[0], t.tile[2], t.gap[0])))
            else {
                continue;
            };
            let s = sampler.sample(u, v);
            if s[3] == 0 {
                continue;
            }
            let o = (py as usize * width + px as usize) * 4;
            let d = &mut data[o..o + 4];
            if s[3] == 255 {
                d.copy_from_slice(&s);
                continue;
            }
            // 预乘 source-over：d = s + d × (255 − sa) / 255，按 Skia div255 的舍入。
            let inv = 255 - u32::from(s[3]);
            for c in 0..4 {
                let prod = u32::from(d[c]) * inv + 128;
                let scaled = (prod + (prod >> 8)) >> 8;
                d[c] = (u32::from(s[c]) + scaled).min(255) as u8;
            }
        }
    }
}

fn tiling_has_no_gap(tiling: Option<Tiling>) -> bool {
    tiling.is_some_and(|t| t.gap == [0.; 2])
}

/// 把设备像素中心映射到源坐标。平铺时先求在图块内的局部坐标，落在间隙中返回 None。
fn map_axis(
    c: f64,
    start: f64,
    len: f64,
    src_start: f64,
    src_len: f64,
    tile: Option<(f64, f64, f64)>,
) -> Option<f64> {
    match tile {
        None => Some(src_start + (c - start) * src_len / len),
        Some((origin, size, gap)) => {
            if !(size > 0.) {
                return None;
            }
            let step = size + gap;
            let local = (c - origin).rem_euclid(step);
            (local < size).then(|| src_start + local * src_len / size)
        }
    }
}

struct Sampler<'a> {
    image: &'a Pixmap,
    /// 源矩形取整后的像素边界，采样邻点限制（或回绕）在其中。
    bounds: [i64; 4],
    filter: Filter,
    wrap: bool,
}

impl<'a> Sampler<'a> {
    fn new(image: &'a Pixmap, src: [f64; 4], filter: Filter, wrap: bool) -> Self {
        let (w, h) = (i64::from(image.width()), i64::from(image.height()));
        let x0 = (src[0].floor() as i64).clamp(0, w - 1);
        let y0 = (src[1].floor() as i64).clamp(0, h - 1);
        let x1 = ((src[0] + src[2]).ceil() as i64).clamp(x0 + 1, w);
        let y1 = ((src[1] + src[3]).ceil() as i64).clamp(y0 + 1, h);
        Self {
            image,
            bounds: if wrap { [x0, y0, x1, y1] } else { [0, 0, w, h] },
            filter,
            wrap,
        }
    }

    fn texel(&self, x: i64, y: i64) -> [f32; 4] {
        let [x0, y0, x1, y1] = self.bounds;
        let fix = |v: i64, lo: i64, hi: i64| {
            if self.wrap {
                lo + (v - lo).rem_euclid(hi - lo)
            } else {
                v.clamp(lo, hi - 1)
            }
        };
        let (x, y) = (fix(x, x0, x1), fix(y, y0, y1));
        let o = (y as usize * self.image.width() as usize + x as usize) * 4;
        let p = &self.image.data()[o..o + 4];
        [p[0], p[1], p[2], p[3]].map(f32::from)
    }

    fn sample(&self, u: f64, v: f64) -> [u8; 4] {
        let acc = match self.filter {
            Filter::Nearest => self.texel(u.floor() as i64, v.floor() as i64),
            Filter::Linear => {
                let (fx, fy) = (u - 0.5, v - 0.5);
                let (ix, iy) = (fx.floor(), fy.floor());
                let (tx, ty) = ((fx - ix) as f32, (fy - iy) as f32);
                let (ix, iy) = (ix as i64, iy as i64);
                let mut out = [0f32; 4];
                let weights = [
                    (0, 0, (1. - tx) * (1. - ty)),
                    (1, 0, tx * (1. - ty)),
                    (0, 1, (1. - tx) * ty),
                    (1, 1, tx * ty),
                ];
                for (ox, oy, w) in weights {
                    let t = self.texel(ix + ox, iy + oy);
                    for c in 0..4 {
                        out[c] += t[c] * w;
                    }
                }
                out
            }
            Filter::CatmullRom => {
                let (fx, fy) = (u - 0.5, v - 0.5);
                let (ix, iy) = (fx.floor(), fy.floor());
                let wx = catmull_rom((fx - ix) as f32);
                let wy = catmull_rom((fy - iy) as f32);
                let (ix, iy) = (ix as i64, iy as i64);
                let mut out = [0f32; 4];
                for (j, wyj) in wy.iter().enumerate() {
                    let mut row = [0f32; 4];
                    for (i, wxi) in wx.iter().enumerate() {
                        let t = self.texel(ix - 1 + i as i64, iy - 1 + j as i64);
                        for c in 0..4 {
                            row[c] += t[c] * wxi;
                        }
                    }
                    for c in 0..4 {
                        out[c] += row[c] * wyj;
                    }
                }
                out
            }
        };
        // 三次插值会过冲：先夹住透明度，再把颜色限制在预乘范围内。
        let a = acc[3].round_ties_even().clamp(0., 255.);
        let mut px = [0u8; 4];
        for c in 0..3 {
            px[c] = acc[c].round_ties_even().clamp(0., a) as u8;
        }
        px[3] = a as u8;
        px
    }
}

/// Catmull-Rom（B = 0、C = 1/2）四个抽头的权重，t ∈ [0, 1) 是到左侧第二抽头的距离。
fn catmull_rom(t: f32) -> [f32; 4] {
    let t2 = t * t;
    let t3 = t2 * t;
    [
        (-t3 + 2. * t2 - t) * 0.5,
        (3. * t3 - 5. * t2 + 2.) * 0.5,
        (-3. * t3 + 4. * t2 + t) * 0.5,
        (t3 - t2) * 0.5,
    ]
}

/// 绘制前的准备结果，坐标均为设备像素（源矩形为所给位图的像素坐标）。
pub struct Prepared<'a> {
    pub bitmap: Cow<'a, Pixmap>,
    pub source: [f64; 4],
    pub dst: [f64; 4],
    pub filter: Filter,
    pub tiling: Option<Tiling>,
}

/// 两个绘制端共用的预处理：SVG 按目标倍率栅格化、平铺子图截取、按 cc 规则选 mip 层并下采样。
/// `rect` 为绘制区域（平铺时为铺满区域），`tiling` 为 (单块矩形, 间隙)，均为 CSS px。
pub fn prepare<'a>(
    image: &'a super::Image,
    dpr: f64,
    rect: Rect,
    source: Option<Rect>,
    tiling: Option<(Rect, [f64; 2])>,
    quality: Interpolation,
) -> Result<Option<Prepared<'a>>, String> {
    let natural = image.natural_size();
    let src = source.map_or([0., 0., natural[0], natural[1]], |s| {
        [s.x, s.y, s.width, s.height]
    });
    let unit = tiling.map_or(rect, |(t, _)| t);
    let dst_unit = [unit.width * dpr, unit.height * dpr];
    if !(src[2] > 0. && src[3] > 0. && dst_unit[0] > 0. && dst_unit[1] > 0. && rect.width > 0. && rect.height > 0.)
    {
        return Ok(None);
    }
    // SVG 栅格化到接近目标的分辨率；面积受图片像素预算约束。
    let mut scale = (dst_unit[0] / src[2]).max(dst_unit[1] / src[3]);
    let area = natural[0] * natural[1] * scale * scale;
    let budget = super::MAX_PIXELS as f64;
    if area > budget {
        scale *= (budget / area).sqrt();
    }
    let (mut bitmap, k) = image.pixels(scale)?;
    let mut src_px = [src[0] * k[0], src[1] * k[1], src[2] * k[0], src[3] * k[1]];
    let whole = [0., 0., f64::from(bitmap.width()), f64::from(bitmap.height())];
    // 平铺的子图必须是独立图像，块边缘只在子图内回绕。
    if tiling.is_some() && src_px != whole {
        let Some(px) = pixel_source(src_px, [bitmap.width(), bitmap.height()]) else {
            return Ok(None);
        };
        bitmap = Cow::Owned(crop(&bitmap, px).ok_or("图片子图截取失败")?);
        src_px = [0., 0., f64::from(px[2]), f64::from(px[3])];
    }
    let plan = plan(quality, [src_px[2], src_px[3]], dst_unit);
    if plan.mip_level > 0 {
        // cc kSubrectAndScale：先取包住源矩形的整数子图，再生成 mip 层。
        let x0 = src_px[0].floor().max(0.);
        let y0 = src_px[1].floor().max(0.);
        let x1 = (src_px[0] + src_px[2]).ceil().min(f64::from(bitmap.width()));
        let y1 = (src_px[1] + src_px[3]).ceil().min(f64::from(bitmap.height()));
        if x1 <= x0 || y1 <= y0 {
            return Ok(None);
        }
        let sub = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        let base = if sub == [0, 0, bitmap.width(), bitmap.height()] {
            bitmap
        } else {
            Cow::Owned(crop(&bitmap, sub).ok_or("图片子图截取失败")?)
        };
        let level = mip_level(&base, plan.mip_level).ok_or("生成 mip 层失败")?;
        let fx = f64::from(level.width()) / f64::from(base.width());
        let fy = f64::from(level.height()) / f64::from(base.height());
        src_px = [
            (src_px[0] - x0) * fx,
            (src_px[1] - y0) * fy,
            src_px[2] * fx,
            src_px[3] * fy,
        ];
        bitmap = Cow::Owned(level);
    }
    let px = |r: Rect| [r.x * dpr, r.y * dpr, r.width * dpr, r.height * dpr];
    Ok(Some(Prepared {
        bitmap,
        source: src_px,
        dst: px(rect),
        filter: plan.filter,
        tiling: tiling.map(|(t, g)| Tiling {
            tile: px(t),
            gap: [g[0] * dpr, g[1] * dpr],
        }),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_follows_cc_quality_downgrades() {
        let p = plan(Interpolation::Default, [100., 100.], [100., 100.]);
        assert_eq!(p.filter, Filter::Nearest);
        let p = plan(Interpolation::Default, [10., 10.], [40., 30.]);
        assert_eq!(p.filter, Filter::CatmullRom);
        let p = plan(Interpolation::Default, [1000., 1000.], [300., 300.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 1));
        let p = plan(Interpolation::Default, [100., 100.], [80., 120.]);
        assert_eq!((p.filter, p.mip_level), (Filter::Linear, 0));
        let p = plan(Interpolation::Low, [10., 10.], [40., 40.]);
        assert_eq!(p.filter, Filter::Linear);
        let p = plan(Interpolation::None, [10., 10.], [40., 40.]);
        assert_eq!(p.filter, Filter::Nearest);
    }

    #[test]
    fn mip_levels_use_skia_box_filters() {
        assert_eq!(level_for_size([1000, 1000], [250, 250]), 2);
        assert_eq!(level_for_size([1000, 1000], [251, 251]), 1);
        assert_eq!(size_for_level([5, 3], 1), [2, 1]);
        let mut image = Pixmap::new(3, 2).unwrap();
        for (i, p) in image.data_mut().chunks_exact_mut(4).enumerate() {
            p.copy_from_slice(&[(i * 40) as u8, 0, 0, 255]);
        }
        // 宽 3 为 (1, 2, 1)，高 2 为 (1, 1)，总权重 8：(0 + 80 + 80 + 120 + 320 + 200) >> 3 = 100。
        let level = mip_level(&image, 1).unwrap();
        assert_eq!((level.width(), level.height()), (1, 1));
        assert_eq!(level.data()[0], 100);
    }

    #[test]
    fn nearest_tiling_wraps_and_leaves_gaps_transparent() {
        let mut image = Pixmap::new(2, 1).unwrap();
        image.data_mut()[..4].copy_from_slice(&[255, 0, 0, 255]);
        image.data_mut()[4..].copy_from_slice(&[0, 0, 255, 255]);
        let mut target = Pixmap::new(7, 1).unwrap();
        draw(
            &mut target,
            &image,
            [0., 0., 2., 1.],
            [0., 0., 7., 1.],
            Filter::Nearest,
            Some(Tiling {
                tile: [1., 0., 2., 1.],
                gap: [1., 0.],
            }),
        );
        let reds: Vec<u8> = target.data().chunks_exact(4).map(|p| p[0]).collect();
        let alphas: Vec<u8> = target.data().chunks_exact(4).map(|p| p[3]).collect();
        assert_eq!(alphas, [0, 255, 255, 0, 255, 255, 0]);
        assert_eq!(reds, [0, 255, 0, 0, 255, 0, 0]);
    }
}
