//! frame 端的 Blink 绘制判断，写进 fl-display/2 的可选字段，两个绘制端只读字段、不再从命令序列反推：
//!
//! - 背景 `box` 的 `bleed`：`BoxDecorationData::ComputeBleedAvoidance`（渗色规避）。
//! - `push` 的 `fold`：cc `PaintOpBuffer::PlaybackFoldingIterator` 的单次绘制 alpha 折叠。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/core/paint/box_decoration_data.{h,cc}`：`ComputeBleedAvoidance`、
//!   `BorderObscuresBackgroundEdge`、`ComputeShouldPaintBackground`（背景转交给视图时不画）；
//! - `third_party/blink/renderer/core/style/border_edge.cc`：`EffectiveStyle`（宽度不足 3 的双线、
//!   不超过 1 的 groove / ridge 按实线）、`ObscuresBackgroundEdge`（存在、颜色不透明、非 hidden、
//!   非点线 / 虚线；宽度不参与判断，零宽边看颜色）；
//! - `third_party/blink/renderer/core/paint/box_painter_base.cc`：
//!   `BackgroundContouredRectAdjustedForBleedAvoidance`（内缩 `UsedWidth` 的 1/2，有双线边时 1/6）；
//! - `cc/paint/paint_op_buffer.cc`：`PlaybackFoldingIterator::FindNextOp`（`SaveLayerAlphaOp` +
//!   恰一个可折叠的绘制 op + `RestoreOp`）。
use crate::frame::BorderLine;
use crate::frame::{Command, Radii};
use crate::pixel_snap;

type Bounds = [f64; 4];

/// Blink `EBorderStyle`（边框一侧的线型）。`none` 与 `hidden` 宽度都为 0，但 `hidden` 不遮住背景。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeStyle {
    None,
    Hidden,
    Line(BorderLine),
}

/// `BorderEdge`：一侧边框的 CSS 宽度、颜色（已解析 currentColor）与线型。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BleedEdge {
    pub width: f64,
    pub color: [u8; 4],
    pub style: EdgeStyle,
}

/// `ComputeBleedAvoidance` 的输入。
#[derive(Clone, Copy, Debug)]
pub struct BleedInput {
    /// `should_paint_background_`：有背景色（或背景图）且不转交给视图。
    pub paint_background: bool,
    /// `layout_box_.IsDocumentElement()`。
    pub document_element: bool,
    /// `should_paint_border_`：非折叠边框，且至少一侧有宽度、可见线型。
    pub paint_border: bool,
    /// `style_.HasBorderRadius()`。
    pub radii: Radii,
    /// 上、右、下、左。
    pub edges: [BleedEdge; 4],
}

/// `BackgroundBleedAvoidance`（`kBackgroundBleedClipOnly` 只来自 `BackgroundShouldAlwaysBeClipped`，
/// 这里没有需要它的盒；背景图片的 `kBackgroundBleedClipLayer` 分支见 [`bleed_avoidance`]）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BleedAvoidance {
    None,
    /// 背景按 `UsedWidth · fraction` 内缩。
    ShrinkBackground {
        fraction: f64,
    },
    ClipLayer,
}

/// `BorderEdge::EffectiveStyle`：宽度按设备像素（`ClampLineWidth`）判断。
fn effective_style(style: EdgeStyle, width: i32) -> EdgeStyle {
    match style {
        EdgeStyle::Line(line) => EdgeStyle::Line(line.effective(i64::from(width))),
        s => s,
    }
}

/// `BorderEdge::ObscuresBackgroundEdge`（所有边都 `is_present`）。宽度为 zoom 1 的
/// `ClampLineWidth`（CSS px，见 [`snapped_geometry`]）。
fn obscures_background_edge(edge: &BleedEdge) -> bool {
    let style = effective_style(edge.style, pixel_snap::device_border_width(edge.width, 1.));
    if edge.color[3] != 255 || style == EdgeStyle::Hidden {
        return false;
    }
    !matches!(
        style,
        EdgeStyle::Line(BorderLine::Dotted | BorderLine::Dashed)
    )
}

