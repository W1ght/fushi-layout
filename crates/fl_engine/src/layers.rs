//! CPU 端的圆角边框、溢出裁剪与图层合成。输入坐标、圆角和边框宽度均为 CSS px。
use crate::aaa;
use fl_engine::style::inset_radii;
use tiny_skia::{FillRule, Mask, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// 边沿在生成帧时已对齐，映射到设备时保留抗锯齿所需的亚像素。
/// 用同一条曲线构造背景、边框环和裁剪蒙版。
fn contour(path: &mut aaa::Path, dpr: f64, [x, y, w, h]: Bounds, radii: Radii) -> bool {
    let px = |v: f64| (v * dpr) as f32;
    let (l, t, r, b) = (px(x), px(y), px(x + w), px(y + h));
    if ![l, t, r, b].iter().all(|n| n.is_finite()) || l >= r || t >= b {
        return false;
    }
    // 四分之一椭圆用圆锥曲线精确表示（同 `SkPath::RRect`）：控制点在角点，权重 √2/2。
    const W: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let [[lx, ly], [rx, ry], [bx, by], [ax, ay]] = radii.map(|[u, v]| {
        if u > 0. && v > 0. {
            [((u * dpr) as f32).min(r - l), ((v * dpr) as f32).min(b - t)]
        } else {
            [0., 0.]
        }
    });
    path.move_to(l + lx, t);
    path.line_to(r - rx, t);
    if rx > 0. {
        path.conic_to(r, t, r, t + ry, W);
    }
    path.line_to(r, b - by);
    if bx > 0. {
        path.conic_to(r, b, r - bx, b, W);
    }
    path.line_to(l + ax, b);
    if ax > 0. {
        path.conic_to(l, b, l, b - ay, W);
    }
    // 左上角为直角时这条边由 close 补上，不重复起点。
    if lx > 0. {
        path.line_to(l, t + ly);
        path.conic_to(l, t, l + lx, t, W);
    }
    path.close();
    true
}

fn blend_coverage(dst: &mut [u8], color: [u8; 4], alpha: u32) {
    if alpha == 256 {
        dst.copy_from_slice(&color);
    } else if alpha != 0 {
        // 在透明图层里 A 必须和三个预乘通道采用同一量化，始终保证分量不超过 A。
        for c in 0..4 {
            dst[c] = (((u32::from(color[c]) * (alpha + 1)) >> 8)
                + ((u32::from(dst[c]) * (256 - alpha)) >> 8)) as u8;
        }
    }
}

/// 轴对齐边框环在分数 DPR 下的精确像素面积。长直边不用曲线光栅化器的
/// 离散子采样。各分量先在预乘色空间按覆盖率缩放，再加到底图。
pub(crate) fn fractional_rect(
    surface: &mut Pixmap,
    dpr: f64,
    [x, y, w, h]: Bounds,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
    fill: Option<[u8; 4]>,
) -> bool {
    if color[3] != 255 || w <= 0. || h <= 0. {
        return false;
    }
    let [t, r, b, l] = widths.unwrap_or([0.; 4]);
    let bounds = [x, y, x + w, y + h, x + l, y + t, x + w - r, y + h - b].map(|v| v * dpr);
    if bounds.iter().all(|v| v.fract() == 0.) || bounds.iter().any(|v| !v.is_finite()) {
        return false;
    }
    let [x0, y0, x1, y1, u0, v0, u1, v1] = bounds;
    let stride = surface.width() as usize;
    let height = surface.height() as usize;
    let left = x0.floor() as usize;
    let right = (x1.ceil() as usize).min(stride);
    let top = y0.floor() as usize;
    let bottom = (y1.ceil() as usize).min(height);
    let has_hole = widths.is_some() && u1 > u0 && v1 > v0;
    let coverage =
        |at: usize, lo: f64, hi: f64| (hi.min(at as f64 + 1.) - lo.max(at as f64)).max(0.);
    let data = surface.data_mut();
    for row in top..bottom {
        let outer = coverage(row, y0, y1);
        let inner = if has_hole { coverage(row, v0, v1) } else { 0. };
        let mut col = left;
        while col < right {
            if fill.is_none() && inner == 1. && (col as f64) >= u0 && col < u1.floor() as usize {
                col = u1.floor() as usize;
                continue;
            }
            let hole = inner * coverage(col, u0, u1);
            let total = outer * coverage(col, x0, x1);
            let area = total - hole;
            let index = (row * stride + col) * 4;
            let dst = &mut data[index..index + 4];
            if let Some(background) = fill {
                // 内沿、边框、盒外是互不相交的三块面积。先合并非内沿部分，
                // 再叠加内沿，避免先栅格化整盒导致内外角交汇处重复量化。
                if area > 0. && hole < 1. && dst != color {
                    let ring = (area / (1. - hole)).clamp(0., 1.);
                    blend_coverage(dst, color, (ring * 256.).round() as u32);
                }
                blend_coverage(dst, background, (hole.clamp(0., 1.) * 256.).round() as u32);
                col += 1;
                continue;
            }
            // 内沿以挖空区域的覆盖率作补集。扫描线离开内沿时按 255 - mask
            // 量化，不能对入边、出边两个互补的半像素都向上取整。
            let coverage_256 = (area.clamp(0., 1.) * 256.).round() as u32;
            let exit = hole > 0. && (row as f64 + 1. > v1 || col as f64 + 1. > u1);
            let alpha = coverage_256.saturating_sub(u32::from(exit));
            blend_coverage(dst, color, alpha);
            col += 1;
        }
    }
    true
}

/// 宽度顺序为上、右、下、左。无边框时按 `SkCanvas::drawRRect`（直角退化为 `drawRect`）；
/// 有边框时按 `SkDevice::drawDRRect`：外、内两条轮廓用奇偶填充一次性画环，半透明角上不会叠色。
/// `xf` 把「局部 CSS px × DPR」映射到设备像素：没有变换分组时为单位矩阵；
/// 在旋转、斜切分组里，轮廓按 Skia 的做法带着矩阵直接光栅化（矩形不再保持矩形时
/// `drawRect` 也改走路径）。
pub(crate) fn round_rect(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
    xf: Transform,
) {
    if color[3] == 0 {
        return;
    }
    let corners = radii.map(|[u, v]| if u > 0. && v > 0. { [u, v] } else { [0.; 2] });
    if widths.is_none() && corners == [[0.; 2]; 4] {
        let [x, y, w, h] = bounds;
        let px = |v: f64| (v * dpr) as f32;
        let (l, t, r, b) = (px(x), px(y), px(x + w), px(y + h));
        // SkRRect 为空（非有限或无面积）时 Skia 不画。
        if [l, t, r, b].iter().all(|n| n.is_finite()) && l < r && t < b {
            if xf.is_identity() {
                aaa::fill_rect(surface, [l, t, r, b], color);
            } else {
                fill_rect_xf(surface, [l, t, r, b], color, xf);
            }
        }
        return;
    }
    let mut path = aaa::Path::new();
    if !contour(&mut path, dpr, bounds, radii) {
        return;
    }
    if let Some([t, r, b, l]) = widths {
        let [x, y, w, h] = bounds;
        contour(
            &mut path,
            dpr,
            [x + l, y + t, w - l - r, h - t - b],
            inset_radii(radii, [t, r, b, l]),
        );
    }
    aaa::fill_path_rgba(surface, &path, aaa::FillType::EVEN_ODD, xf, color);
}

/// 变换分组里的矩形：矩阵不保持矩形时 `SkDraw::drawRect` 改按路径填充
/// （`rectStaysRect` 为假），与圆角轮廓走同一 AAA 光栅器。设备矩形 `[l, t, r, b]` 先经 `xf`。
pub(crate) fn fill_rect_xf(
    surface: &mut Pixmap,
    [l, t, r, b]: [f32; 4],
    color: [u8; 4],
    xf: Transform,
) {
    let mut path = aaa::Path::new();
    path.move_to(l, t);
    path.line_to(r, t);
    path.line_to(r, b);
    path.line_to(l, b);
    path.close();
    aaa::fill_path_rgba(surface, &path, aaa::FillType::WINDING, xf, color);
}

/// 对整幅同尺寸图层做预乘 RGBA 的 source-over。与 Chromium CPU 上的不透明跨度
/// 一致，将 8 位透明度换成 0..=256 的定点权重，只在混合之后舍弃小数位。
fn blend_layer(surface: &mut Pixmap, child: &Pixmap, alpha: u32, mask: Option<&Mask>) {
    for (i, (dst, src)) in surface
        .data_mut()
        .chunks_exact_mut(4)
        .zip(child.data().chunks_exact(4))
        .enumerate()
    {
        if src[3] == 0 {
            continue;
        }
        let coverage = mask.map_or(255, |m| u32::from(m.data()[i]));
        let a = (alpha * coverage + 127) / 255;
        if a == 0 {
            continue;
        }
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
}

/// 先合并同一图层内的所有子项，最后只对整个图层应用一次透明度。
/// 图层始终在设备空间（Skia `saveLayer`）；裁剪轮廓在 `push` 时的局部坐标里：
/// `transform` 给出时裁剪的圆角矩形位于裁剪自身的局部坐标，经仿射 `[a, b, c, d, e, f]`
/// （CSS px，与 CSS `matrix()` 同序）映射到当前坐标系；`xf` 再把「当前坐标系 CSS px × DPR」
/// 映射到设备像素（变换分组的矩阵，没有分组时为单位矩阵）。
pub(crate) fn composite(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    opacity: f64,
    clip: Option<(Bounds, Radii)>,
    transform: Option<[f64; 6]>,
    xf: Transform,
) {
    if !opacity.is_finite() || opacity <= 0. {
        return;
    }
    let mask = if let Some((bounds, radii)) = clip {
        let mut path = aaa::Path::new();
        // 轴对齐裁剪直接在设备坐标构造轮廓；带仿射的裁剪在局部 CSS 坐标构造，整体映射。
        // 外面再乘变换分组的 `xf`。
        let (scale, device) = match transform {
            None => (dpr, xf),
            Some([a, b, c, d, e, f]) => {
                let px = |v: f64| (v * dpr) as f32;
                (
                    1.,
                    xf.pre_concat(Transform::from_row(
                        px(a),
                        px(b),
                        px(c),
                        px(d),
                        px(e),
                        px(f),
                    )),
                )
            }
        };
        if !contour(&mut path, scale, bounds, radii) {
            return;
        }
        let Some(mut mask) = Mask::new(surface.width(), surface.height()) else {
            return;
        };
        // `SkRasterClip::op(path)` → `SkAAClip::setPath`：裁剪路径先经当前矩阵映射，覆盖率经 AAA（forceRLE）生成。
        let coverage = aaa::clip_coverage(&path, device, surface.width(), surface.height());
        mask.data_mut().copy_from_slice(&coverage);
        Some(mask)
    } else {
        None
    };
    let alpha = (opacity.min(1.) * 255.).round() as u32;
    if alpha == 0 {
        return;
    }
    if alpha < 255 && surface.width() == child.width() && surface.height() == child.height() {
        blend_layer(surface, child, alpha, mask.as_ref());
        return;
    }
    let paint = PixmapPaint {
        opacity: opacity.min(1.) as f32,
        ..Default::default()
    };
    surface.draw_pixmap(
        0,
        0,
        child.as_ref(),
        &paint,
        Transform::identity(),
        mask.as_ref(),
    );
}

/// fl-display/2 `push_path`：把视口 CSS px 中的路径映射到设备像素，用抗锯齿蒙版裁剪子图层。
/// 空路径或退化路径不可见，整层丢弃。`xf` 是变换分组的「CSS px × DPR → 设备像素」矩阵，
/// 路径在 `push_path` 时的局部坐标里，蒙版按变换后的路径生成。
pub(crate) fn composite_path(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    rule: fl_engine::frame::FillRule,
    path: &[fl_engine::frame::PathVerb],
    antialias: bool,
    xf: Transform,
) {
    use fl_engine::frame::{FillRule as Rule, PathVerb};
    let px = |[x, y]: [f64; 2]| ((x * dpr) as f32, (y * dpr) as f32);
    let mut builder = PathBuilder::new();
    for verb in path {
        match *verb {
            PathVerb::Move { to } => {
                let (x, y) = px(to);
                builder.move_to(x, y);
            }
            PathVerb::Line { to } => {
                let (x, y) = px(to);
                builder.line_to(x, y);
            }
            PathVerb::Quad { ctrl, to } => {
                let ((cx, cy), (x, y)) = (px(ctrl), px(to));
                builder.quad_to(cx, cy, x, y);
            }
            PathVerb::Cubic { ctrl: [a, b], to } => {
                let ((ax, ay), (bx, by), (x, y)) = (px(a), px(b), px(to));
                builder.cubic_to(ax, ay, bx, by, x, y);
            }
            PathVerb::Close => builder.close(),
        }
    }
    let Some(path) = builder.finish() else { return };
    let Some(mut mask) = Mask::new(surface.width(), surface.height()) else {
        return;
    };
    let fill = match rule {
        Rule::Nonzero => FillRule::Winding,
        Rule::Evenodd => FillRule::EvenOdd,
    };
    mask.fill_path(&path, fill, antialias, xf);
    surface.draw_pixmap(
        0,
        0,
        child.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        Some(&mask),
    );
}

/// fl-display/2 `push_outside`：只保留圆角矩形之外的部分（Skia `ClipOp::kDifference`，抗锯齿）。
/// 圆角矩形为空时不裁剪。`xf` 同 [`composite_path`]。
pub(crate) fn composite_outside(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    xf: Transform,
) {
    let mut builder = PathBuilder::new();
    let mask = if contour(&mut builder, dpr, bounds, radii) {
        builder.finish().and_then(|path| {
            let mut mask = Mask::new(surface.width(), surface.height())?;
            mask.fill_path(&path, FillRule::Winding, true, xf);
            mask.invert();
            Some(mask)
        })
    } else {
        None
    };
    surface.draw_pixmap(
        0,
        0,
        child.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        mask.as_ref(),
    );
}

/// fl-display/2 `stroke`：沿圆角矩形轮廓描边。轮廓与 `contour` 相同，从左上角圆弧之后的
/// 上沿起点顺时针一周（Skia `addRRect(rrect, kCW, 0)`），虚线从起点按相位 0 展开。
/// `xf` 同 [`composite_path`]：在局部坐标描边后整体变换（Skia 在画布矩阵下描边）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_round_rect(
    surface: &mut Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    width: f64,
    color: [u8; 4],
    dash: Option<[f64; 2]>,
    round_cap: bool,
    xf: Transform,
) {
    if color[3] == 0 || !width.is_finite() || width <= 0. {
        return;
    }
    let mut builder = PathBuilder::new();
    if !contour(&mut builder, dpr, bounds, radii) {
        return;
    }
    let Some(mut path) = builder.finish() else {
        return;
    };
    if let Some([on, off]) = dash {
        let intervals = vec![(on * dpr) as f32, (off * dpr) as f32];
        let Some(effect) = tiny_skia::StrokeDash::new(intervals, 0.) else {
            return;
        };
        let Some(dashed) = path.dash(&effect, 1.) else {
            return;
        };
        path = dashed;
    }
    let stroke = tiny_skia::Stroke {
        width: (width * dpr) as f32,
        line_cap: if round_cap {
            tiny_skia::LineCap::Round
        } else {
            tiny_skia::LineCap::Butt
        },
        ..Default::default()
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    surface.stroke_path(&path, &paint, &stroke, xf, None);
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
            Transform::identity(),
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
            Transform::identity(),
        );
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            Some(([2., 2., 28., 28.], [[10., 10.]; 4])),
            None,
            Transform::identity(),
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
        composite(
            &mut surface,
            &child,
            1.,
            0.5,
            None,
            None,
            Transform::identity(),
        );
        assert_eq!(surface.data(), &[136, 59, 77, 255, 0, 0, 64, 64]);
    }

    #[test]
    fn fractional_coverage_preserves_premultiplication() {
        for alpha in 0..=256 {
            let mut dst = [0; 4];
            blend_coverage(&mut dst, [255, 0, 0, 255], alpha);
            assert_eq!(dst[0], dst[3]);
        }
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
            Transform::identity(),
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
            None,
            Transform::identity(),
        );
        composite(
            &mut surface,
            &child,
            1.,
            0.,
            None,
            None,
            Transform::identity(),
        );
        assert!(surface.pixels().iter().all(|p| p.alpha() == 0));
        composite(
            &mut surface,
            &child,
            1.,
            1.,
            None,
            None,
            Transform::identity(),
        );
        assert_eq!(surface.data(), child.data());
    }
}
