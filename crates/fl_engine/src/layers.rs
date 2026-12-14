//! CPU 端的背景、边框、溢出裁剪与图层合成。输入坐标、圆角和边框宽度均为 CSS px。
//!
//! 绘制分解对照 Blink（`BoxPainterBase` 画背景、`BoxBorderPainter` 画边框，两次独立绘制）与
//! Skia（`SkCanvas::drawRect` / `drawRRect` / `drawDRRect` / `drawPath`、`SkRasterClip::op`）。
//! 几何先按 `gfx::RectF` → `SkRect` / `SkRRect` 在 CSS 像素里构造成 f32，再由 CTM（DPR 缩放）
//! 交给 `aaa.rs` 的 Skia 扫描器映射到设备，每次绘制都走移植来的扫描器。
use crate::aaa::{self, RRect, RRectType};
use fl_engine::style::inset_radii;
use tiny_skia::{Pixmap, PixmapPaint, Transform};

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// CTM：CSS 像素到设备像素的 DPR 缩放。
fn ctm(dpr: f64) -> Transform {
    Transform::from_scale(dpr as f32, dpr as f32)
}

/// `gfx::RectF` → `SkRect`：先把 x、y、宽、高各自转成 float（`gfx::RectF` 把负宽高钳成 0），
/// 右下角再在 float 里相加。
fn sk_rect([x, y, w, h]: Bounds) -> [f32; 4] {
    let (x, y) = (x as f32, y as f32);
    let (w, h) = ((w as f32).max(0.), (h as f32).max(0.));
    [x, y, x + w, y + h]
}

/// `SkRRect(FloatRoundedRect)` → `SkRRect::setRectRadii`。
fn sk_rrect(bounds: Bounds, radii: Radii) -> RRect {
    RRect::new(sk_rect(bounds), radii.map(|[u, v]| [u as f32, v as f32]))
}

/// `SkMatrix::mapRect`（缩放平移）后排序。
fn map_rect(r: [f32; 4], s: f32) -> [f32; 4] {
    let (l, t, rr, b) = (r[0] * s, r[1] * s, r[2] * s, r[3] * s);
    [l.min(rr), t.min(b), l.max(rr), t.max(b)]
}

/// `SkCanvas::drawRect`（填充）：`fCTM->mapPoints` 后交给 `SkScan::AntiFillRect`。
fn draw_rect(surface: &mut Pixmap, dpr: f64, r: [f32; 4], color: [u8; 4]) {
    let s = dpr as f32;
    aaa::fill_rect(surface, [r[0] * s, r[1] * s, r[2] * s, r[3] * s], color);
}

/// `SkCanvas::drawRRect`：`onDrawRRect` 把矩形交给 `drawRect`、椭圆交给 `drawOval`
/// （`SkPath::Oval`，起点 1），其余 `SkPath::RRect`（起点 6）。
fn draw_rrect(surface: &mut Pixmap, dpr: f64, rr: &RRect, color: [u8; 4]) {
    match rr.kind {
        RRectType::Empty => {}
        RRectType::Rect => draw_rect(surface, dpr, rr.rect, color),
        RRectType::Oval => aaa::fill_path_rgba(
            surface,
            &aaa::Path::oval(rr.rect),
            aaa::FillType::WINDING,
            ctm(dpr),
            color,
        ),
        _ => aaa::fill_path_rgba(
            surface,
            &aaa::Path::rrect(rr),
            aaa::FillType::WINDING,
            ctm(dpr),
            color,
        ),
    }
}