/// `BoxDecorationData::ComputeBleedAvoidance`。背景图片（渐变）的 `kBackgroundBleedClipLayer`
/// 分支（无边框、有圆角、背景图不遮住下层时）需要背景色盒之外的图层，不在这里给出。
pub fn bleed_avoidance(input: &BleedInput) -> BleedAvoidance {
    if !input.paint_background || input.document_element {
        return BleedAvoidance::None;
    }
    let has_radius = input.radii.iter().any(|c| c[0] != 0. || c[1] != 0.);
    if !input.paint_border || !has_radius {
        return BleedAvoidance::None;
    }
    if input.edges.iter().all(obscures_background_edge) {
        // BackgroundContouredRectAdjustedForBleedAvoidance：有双线边（按有效线型）时内缩 1/6。
        let double = input.edges.iter().any(|e| {
            effective_style(e.style, pixel_snap::device_border_width(e.width, 1.))
                == EdgeStyle::Line(BorderLine::Double)
        });
        let fraction = if double {
            f64::from(1.0_f32 / 6.)
        } else {
            f64::from(1.0_f32 / 2.)
        };
        return BleedAvoidance::ShrinkBackground { fraction };
    }
    BleedAvoidance::ClipLayer
}

/// `gfx::SizeF` 的钳制：不大于 `8·ε` 记 0。
fn clamp_size(v: f32) -> f32 {
    if v > 8. * f32::EPSILON {
        v
    } else {
        0.
    }
}

/// 盒命令的 Blink 几何（CSS px）：未经变换且在 CSS 整数网格上的盒按 Blink 在 zoom 1 的 CSS px
/// 里吸附（`pixel_snap::device_box` 取比例 1：`ToPixelSnappedRect`、`ConstrainRadii`、
/// `ClampLineWidth`），否则原样返回。参考端的设备像素比来自设备模拟，Blink 不在设备像素里
/// 吸附，设备像素比只是光栅化的 CTM 缩放（Chrome 158 实测：DPR 1.5 下 1px 边框为 1.5 设备像素，
/// 1.5px 边框取整为 1 CSS px）。
pub fn snapped_geometry(
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    transformed: bool,
) -> (Bounds, Radii, Option<[f64; 4]>) {
    if transformed {
        return (bounds, radii, widths);
    }
    match pixel_snap::device_box(1., bounds, radii, widths) {
        Some(d) => (d.bounds, d.radii, d.widths),
        None => (bounds, radii, widths),
    }
}

/// `BoxBorderPainter` 的内框（`PixelSnappedContouredInnerBorder`）是否 `IsRenderable`：外框乘
/// `dpr`、边宽按 `ClampLineWidth` 取整，内框矩形 `gfx::Rect::Inset`（宽高不小于 0），内框半径
/// `Radii::Outset(−边宽)`（每维大于 0 才减，经 `gfx::SizeF` 钳制；外框无圆角时内框也无圆角），
/// 再按 1.0001 的容差判断相邻半径之和不超过边长。输入为 CSS px（或已吸附的设备像素，`dpr` 为 1）。
pub fn inner_is_renderable(dpr: f64, bounds: Bounds, radii: Radii, widths: [f64; 4]) -> bool {
    let [_, _, w, h] = bounds.map(|v| v * dpr);
    let (ow, oh) = (clamp_size(w as f32), clamp_size(h as f32));
    let radii_dev =
        radii.map(|[a, b]| [clamp_size((a * dpr) as f32), clamp_size((b * dpr) as f32)]);
    let [t, r, b, l] = widths.map(|v| pixel_snap::device_border_width(v, dpr));
    let iw = clamp_size((ow - l as f32 - r as f32).max(0.));
    let ih = clamp_size((oh - t as f32 - b as f32).max(0.));
    let rounded = radii_dev.iter().any(|c| c[0] != 0. || c[1] != 0.);
    let mut inner = [[0.; 2]; 4];
    if rounded {
        inner = radii_dev;
        let dims = [[l, t], [r, t], [r, b], [l, b]];
        for (c, d) in inner.iter_mut().zip(dims) {
            for (v, w) in c.iter_mut().zip(d) {
                if *v > 0. {
                    *v = clamp_size(*v + -(w as f32));
                }
            }
        }
    }
    const TOL: f32 = 1.0001;
    inner[0][0] + inner[1][0] <= iw * TOL
        && inner[3][0] + inner[2][0] <= iw * TOL
        && inner[0][1] + inner[3][1] <= ih * TOL
        && inner[1][1] + inner[2][1] <= ih * TOL
}

