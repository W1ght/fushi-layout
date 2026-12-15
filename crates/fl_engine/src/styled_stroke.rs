//! Blink 的点线 / 虚线描边：`StyledStrokeData`（`SetupPaint` / `SetupPaintDashPathEffect` /
//! `DashEffectFromStrokeStyle`）与 `box_border_painter.cc` 的直边画法（`DrawLineWithStyle`、
//! `EnforceDotsAtEndpoints`、`DrawDashedOrDottedBoxSide`），落到 `fl_aaa::dash` 的
//! `SkDashPathEffect` 与 `fl_aaa::draw` 的 `drawLine` / `drawPath`。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/platform/graphics/styled_stroke_data.cc`：`SelectBestDashGap`、
//!   `DashLengthRatio` / `DashGapRatio`、`DashEffectFromStrokeStyle`（细点线按虚线、粗点线为
//!   零长实段 + 圆头、两段时按比例缩放、闭合路径多一个间隔）、`SetupPaint`、`StrokeIsDashed`；
//! - `third_party/blink/renderer/core/paint/box_border_painter.cc`：`EnforceDotsAtEndpoints`
//!   （按 `path_length % 4` / `% 6` 显式画首尾点）、`DrawLineWithStyle`（奇数宽度 +0.5、粗点线
//!   端点内收半个线宽）、`DrawDashedOrDottedBoxSide`（中线 `x1 + thickness / 2` 整数除法）；
//! - `third_party/blink/renderer/platform/graphics/graphics_context.cc`：`DrawLine` →
//!   `drawLine`、`DrawRect` → `drawRect`、`StrokePath` → `drawPath`；
//! - `cc/paint/path_effect.cc`：`PathEffect::MakeDash` → `SkDashPathEffect::Make(intervals, phase)`。
//!
//! fl-display/2 的 `stroke` 命令（`addRRect(kCW, 0)` 路径、相位 0、`dash` 与 `round_cap`）由
//! `layers::stroke_round_rect` 交给 `stroke_rrect` 画。直边点线 / 虚线由 frame 端的
//! border_line 展开成填充命令；`draw_dashed_or_dotted_box_side` 等直边入口目前只在测试里调用。
#![cfg_attr(not(test), allow(dead_code))]

use fl_aaa::{
    self,
    dash::Dash,
    draw::{Paint, RasterClip},
    stroke::{Cap, StrokeStyle as Stroke},
    RRect,
};
use tiny_skia::{Pixmap, Transform};

/// Blink `StrokeStyle`（边框只用到实线、点线、虚线）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum StrokeStyle {
    Solid,
    Dotted,
    Dashed,
}

/// `StyledStrokeData::GeometryInfo`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct GeometryInfo {
    pub(crate) path_length: i32,
    pub(crate) dash_thickness: i32,
    pub(crate) closed_path: bool,
}

/// `DashDescription`：一对间隔与端帽。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DashDescription {
    pub(crate) intervals: [f32; 2],
    pub(crate) cap: Cap,
}

/// `SelectBestDashGap`：取使间隔最接近期望值的段数，再按段数均分剩余长度。
fn select_best_dash_gap(
    stroke_length: f32,
    dash_length: f32,
    gap_length: f32,
    closed_path: bool,
) -> f32 {
    let available_length = if closed_path {
        stroke_length
    } else {
        stroke_length + gap_length
    };
    let min_num_dashes = (available_length / (dash_length + gap_length)).floor();
    let max_num_dashes = min_num_dashes + 1.;
    let min_num_gaps = if closed_path {
        min_num_dashes
    } else {
        min_num_dashes - 1.
    };
    let max_num_gaps = if closed_path {
        max_num_dashes
    } else {
        max_num_dashes - 1.
    };
    let min_gap = (stroke_length - min_num_dashes * dash_length) / min_num_gaps;
    let max_gap = (stroke_length - max_num_dashes * dash_length) / max_num_gaps;
    if max_gap <= 0. || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() {
        min_gap
    } else {
        max_gap
    }
}

/// `DashLengthRatio`。
fn dash_length_ratio(thickness: f32) -> f32 {
    if thickness >= 3. {
        2.
    } else {
        3.
    }
}

/// `DashGapRatio`。
fn dash_gap_ratio(thickness: f32) -> f32 {
    if thickness >= 3. {
        1.
    } else {
        2.
    }
}