/// `SkCanvas::drawDRRect`：外框为空不画；内框为空退化为 `drawRRect(outer)`；外框包围盒不含
/// 内框包围盒时不画；否则 `SkDevice::drawDRRect`——`addRRect(outer)`、`addRRect(inner)`，
/// 奇偶填充一次画环。
fn draw_drrect(surface: &mut Pixmap, dpr: f64, outer: &RRect, inner: &RRect, color: [u8; 4]) {
    if outer.is_empty() {
        return;
    }
    if inner.is_empty() {
        draw_rrect(surface, dpr, outer, color);
        return;
    }
    let (o, i) = (outer.rect, inner.rect);
    // SkRect::contains（两者已非空）
    if !(o[0] <= i[0] && o[1] <= i[1] && o[2] >= i[2] && o[3] >= i[3]) {
        return;
    }
    let mut path = aaa::Path::new();
    path.add_rrect(outer, 6);
    path.add_rrect(inner, 6);
    aaa::fill_path_rgba(surface, &path, aaa::FillType::EVEN_ODD, ctm(dpr), color);
}

/// 宽度顺序为上、右、下、左。`widths` 为空时是背景（`BoxPainterBase` → `FillRect` /
/// `FillRoundedRect` → `drawRect` / `drawRRect`），否则是同色实线边框，按
/// `BoxBorderPainter::PaintBorderFastPath` 与复杂路径的分支绘制。背景与边框各是一次独立绘制，
/// 外沿的抗锯齿覆盖率分别与下层做 source-over（无圆角时 Blink 不做 bleed avoidance）。
pub(crate) fn round_rect(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
) {
    // SkPaint::nothingToDraw
    if color[3] == 0 {
        return;
    }
    let Some(widths) = widths else {
        draw_rrect(surface, dpr, &sk_rrect(bounds, radii), color);
        return;
    };
    border(surface, dpr, bounds, radii, widths, color);
}

/// 同色实线边框（一条 `box` 命令即 `is_uniform_color_`）。
fn border(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: [f64; 4],
    color: [u8; 4],
) {
    let [t, r, b, l] = widths;
    let [x, y, w, h] = bounds;
    let outer = sk_rrect(bounds, radii);
    let inner_bounds = [x + l, y + t, w - l - r, h - t - b];
    let inner = sk_rrect(inner_bounds, inset_radii(radii, widths));
    // outer_.IsRounded()
    let rounded = !matches!(outer.kind, RRectType::Rect | RRectType::Empty);
    if widths.iter().all(|&v| v > 0.) {
        if !rounded && t == r && r == b && b == l {
            // 四边等宽的直角实线框 → DrawSolidBorderRect → StrokeRect：中线矩形内缩半个边宽、
            // 描边宽度为边宽 → skcpu::Draw::drawRect 的 kStroke → SkScan::AntiFrameRect。
            let half = (t as f32) / 2.;
            let [rx, ry, rw, rh] = [x as f32, y as f32, w as f32, h as f32];
            // gfx::RectF::Outset(−w/2)：宽高减去边宽，不小于 0。
            let (sw, sh) = ((rw - 2. * half).max(0.), (rh - 2. * half).max(0.));
            let (sx, sy) = (rx + half, ry + half);
            if aaa::frame_rect(
                surface,
                [sx, sy, sx + sw, sy + sh],
                t as f32,
                ctm(dpr),
                color,
            ) {
                return;
            }
            // 空中线矩形或越出定点范围：Skia 走 draw_rect_as_path + SkStroke（未移植）。
            // 直角斜接描边的几何即外框减内框，按同一几何画环。
        }
        // 其余四边可见的实线边框 → DrawBleedAdjustedDRRect → FillDRRect → drawDRRect。
        // 注：四边等宽、各角同心等距的「简单 DRRect」在 Blink 里改为描边圆角矩形（SkStroke，
        // 未移植），这里仍按 drawDRRect 的几何填充。
        draw_drrect(surface, dpr, &outer, &inner, color);
        return;
    }
    if !rounded {
        if color[3] != 255 {
            // 缺边且半透明：一条非零环绕路径，逐边 AddRect（CalculateSideRect，上、右、下、左）。
            let [ox, oy, or, ob] = outer.rect;
            let sides = [
                (t, [ox, oy, or, oy + t as f32]),
                (r, [or - r as f32, oy, or, ob]),
                (b, [ox, ob - b as f32, or, ob]),
                (l, [ox, oy, ox + l as f32, ob]),
            ];
            let mut path = aaa::Path::new();
            for (width, side) in sides {
                if width > 0. {
                    path.add_rect(side, 0);
                }
            }
            aaa::fill_path_rgba(surface, &path, aaa::FillType::WINDING, ctm(dpr), color);
        } else {
            // 缺边且不透明：复杂路径逐边 PaintSide。同色无样式限制时不做斜接，每条边是一个
            // 完整的 FillRect（drawRect），绘制顺序按 kSidePriority：上、下、右、左。
            let [ox, oy, or, ob] = outer.rect;
            let sides = [
                (t, [ox, oy, or, oy + t as f32]),
                (b, [ox, ob - b as f32, or, ob]),
                (r, [or - r as f32, oy, or, ob]),
                (l, [ox, oy, ox + l as f32, ob]),
            ];
            for (width, side) in sides {
                if width > 0. {
                    draw_rect(surface, dpr, side, color);
                }
            }
        }
        return;
    }
    // 圆角且缺边：Blink 按边裁出多边形后画曲线边（ClipBorderSidePolygon，未移植），
    // 这里仍按外框减内框的几何一次画环。
    draw_drrect(surface, dpr, &outer, &inner, color);
}