/// `SkRRect::setRectRadii` 之后是否仍有圆角（`outer_.IsRounded()` 之后 Skia 把半径钳到边长）：
/// 任一角两维都大于 0 且矩形非空。
fn sk_rounded([_, _, w, h]: Bounds, radii: Radii) -> bool {
    let (w, h) = ((w as f32).max(0.), (h as f32).max(0.));
    w > 0. && h > 0. && radii.iter().any(|c| c[0] as f32 > 0. && c[1] as f32 > 0.)
}

/// cc `GetNestedSingleDrawingOp`：这条盒命令在 Blink 的显示项里是否恰好录成一个绘制 op
/// （背景色的 `FillRect` / `FillRoundedRect`；边框快速路径的 `StrokeRect` / `FillDRRect` /
/// 一条路径 / 只有一条可见边的 `FillRect`）。复杂路径有 save / clip / 多次绘制，不止一个。
pub fn is_single_draw_op(
    bounds: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
    transformed: bool,
) -> bool {
    let (bounds, radii, widths) = snapped_geometry(bounds, radii, widths, transformed);
    let Some(widths) = widths else {
        return true;
    };
    if !inner_is_renderable(1., bounds, radii, widths) {
        return false;
    }
    let rounded = sk_rounded(bounds, radii);
    if widths.iter().all(|&v| v > 0.) {
        return true;
    }
    if rounded {
        return false;
    }
    // 直角缺边：半透明是一条路径；不透明逐边 FillRect，只有一条可见边时才是一个 op。
    color[3] != 255 || widths.iter().filter(|&&v| v > 0.).count() == 1
}

