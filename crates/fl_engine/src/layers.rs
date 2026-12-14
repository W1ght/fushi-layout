//! CPU 端的圆角边框、溢出裁剪与图层合成。输入坐标、圆角和边框宽度均为 CSS px。
use crate::aaa;
use fl_engine::style::inset_radii;
use tiny_skia::{FillRule, Mask, Pixmap, PixmapPaint, Transform};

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

/// 裁剪轮廓的构造尺度与映射到设备坐标的矩阵：轴对齐裁剪直接按 `dpr` 在设备坐标构造轮廓；
/// 带仿射 `[a, b, c, d, e, f]`（CSS px）的裁剪在局部 CSS 坐标构造，整体经仿射再乘 `dpr` 映射。
fn clip_space(dpr: f64, transform: Option<[f64; 6]>) -> (f64, Transform) {
    match transform {
        None => (dpr, Transform::identity()),
        Some([a, b, c, d, e, f]) => {
            let px = |v: f64| (v * dpr) as f32;
            (
                1.,
                Transform::from_row(px(a), px(b), px(c), px(d), px(e), px(f)),
            )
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
        // 外面再乘变换分组的 `xf`（设备矩阵 = xf·S(dpr)·A）。
        let (scale, clip_device) = clip_space(dpr, transform);
        let device = xf.pre_concat(clip_device);
        if !contour(&mut path, scale, bounds, radii) {
            return;
        }
        let Some(mask) = clip_mask(surface, &path, device, aaa::FillType::WINDING) else {
            return;
        };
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

/// `SkRasterClip::op(path)` → `SkAAClip::setPath`：裁剪路径先经当前矩阵 `transform` 映射到设备坐标，
/// 覆盖率经 AAA（forceRLE）生成。
fn clip_mask(
    surface: &Pixmap,
    path: &aaa::Path,
    transform: Transform,
    fill: aaa::FillType,
) -> Option<Mask> {
    let mut mask = Mask::new(surface.width(), surface.height())?;
    let coverage = aaa::clip_coverage(path, transform, fill, surface.width(), surface.height());
    mask.data_mut().copy_from_slice(&coverage);
    Some(mask)
}

/// fl-display/2 `push_path`：把视口 CSS px 中的路径映射到设备像素，用蒙版裁剪子图层。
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
    let mut dev = aaa::Path::new();
    for verb in path {
        match *verb {
            PathVerb::Move { to } => {
                let (x, y) = px(to);
                dev.move_to(x, y);
            }
            PathVerb::Line { to } => {
                let (x, y) = px(to);
                dev.line_to(x, y);
            }
            PathVerb::Quad { ctrl, to } => {
                let ((cx, cy), (x, y)) = (px(ctrl), px(to));
                dev.quad_to(cx, cy, x, y);
            }
            PathVerb::Cubic { ctrl: [a, b], to } => {
                let ((ax, ay), (bx, by), (x, y)) = (px(a), px(b), px(to));
                dev.cubic_to(ax, ay, bx, by, x, y);
            }
            PathVerb::Close => dev.close(),
        }
    }
    let fill = match rule {
        Rule::Nonzero => aaa::FillType::WINDING,
        Rule::Evenodd => aaa::FillType::EVEN_ODD,
    };
    let mask = if antialias {
        clip_mask(surface, &dev, xf, fill)
    } else {
        // 非抗锯齿裁剪走 `SkScan::FillPath`，AAA 没有对应移植（见 aaa.rs 头注释「未移植」）；
        // tiny-skia 的非抗锯齿扫描即该函数的移植，这里沿用。
        dev.to_tiny().and_then(|tiny| {
            let mut mask = Mask::new(surface.width(), surface.height())?;
            let rule = if fill.even_odd {
                FillRule::EvenOdd
            } else {
                FillRule::Winding
            };
            mask.fill_path(&tiny, rule, false, xf);
            Some(mask)
        })
    };
    let Some(mask) = mask else { return };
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
/// `SkRasterClip::op(path, kDifference)` 先按非零环绕生成路径的 AA 裁剪，再与整幅裁剪做差
/// （`SkAAClip` 的 difference：`a · (255 − b)`，整幅时 a = 255），即覆盖率取反。
/// 圆角矩形为空时不裁剪。`transform` 是裁剪自身的仿射（同 [`composite`]），`xf` 同
/// [`composite_path`]；设备矩阵为 `xf·S(dpr)·A`。
pub(crate) fn composite_outside(
    surface: &mut Pixmap,
    child: &Pixmap,
    dpr: f64,
    bounds: Bounds,
    radii: Radii,
    transform: Option<[f64; 6]>,
    xf: Transform,
) {
    let mut path = aaa::Path::new();
    let (scale, clip_device) = clip_space(dpr, transform);
    let device = xf.pre_concat(clip_device);
    let mask = if contour(&mut path, scale, bounds, radii) {
        clip_mask(surface, &path, device, aaa::FillType::WINDING).map(|mut mask| {
            mask.invert();
            mask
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
///
/// Skia 的描边是 `SkDashPath` → `SkStroke` 得到填充路径，再以非零环绕抗锯齿填充（`drawDevPath`
/// → AAA）。AAA 没有描边实现：虚线与描边几何沿用 tiny-skia 对 `SkDashPath` / `SkStroke` 的移植
/// （tiny-skia 无圆锥曲线，轮廓的圆锥先按 `SkAutoConicToQuads` 拆成二次曲线），得到的描边路径
/// 交给 AAA 填充，与其他路径填充走同一光栅器。
/// `xf` 同 [`composite_path`]：在局部坐标描边后整体变换（Skia 在画布矩阵下描边，
/// 描边精度按 `SkStrokeRec::setResScale(matrix)` 随矩阵缩放）。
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
    let mut outline = aaa::Path::new();
    if !contour(&mut outline, dpr, bounds, radii) {
        return;
    }
    let Some(mut path) = outline.to_tiny() else {
        return;
    };
    // 与 tiny-skia `stroke_path` / Skia 一致：虚线与描边的曲线细分精度按矩阵缩放。
    let res_scale = tiny_skia::PathStroker::compute_resolution_scale(&xf);
    if let Some([on, off]) = dash {
        let intervals = vec![(on * dpr) as f32, (off * dpr) as f32];
        let Some(effect) = tiny_skia::StrokeDash::new(intervals, 0.) else {
            return;
        };
        let Some(dashed) = path.dash(&effect, res_scale) else {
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
    let Some(filled) = path.stroke(&stroke, res_scale) else {
        return;
    };
    aaa::fill_path_rgba(
        surface,
        &aaa::Path::from_tiny(&filled),
        aaa::FillType::WINDING,
        xf,
        color,
    );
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
        // 四条内沿同为半像素覆盖，结果相同；整幅与真实 Skia 的对照见 `fractional_dpr_ring_matches_skia`。
        assert_eq!(channel(4, 10), 135);
    }

    /// 与真实 Skia 的 `drawDRRect`（奇偶环、抗锯齿）逐像素对照。
    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn fractional_dpr_ring_matches_skia() {
        use skia_safe::{surfaces, AlphaType, Color, ColorType, ImageInfo, Paint, RRect, Rect};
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
        // 画布必须是 N32（Windows 上为 BGRA）：Skia 只在 N32 目标上选 `SkARGB32_*_Blitter`，
        // 其他颜色类型走光栅管线，混合舍入不同。读回时再转成 RGBA。
        let n32 = ImageInfo::new_n32((12, 12), AlphaType::Premul, None);
        let mut surface = surfaces::raster(&n32, None, None).unwrap();
        let info = ImageInfo::new((12, 12), ColorType::RGBA8888, AlphaType::Premul, None);
        let sk = surface.canvas();
        sk.clear(Color::WHITE);
        let mut paint = Paint::default();
        paint
            .set_anti_alias(true)
            .set_color(Color::from_rgb(17, 17, 17));
        sk.draw_drrect(
            RRect::new_rect(Rect::new(0., 0., 10.5, 12.)),
            RRect::new_rect(Rect::new(1.5, 1.5, 9., 10.5)),
            &paint,
        );
        let mut skia = vec![0_u8; 12 * 12 * 4];
        assert!(sk.read_pixels(&info, &mut skia, 48, (0, 0)));
        assert_eq!(canvas.data(), &skia[..]);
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