/// `StyledStrokeData::StrokeIsDashed`：虚线，或不超过 3 的细点线（按方形虚线画）。
pub(crate) fn stroke_is_dashed(width: f32, style: StrokeStyle) -> bool {
    style == StrokeStyle::Dashed || (style == StrokeStyle::Dotted && width <= 3.)
}

/// `DashEffectFromStrokeStyle`。
pub(crate) fn dash_effect(
    style: StrokeStyle,
    thickness: f32,
    info: GeometryInfo,
) -> Option<DashDescription> {
    let dash_width = if info.dash_thickness != 0 {
        info.dash_thickness as f32
    } else {
        thickness
    };
    let path_length = info.path_length as f32;
    if stroke_is_dashed(dash_width, style) {
        let mut dash_length = dash_width;
        let mut gap_length = dash_length;
        if style == StrokeStyle::Dashed {
            dash_length *= dash_length_ratio(dash_width);
            gap_length *= dash_gap_ratio(dash_width);
        }
        if path_length <= dash_length * 2. {
            // 放不下虚线。
            return None;
        }
        let mut two_dashes_with_gap_length = 2. * dash_length + gap_length;
        if info.closed_path {
            two_dashes_with_gap_length += gap_length;
        }
        if path_length <= two_dashes_with_gap_length {
            // 恰好两段，按比例缩放。
            let multiplier = path_length / two_dashes_with_gap_length;
            return Some(DashDescription {
                intervals: [dash_length * multiplier, gap_length * multiplier],
                cap: Cap::Butt,
            });
        }
        let mut gap = gap_length;
        if style == StrokeStyle::Dashed {
            gap = select_best_dash_gap(path_length, dash_length, gap_length, info.closed_path);
        }
        return Some(DashDescription {
            intervals: [dash_length, gap],
            cap: Cap::Butt,
        });
    }
    if style == StrokeStyle::Dotted {
        // 调整间隔，让圆点尽量等距。
        let per_dot_length = dash_width * 2.;
        if path_length < per_dot_length {
            // 放不下两个点：间隔比长度还大，只画一个。
            return Some(DashDescription {
                intervals: [0., per_dot_length],
                cap: Cap::Round,
            });
        }
        // ε 保证末端有完整的点，即使它稍稍落在端点之内。
        const EPSILON: f32 = 1.0e-2;
        let gap = select_best_dash_gap(path_length, dash_width, dash_width, info.closed_path);
        return Some(DashDescription {
            intervals: [0., gap + dash_width - EPSILON],
            cap: Cap::Round,
        });
    }
    None
}

/// `StyledStrokeData::SetupPaint(flags, info)`：描边、线宽、默认端帽与接合、斜接上限 4，再
/// `SetupPaintDashPathEffect`（`PathEffect::MakeDash(intervals, 2, 0)` 并改端帽）。
pub(crate) fn setup_paint(
    style: StrokeStyle,
    thickness: f32,
    color: [u8; 4],
    info: GeometryInfo,
) -> Paint {
    let mut stroke = Stroke::new(thickness);
    let mut path_effect = None;
    if let Some(dash) = dash_effect(style, thickness, info) {
        path_effect = Dash::new(&dash.intervals, 0.);
        stroke.cap = dash.cap;
    }
    Paint {
        color,
        stroke: Some(stroke),
        path_effect,
    }
}

/// `GraphicsContext::DrawRect(SkRect, fill_flags)`：首尾点（整数矩形，抗锯齿与否结果相同）。
fn draw_dot(surface: &mut Pixmap, clip: &RasterClip, rect: [f32; 4], color: [u8; 4]) {
    let paint = Paint::solid(color, None);
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_rect(
        surface.data_mut(),
        clip,
        rect,
        &paint,
        Transform::identity(),
    );
}