/// `nearly_integral`：在 1/4 像素的定义域内接近整数。
fn nearly_integral(x: f32) -> bool {
    let domain = 1.0_f32 / 4.;
    let half = domain / 2.;
    let x = x + half;
    x - x.floor() < domain
}

/// `sk_float_round2int`：`floor(x + 0.5)` 后饱和转换。
fn round2int(x: f32) -> i32 {
    let v = (f64::from(x) + 0.5).floor();
    if v.is_nan() {
        i32::MAX
    } else {
        v.clamp(-2_147_483_520.0, 2_147_483_520.0) as i32
    }
}

/// 溢出裁剪的覆盖率（`None` 表示裁剪不改变整幅设备裁剪；空 `Vec` 表示全部裁掉）。
/// 圆角为零时 `SkCanvas::clipRRect` 改调 `clipRect` → `SkRasterClip::op(rect)`：映射后四边都
/// 接近整数时退化为硬边的 `devRect.round()`，否则 `SkAAClip::op(rect)` →
/// `setPath(SkPath::Rect(devRect))`；其余 `SkRasterClip::op(SkPath::RRect(rrect), CTM)` →
/// `SkAAClip::setPath`（forceRLE）。
fn clip_mask(width: u32, height: u32, dpr: f64, bounds: Bounds, radii: Radii) -> Option<Vec<u8>> {
    let rr = sk_rrect(bounds, radii);
    let n = width as usize * height as usize;
    match rr.kind {
        RRectType::Empty => Some(Vec::new()),
        RRectType::Rect => {
            let dev = map_rect(rr.rect, dpr as f32);
            if dev.iter().all(|&v| nearly_integral(v)) {
                // BW：SkRegion 与 devRect.round() 求交。
                let [l, t, r, b] = dev.map(round2int);
                let (l, t) = (l.max(0) as usize, t.max(0) as usize);
                let r = (r.max(0) as usize).min(width as usize);
                let b = (b.max(0) as usize).min(height as usize);
                if l >= r || t >= b {
                    return Some(Vec::new());
                }
                if l == 0 && t == 0 && r == width as usize && b == height as usize {
                    return None;
                }
                let mut mask = vec![0; n];
                for row in t..b {
                    mask[row * width as usize + l..row * width as usize + r].fill(255);
                }
                return Some(mask);
            }
            // rect.contains(fBounds)：整幅设备都在裁剪矩形内，裁剪不变。
            let device = [0., 0., width as f32, height as f32];
            if dev[0] <= device[0]
                && dev[1] <= device[1]
                && dev[2] >= device[2]
                && dev[3] >= device[3]
            {
                return None;
            }
            let cov =
                aaa::clip_coverage(&aaa::Path::rect(dev), Transform::identity(), width, height);
            Some(cov)
        }
        _ => Some(aaa::clip_coverage(
            &aaa::Path::rrect(&rr),
            ctm(dpr),
            width,
            height,
        )),
    }
}