/// 给整份命令表标出 cc 的单次绘制折叠：无裁剪的 `push` 后恰好一条单 op 的 `box` 再 `pop`
/// （`SupportsFoldingAlpha`：纯色 SrcOver 绘制；文字 `DrawTextBlob` 与图片不在此列）。
pub fn annotate_folds(commands: &mut [Command]) {
    for i in 0..commands.len().saturating_sub(2) {
        let single = match (&commands[i + 1], &commands[i + 2]) {
            (
                Command::Box {
                    rect,
                    radii,
                    widths,
                    color,
                    bleed: None,
                    transformed,
                    // 带光栅流水线源色的盒按图层合成（两个绘制端的折叠路径只认 8 位颜色）。
                    source: None,
                },
                Command::Pop,
            ) => is_single_draw_op(
                [rect.x, rect.y, rect.width, rect.height],
                *radii,
                *widths,
                *color,
                *transformed,
            ),
            _ => false,
        };
        if let Command::Push {
            clip: None, fold, ..
        } = &mut commands[i]
        {
            *fold = single;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Radii = [[6., 6.]; 4];

    fn edge(width: f64, color: [u8; 4], style: EdgeStyle) -> BleedEdge {
        BleedEdge {
            width,
            color,
            style,
        }
    }

    fn input(edges: [BleedEdge; 4]) -> BleedInput {
        BleedInput {
            paint_background: true,
            document_element: false,
            paint_border: true,
            radii: R,
            edges,
        }
    }

    const SOLID: EdgeStyle = EdgeStyle::Line(BorderLine::Solid);

    #[test]
    fn opaque_solid_rounded_border_shrinks_the_background() {
        let e = edge(2., [0, 0, 0, 255], SOLID);
        assert_eq!(
            bleed_avoidance(&input([e; 4])),
            BleedAvoidance::ShrinkBackground { fraction: 0.5 }
        );
        // border-style: none 的零宽边看颜色：不透明 currentColor 仍算遮住。
        let none = edge(0., [0, 0, 0, 255], EdgeStyle::None);
        assert_eq!(
            bleed_avoidance(&input([e, none, e, none])),
            BleedAvoidance::ShrinkBackground { fraction: 0.5 }
        );
    }

    #[test]
    fn hidden_dotted_translucent_edges_need_a_clip_layer() {
        let e = edge(2., [0, 0, 0, 255], SOLID);
        for other in [
            edge(0., [0, 0, 0, 255], EdgeStyle::Hidden),
            edge(2., [0, 0, 0, 255], EdgeStyle::Line(BorderLine::Dotted)),
            edge(2., [0, 0, 0, 255], EdgeStyle::Line(BorderLine::Dashed)),
            edge(2., [0, 0, 0, 128], SOLID),
            edge(0., [0, 0, 0, 0], EdgeStyle::None),
        ] {
            assert_eq!(
                bleed_avoidance(&input([e, other, e, e])),
                BleedAvoidance::ClipLayer
            );
        }
    }

    #[test]
    fn double_edges_shrink_by_a_sixth_only_when_wide_enough() {
        let double = edge(3., [0, 0, 0, 255], EdgeStyle::Line(BorderLine::Double));
        let solid = edge(3., [0, 0, 0, 255], SOLID);
        let BleedAvoidance::ShrinkBackground { fraction } =
            bleed_avoidance(&input([double, solid, solid, solid]))
        else {
            panic!("应为 ShrinkBackground");
        };
        assert_eq!(fraction, f64::from(1.0_f32 / 6.));
        // 宽度（zoom 1 的 CSS px）不足 3 的双线按实线：内缩 1/2。
        let thin = edge(2., [0, 0, 0, 255], EdgeStyle::Line(BorderLine::Double));
        assert_eq!(
            bleed_avoidance(&input([thin, solid, solid, solid])),
            BleedAvoidance::ShrinkBackground { fraction: 0.5 }
        );
    }

    #[test]
    fn no_radius_root_or_missing_parts_need_nothing() {
        let e = edge(2., [0, 0, 0, 128], SOLID);
        let mut i = input([e; 4]);
        i.radii = [[0.; 2]; 4];
        assert_eq!(bleed_avoidance(&i), BleedAvoidance::None);
        let mut i = input([e; 4]);
        i.document_element = true;
        assert_eq!(bleed_avoidance(&i), BleedAvoidance::None);
        let mut i = input([e; 4]);
        i.paint_border = false;
        assert_eq!(bleed_avoidance(&i), BleedAvoidance::None);
        let mut i = input([e; 4]);
        i.paint_background = false;
        assert_eq!(bleed_avoidance(&i), BleedAvoidance::None);
    }

    #[test]
    fn single_draw_op_matches_the_border_fast_path() {
        let r = [0., 0., 20., 20.];
        let sq = [[0.; 2]; 4];
        let round = [[4.; 2]; 4];
        let op = |radii, widths, color| is_single_draw_op(r, radii, widths, color, false);
        // 背景、四边实线（直角 StrokeRect、圆角 FillDRRect）都是一个 op。
        assert!(op(sq, None, [0, 0, 0, 255]));
        assert!(op(sq, Some([2.; 4]), [0, 0, 0, 255]));
        assert!(op(round, Some([2.; 4]), [0, 0, 0, 255]));
        // 直角缺边：半透明是一条路径；不透明时逐边 FillRect，只有一条边才是一个 op。
        assert!(op(sq, Some([2., 0., 2., 0.]), [0, 0, 0, 128]));
        assert!(!op(sq, Some([2., 0., 2., 0.]), [0, 0, 0, 255]));
        assert!(op(sq, Some([2., 0., 0., 0.]), [0, 0, 0, 255]));
        // 圆角缺边走复杂路径（save / clip / 多次绘制）。
        assert!(!op(round, Some([2., 0., 0., 0.]), [0, 0, 0, 255]));
    }

    #[test]
    fn inner_renderable_follows_blink_tolerance_and_per_dimension_outset() {
        let b = [0., 0., 20., 20.];
        let none = [0.; 4];
        // `FloatRoundedRect::IsRenderable` 的 1.0001 容差：上边两角水平半径之和 20.001 ≤ 20.002。
        let radii = |tl: f64| [[tl, 5.], [10., 5.], [0.; 2], [0.; 2]];
        assert!(inner_is_renderable(1., b, radii(10.001), none));
        assert!(!inner_is_renderable(1., b, radii(10.01), none));
        // `Radii::Outset` 逐维减边宽：左边宽 12 把左上、左下角的水平半径减到 0，竖直半径 10 − 2 = 8；
        // 宽 20 时内框宽 8 放不下上边两角水平半径之和 10，宽 40 时内框 28 × 16 放得下。
        let radii = [[10., 10.], [10., 10.], [10., 10.], [10., 10.]];
        assert!(!inner_is_renderable(1., b, radii, [2., 0., 2., 12.]));
        assert!(inner_is_renderable(
            1.,
            [0., 0., 40., 20.],
            radii,
            [2., 0., 2., 12.]
        ));
    }
}