/// `EnforceDotsAtEndpoints`：细点线（宽度不超过 3）的长度不是宽度的奇数倍时，显式画首、尾点，
/// 并把线段起止点移到第二个点上。整数宽度的 `width / 2` 为整数除法。
#[allow(clippy::too_many_arguments)]
fn enforce_dots_at_endpoints(
    surface: &mut Pixmap,
    clip: &RasterClip,
    p1: &mut (f32, f32),
    p2: &mut (f32, f32),
    path_length: i32,
    width: i32,
    color: [u8; 4],
    vertical: bool,
) {
    let mod_4 = path_length % 4;
    let mod_6 = path_length % 6;
    let mut use_start_dot = false;
    let mut start_dot_growth = 0;
    let mut start_line_offset = 0;
    let mut use_end_dot = false;
    let mut end_dot_growth = 0;
    if (width == 1 && path_length % 2 == 0) || (width == 3 && mod_6 == 0) {
        // 首点加宽一个像素。
        use_start_dot = true;
        start_dot_growth = 1;
        start_line_offset = 1;
    }
    if (width == 2 && (mod_4 == 0 || mod_4 == 1)) || (width == 3 && (mod_6 == 1 || mod_6 == 2)) {
        // 首个间隔少一个像素。
        use_start_dot = true;
        start_line_offset = -1;
    }
    if (width == 2 && mod_4 == 0) || (width == 3 && mod_6 == 1) {
        // 末个间隔少一个像素。
        use_end_dot = true;
    }
    if (width == 2 && mod_4 == 3) || (width == 3 && (mod_6 == 4 || mod_6 == 5)) {
        // 首个间隔多一个像素。
        use_start_dot = true;
        start_line_offset = 1;
    }
    if width == 3 && mod_6 == 5 {
        // 末个间隔多一个像素，末点大小不变。
        use_end_dot = true;
    } else if width == 3 && mod_6 == 0 {
        // 末个间隔与末点各多一个像素。
        use_end_dot = true;
        end_dot_growth = 1;
    }
    let half = (width / 2) as f32;
    let w = width as f32;
    if use_start_dot {
        let rect = if vertical {
            let r = [
                p1.0 - half,
                p1.1,
                p1.0 + w - half,
                p1.1 + w + start_dot_growth as f32,
            ];
            p1.1 += (2 * width + start_line_offset) as f32;
            r
        } else {
            let r = [
                p1.0,
                p1.1 - half,
                p1.0 + w + start_dot_growth as f32,
                p1.1 + w - half,
            ];
            p1.0 += (2 * width + start_line_offset) as f32;
            r
        };
        draw_dot(surface, clip, rect, color);
    }
    if use_end_dot {
        let rect = if vertical {
            let r = [
                p2.0 - half,
                p2.1 - w - end_dot_growth as f32,
                p2.0 + w - half,
                p2.1,
            ];
            // 在最后一个点之前停下。
            p2.1 -= (width + end_dot_growth + 1) as f32;
            r
        } else {
            let r = [
                p2.0 - w - end_dot_growth as f32,
                p2.1 - half,
                p2.0,
                p2.1 + w - half,
            ];
            p2.0 -= (width + end_dot_growth + 1) as f32;
            r
        };
        draw_dot(surface, clip, rect, color);
    }
}

/// `DrawLineWithStyle`：水平或竖直的点线 / 虚线（设备像素，CTM 为单位阵）。
pub(crate) fn draw_line_with_style(
    surface: &mut Pixmap,
    clip: &RasterClip,
    point1: (i32, i32),
    point2: (i32, i32),
    style: StrokeStyle,
    thickness: f32,
    color: [u8; 4],
) {
    let vertical = point1.0 == point2.0;
    // roundf：半数远离零。
    let width = thickness.round() as i32;
    // 横竖线的长度就是两个分量之和。
    let length = (point2.0 - point1.0).wrapping_add(point2.1 - point1.1);
    let paint = setup_paint(
        style,
        thickness,
        color,
        GeometryInfo {
            path_length: length,
            dash_thickness: width,
            closed_path: false,
        },
    );
    let mut p1 = (point1.0 as f32, point1.1 as f32);
    let mut p2 = (point2.0 as f32, point2.1 as f32);
    if style == StrokeStyle::Dotted {
        if stroke_is_dashed(width as f32, style) {
            // 长度不是宽度的奇数倍时显式补齐首尾点。
            enforce_dots_at_endpoints(
                surface, clip, &mut p1, &mut p2, length, width, color, vertical,
            );
        } else {
            // 粗点线是零长实段加圆头：端帽会越过端点，起止点各内收半个线宽。
            let half = width as f32 / 2.;
            if vertical {
                p1.1 += half;
                p2.1 -= half;
            } else {
                p1.0 += half;
                p2.0 -= half;
            }
        }
    }
    // 奇数宽度：中线取整少了 0.5，补回。
    if width % 2 != 0 {
        if vertical {
            p1.0 += 0.5;
            p2.0 += 0.5;
        } else {
            p1.1 += 0.5;
            p2.1 += 0.5;
        }
    }
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_line(
        surface.data_mut(),
        clip,
        p1,
        p2,
        &paint,
        Transform::identity(),
    );
}