/// x86 lowp 管线的 `div255`：`(v + 255) >> 8`。
fn lowp_div255(v: u32) -> u32 {
    (v + 255) >> 8
}

/// lowp 管线的 `from_float`：`f · 255 + 0.5` 截断。
fn lowp_from_float(f: f32) -> u32 {
    (f * 255. + 0.5) as u32
}

/// 图层像素按图层透明度做 source-over。与 Chromium CPU 上的不透明跨度一致，将 8 位透明度
/// 换成 0..=256 的定点权重，只在混合之后舍弃小数位。
fn layer_over(dst: &mut [u8], src: &[u8], a: u32) {
    if src[3] == 255 && dst[3] == 255 {
        let w = a + 1;
        for c in 0..3 {
            dst[c] = ((u32::from(src[c]) * w + u32::from(dst[c]) * (256 - w)) >> 8) as u8;
        }
    } else {
        // 透明层的预乘颜色和 A 通道做同一计算，避免多次嵌套丢失覆盖率。
        let inverse = 255 * 255 - u32::from(src[3]) * a;
        for c in 0..4 {
            let sum = u32::from(src[c]) * a * 255 + u32::from(dst[c]) * inverse;
            dst[c] = ((sum + 32512) / 65025) as u8;
        }
    }
}

/// 对整幅同尺寸图层做预乘 RGBA 的 source-over。有裁剪蒙版时按 `SkAAClipBlitter` 的组合方式：
/// 裁剪行的覆盖率为 0 的游程跳过、0xFF 的游程直接走 `blitH`（不带覆盖率的完整混合），其余经
/// `blitAntiH` 交给图像着色器的光栅管线——先按图层透明度混合，再以裁剪覆盖率对混合结果与原像素
/// 做 `lerp_1_float`（覆盖率不并入图层透明度）。
fn blend_layer(surface: &mut Pixmap, child: &Pixmap, alpha: u32, mask: Option<&[u8]>) {
    for (i, (dst, src)) in surface
        .data_mut()
        .chunks_exact_mut(4)
        .zip(child.data().chunks_exact(4))
        .enumerate()
    {
        if src[3] == 0 {
            continue;
        }
        let coverage = mask.map_or(255, |m| m[i]);
        if coverage == 0 {
            continue;
        }
        let before = [dst[0], dst[1], dst[2], dst[3]];
        layer_over(dst, src, alpha);
        if coverage != 255 {
            // SkRasterPipelineBlitter::blitAntiH：fCurrentCoverage = aa · (1/255)。
            let t = lowp_from_float(f32::from(coverage) * (1.0 / 255.0));
            for c in 0..4 {
                dst[c] =
                    lowp_div255(u32::from(before[c]) * (255 - t) + u32::from(dst[c]) * t) as u8;
            }
        }
    }
}