/// 边框的哪一侧（`BoxSide`）。直边入口目前只有测试调用（只用到上边），其余变体保留给
/// 绘制端展开直边点线 / 虚线时使用。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub(crate) enum BoxSide {
    Top,
    Right,
    Bottom,
    Left,
}

/// `DrawDashedOrDottedBoxSide`：中线取 `x1 / y1 + thickness / 2`（整数除法）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_dashed_or_dotted_box_side(
    surface: &mut Pixmap,
    clip: &RasterClip,
    (x1, y1, x2, y2): (i32, i32, i32, i32),
    side: BoxSide,
    color: [u8; 4],
    thickness: i32,
    dashed: bool,
) {
    let style = if dashed {
        StrokeStyle::Dashed
    } else {
        StrokeStyle::Dotted
    };
    match side {
        BoxSide::Top | BoxSide::Bottom => {
            let mid_y = y1 + thickness / 2;
            draw_line_with_style(
                surface,
                clip,
                (x1, mid_y),
                (x2, mid_y),
                style,
                thickness as f32,
                color,
            );
        }
        BoxSide::Right | BoxSide::Left => {
            let mid_x = x1 + thickness / 2;
            draw_line_with_style(
                surface,
                clip,
                (mid_x, y1),
                (mid_x, y2),
                style,
                thickness as f32,
                color,
            );
        }
    }
}

/// fl-display/2 的 `stroke` 命令（swarm/borders2）：沿 `addRRect(rrect, kCW, 0)` 的轮廓描边，
/// 线宽 `width`，`dash` 为相位 0 的一对间隔，`round_cap` 为圆头（零长实段画成圆点）。
/// 输入为 CSS px；按 Blink 的设备像素约定乘回 DPR（Blink 的 `DrawDashedDottedBoxSideFromPath`
/// 在设备像素里求路径长度与间隔），再以 `xf`（变换分组的「CSS px × DPR → 设备像素」矩阵，
/// 没有分组时为单位矩阵）为 CTM 绘制。
#[allow(clippy::too_many_arguments)]
pub(crate) fn stroke_rrect(
    surface: &mut Pixmap,
    clip: &RasterClip,
    dpr: f64,
    rect: [f64; 4],
    radii: [[f64; 2]; 4],
    width: f64,
    color: [u8; 4],
    dash: Option<[f64; 2]>,
    round_cap: bool,
    xf: Transform,
) {
    if color[3] == 0 {
        return;
    }
    let s = |v: f64| (v * dpr) as f32;
    let [x, y, w, h] = rect;
    let ltrb = [s(x), s(y), s(x + w), s(y + h)];
    let rr = RRect::new(ltrb, radii.map(|[a, b]| [s(a), s(b)]));
    let mut path = fl_aaa::Path::new();
    path.add_rrect(&rr, 0);
    let mut stroke = Stroke::new(s(width));
    if round_cap {
        stroke.cap = Cap::Round;
    }
    let paint = Paint {
        color,
        stroke: Some(stroke),
        path_effect: dash.and_then(|[on, off]| Dash::new(&[s(on), s(off)], 0.)),
    };
    // 裁剪按同一 surface 的尺寸构造，fl_aaa 的缓冲长度检查恒通过。
    let _ = fl_aaa::draw::draw_path(
        surface.data_mut(),
        clip,
        &path,
        fl_aaa::FillType::WINDING,
        &paint,
        xf,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(path_length: i32, dash_thickness: i32, closed_path: bool) -> GeometryInfo {
        GeometryInfo {
            path_length,
            dash_thickness,
            closed_path,
        }
    }

    #[test]
    fn dashed_gap_spreads_the_remainder() {
        // 宽 2：实段 6、期望间隔 4；长 40 → 4 段时间隔 (40 − 24)/3 = 5.33，5 段时 (40 − 30)/4 = 2.5；
        // |5.33 − 4| = 1.33 < |2.5 − 4| = 1.5，取 5.33。
        let d = dash_effect(StrokeStyle::Dashed, 2., info(40, 2, false)).unwrap();
        assert_eq!(d.cap, Cap::Butt);
        assert_eq!(d.intervals[0], 6.);
        assert!((d.intervals[1] - 16. / 3.).abs() < 1e-6);
        // 太短放不下：≤ 两个实段。
        assert_eq!(
            dash_effect(StrokeStyle::Dashed, 2., info(12, 2, false)),
            None
        );
        // 恰好两段：按比例缩放（长 14，2·6 + 4 = 16）。
        let d = dash_effect(StrokeStyle::Dashed, 2., info(14, 2, false)).unwrap();
        assert!((d.intervals[0] - 6. * 14. / 16.).abs() < 1e-6);
    }

    #[test]
    fn thin_dots_are_square_dashes_and_thick_dots_are_round() {
        let d = dash_effect(StrokeStyle::Dotted, 2., info(20, 2, false)).unwrap();
        assert_eq!(d.cap, Cap::Butt);
        assert_eq!(d.intervals, [2., 2.]);
        let d = dash_effect(StrokeStyle::Dotted, 6., info(60, 6, false)).unwrap();
        assert_eq!(d.cap, Cap::Round);
        assert_eq!(d.intervals[0], 0.);
        // 只放得下一个点。
        let d = dash_effect(StrokeStyle::Dotted, 6., info(10, 6, false)).unwrap();
        assert_eq!(d.intervals, [0., 12.]);
        assert_eq!(
            dash_effect(StrokeStyle::Solid, 2., info(20, 2, false)),
            None
        );
    }

    #[test]
    fn one_pixel_dotted_line_alternates_pixels_with_enforced_end_dots() {
        // 1px 点线，长 10（偶数）：首点加宽到 2 像素，其后逐像素交替。
        let mut s = Pixmap::new(12, 3).unwrap();
        let clip = RasterClip::device(12, 3);
        draw_line_with_style(
            &mut s,
            &clip,
            (0, 1),
            (10, 1),
            StrokeStyle::Dotted,
            1.,
            [0, 0, 0, 255],
        );
        let a = |x| s.pixel(x, 1).unwrap().alpha();
        assert_eq!(a(0), 255);
        assert_eq!(a(1), 255);
        assert_eq!(a(2), 0);
        assert_eq!(a(3), 255);
        assert_eq!(a(4), 0);
        // 线在中线 y = 1.5：上下一行不画。
        assert_eq!(s.pixel(5, 0).unwrap().alpha(), 0);
        assert_eq!(s.pixel(5, 2).unwrap().alpha(), 0);
    }

    #[test]
    fn dashed_box_side_uses_the_dash_path_effect() {
        // 宽 3 的上边虚线：实段 6、间隔 3 附近，首段从 x = 0 开始。
        let mut s = Pixmap::new(40, 6).unwrap();
        let clip = RasterClip::device(40, 6);
        draw_dashed_or_dotted_box_side(
            &mut s,
            &clip,
            (0, 0, 40, 3),
            BoxSide::Top,
            [0, 0, 0, 255],
            3,
            true,
        );
        let a = |x| s.pixel(x, 1).unwrap().alpha();
        assert_eq!(a(0), 255);
        assert_eq!(a(5), 255);
        assert_eq!(a(6), 0);
        assert_eq!(s.pixel(3, 3).unwrap().alpha(), 0);
    }

    #[test]
    fn thick_dotted_rrect_stroke_draws_round_dots() {
        // borders2 `stroke`：圆头、零长实段 → 圆点；点之间留白。
        let mut s = Pixmap::new(60, 30).unwrap();
        let clip = RasterClip::device(60, 30);
        stroke_rrect(
            &mut s,
            &clip,
            1.,
            [5., 5., 50., 20.],
            [[0.; 2]; 4],
            6.,
            [0, 0, 0, 255],
            Some([0., 12.]),
            true,
            Transform::identity(),
        );
        // 起点 (5, 5) 处是一个直径 6 的圆点。
        assert_eq!(s.pixel(5, 5).unwrap().alpha(), 255);
        // 两个点之间（x = 11）没有墨。
        assert_eq!(s.pixel(11, 5).unwrap().alpha(), 0);
        // 下一个点在 x = 17。
        assert_eq!(s.pixel(17, 5).unwrap().alpha(), 255);
    }
}