/// 先合并同一图层内的所有子项，最后只对整个图层应用一次透明度。
pub(crate) fn composite(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    opacity: f64,
    clip: Option<(Bounds, Radii)>,
) {
    if !opacity.is_finite() || opacity <= 0. {
        return;
    }
    let mask = match clip {
        Some((bounds, radii)) => clip_mask(surface.width(), surface.height(), dpr, bounds, radii),
        None => None,
    };
    if mask.as_ref().is_some_and(|m| m.is_empty()) {
        // 裁剪为空：什么也不画。
        return;
    }
    let alpha = (opacity.min(1.) * 255.).round() as u32;
    if alpha == 0 {
        return;
    }
    let same = surface.width() == child.width() && surface.height() == child.height();
    if same && (alpha < 255 || mask.is_some()) {
        blend_layer(surface, child, alpha, mask.as_deref());
        return;
    }
    if mask.is_some() {
        return;
    }
    let paint = PixmapPaint {
        opacity: opacity.min(1.) as f32,
        ..Default::default()
    };
    surface.draw_pixmap(0, 0, child.as_ref(), &paint, Transform::identity(), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elliptical_ring_respects_asymmetric_widths() {
        let mut surface = Pixmap::new(40, 40).unwrap();
        round_rect(
            &mut surface,
            2.,
            [2., 2., 16., 16.],
            [[6., 4.]; 4],
            Some([1., 2., 3., 4.]),
            [255, 0, 0, 128],
        );
        let alpha = |x, y| surface.pixel(x, y).unwrap().alpha();
        assert_eq!(alpha(4, 4), 0);
        assert_eq!(alpha(20, 5), 128);
        assert_eq!(alpha(20, 6), 0);
        assert_eq!(alpha(31, 20), 0);
        assert_eq!(alpha(32, 20), 128);
        assert_eq!(alpha(20, 29), 0);
        assert_eq!(alpha(20, 30), 128);
        assert_eq!(alpha(11, 20), 128);
        assert_eq!(alpha(12, 20), 0);
    }

    #[test]
    fn clipped_group_applies_opacity_once() {
        let mut surface = Pixmap::new(32, 32).unwrap();
        let mut child = surface.clone();
        child.fill(tiny_skia::Color::WHITE);
        round_rect(
            &mut child,
            1.,
            [10., 0., 20., 32.],
            [[0.; 2]; 4],
            None,
            [255, 0, 0, 255],
        );
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            Some(([2., 2., 28., 28.], [[10., 10.]; 4])),
        );
        let pixel = |x, y| surface.pixel(x, y).unwrap();
        assert_eq!(pixel(1, 16).alpha(), 0);
        assert_eq!(pixel(2, 2).alpha(), 0);
        assert_eq!(pixel(16, 16).green(), 0);
        assert_eq!(pixel(6, 16).green(), pixel(16, 16).alpha());
        assert!((127..=128).contains(&pixel(16, 16).alpha()));
        assert!(surface
            .pixels()
            .iter()
            .any(|p| (1..127).contains(&p.alpha())));
    }

    #[test]
    fn group_opacity_matches_premultiplied_source_over() {
        let mut surface = Pixmap::new(2, 1).unwrap();
        let mut child = surface.clone();
        surface
            .data_mut()
            .copy_from_slice(&[86, 58, 126, 255, 0, 0, 0, 0]);
        child
            .data_mut()
            .copy_from_slice(&[187, 61, 30, 255, 0, 0, 128, 128]);
        composite(&mut surface, &child, 1., 0.5, None);
        assert_eq!(surface.data(), &[136, 59, 77, 255, 0, 0, 64, 64]);
    }

    #[test]
    fn fractional_dpr_preserves_antialiased_inner_and_outer_edges() {
        let mut canvas = Pixmap::new(12, 12).unwrap();
        canvas.fill(tiny_skia::Color::WHITE);
        round_rect(
            &mut canvas,
            1.5,
            [0., 0., 7., 8.],
            [[0.; 2]; 4],
            Some([1.; 4]),
            [17, 17, 17, 255],
        );
        let channel = |x, y| canvas.pixel(x, y).unwrap().red();
        assert_eq!(channel(0, 4), 17);
        assert_eq!(channel(1, 4), 135);
        assert_eq!(channel(2, 4), 255);
        assert_eq!(channel(10, 4), 135);
        assert_eq!(channel(11, 4), 255);
        assert_eq!(channel(4, 1), 135);
        assert_eq!(channel(4, 10), 136);
    }

    #[test]
    fn empty_clip_is_not_an_unclipped_draw() {
        let mut surface = Pixmap::new(4, 4).unwrap();
        let mut child = surface.clone();
        child.fill(tiny_skia::Color::WHITE);
        composite(
            &mut surface,
            &child,
            1.,
            1.,
            Some(([0., 0., 0., 4.], [[0.; 2]; 4])),
        );
        composite(&mut surface, &child, 1., 0., None);
        assert!(surface.pixels().iter().all(|p| p.alpha() == 0));
        composite(&mut surface, &child, 1., 1., None);
        assert_eq!(surface.data(), child.data());
    }
}
