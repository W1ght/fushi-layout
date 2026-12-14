//! Blink 的背景渗色规避（`BackgroundBleedAvoidance`）：在显示列表上由「背景 `box` + 紧随其后的
//! 同一外框的边框 `box`」推出 `BoxDecorationData::ComputeBleedAvoidance` 的选择，并给出
//! `kBackgroundBleedShrinkBackground` 的背景几何。`kBackgroundBleedClipLayer` 的绘制（外框 AA 裁剪 +
//! 图层、背景按直角吸附矩形填充、边框改画内框的反向填充、复杂路径不再裁外框）在 `layers.rs`。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/core/paint/box_decoration_data.cc`：`ComputeBleedAvoidance`、
//!   `BorderObscuresBackgroundEdge`；
//! - `third_party/blink/renderer/core/style/border_edge.cc`：`ObscuresBackgroundEdge`（存在、颜色
//!   不透明、非 hidden、非点线 / 虚线；宽度为 0 的边只要颜色不透明也算遮住）；
//! - `third_party/blink/renderer/core/paint/box_painter_base.cc`：
//!   `BackgroundContouredRectAdjustedForBleedAvoidance`（按 `UsedWidth` 的 1/2 内缩，双线 1/6）、
//!   `FillLayerInfo::is_rounded_fill`（裁剪类渗色规避时背景不再画圆角）；
//! - `third_party/blink/renderer/platform/geometry/float_rounded_rect.{h,cc}`：`Inset` →
//!   `Outset(−insets)`，半径每维大于 0 才减。
//!
//! 显示列表缺少的判断依据（提交说明列出需要补的协议字段）：边框线型（点线 / 虚线 / 双线 /
//! hidden）、宽度为 0 的边的颜色、背景图片与 `background-clip`、是否文档根元素、
//! `BackgroundShouldAlwaysBeClipped`。这里按最常见的情形推断：实线、零宽边取不透明的
//! currentColor、纯色背景、`background-clip: border-box`、非根元素。

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// `BackgroundBleedAvoidance`（`kBackgroundBleedClipOnly` 需要 `BackgroundShouldAlwaysBeClipped`，
/// 显示列表推不出来）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Bleed {
    #[default]
    None,
    ShrinkBackground,
    ClipLayer,
}

impl Bleed {
    /// `BleedAvoidanceIsClipping`。
    pub(crate) fn is_clipping(self) -> bool {
        self == Bleed::ClipLayer
    }
}

/// 边框的一部分：同色的一条 `box` 命令，`side` 为分色边框里这条命令所属的边（上、右、下、左），
/// 同色边框为 `None`（覆盖所有可见边）。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct BorderPart {
    pub(crate) widths: [f64; 4],
    pub(crate) color: [u8; 4],
    pub(crate) side: Option<usize>,
}

/// `ComputeBleedAvoidance`：有背景、有边框且有圆角时，四边都遮住背景边缘取
/// `kBackgroundBleedShrinkBackground`，否则 `kBackgroundBleedClipLayer`；没有圆角时为
/// `kBackgroundBleedNone`。
pub(crate) fn compute(bg_color: [u8; 4], radii: Radii, parts: &[BorderPart]) -> Bleed {
    // should_paint_background_
    if bg_color[3] == 0 || parts.is_empty() {
        return Bleed::None;
    }
    let has_radius = radii.iter().any(|c| c[0] != 0. || c[1] != 0.);
    // should_paint_border_：至少一条边有宽度。
    let has_border = parts.iter().any(|p| p.widths.iter().any(|&w| w > 0.));
    if !has_border || !has_radius {
        return Bleed::None;
    }
    if obscures_background_edge(parts) {
        Bleed::ShrinkBackground
    } else {
        Bleed::ClipLayer
    }
}

/// `BorderObscuresBackgroundEdge`：四条边都 `ObscuresBackgroundEdge`。
fn obscures_background_edge(parts: &[BorderPart]) -> bool {
    let widths = parts[0].widths;
    (0..4).all(|side| {
        if widths[side] <= 0. {
            // 零宽的边：is_present 且（推断的）currentColor 不透明 → 遮住。
            return true;
        }
        // 这条边的颜色：分色时取所属的那条命令，同色时取唯一的颜色。
        let color = parts
            .iter()
            .find(|p| p.side.is_none_or(|s| s == side))
            .map(|p| p.color);
        color.is_some_and(|c| c[3] == 255)
    })
}

/// 分色边框的条带裁剪矩形属于哪条边（与 frame 的 `border_item` 生成条带的方式一致）。
pub(crate) fn band_side(rect: Bounds, widths: [f64; 4], band: Bounds) -> Option<usize> {
    let [x, y, w, h] = rect;
    let [t, r, b, l] = widths;
    let [bx, by, bw, bh] = band;
    if bx == x && by == y && bw == w && bh == t {
        Some(0)
    } else if bx == x + w - r && by == y + t && bw == r {
        Some(1)
    } else if bx == x && by == y + h - b && bw == w && bh == b {
        Some(2)
    } else if bx == x && by == y + t && bw == l {
        Some(3)
    } else {
        None
    }
}

/// `gfx::SizeF` 的钳制。
fn clamp_size(v: f64) -> f64 {
    let v = v as f32;
    f64::from(if v > 8. * f32::EPSILON { v } else { 0. })
}

/// `BackgroundContouredRectAdjustedForBleedAvoidance`：背景圆角矩形（设备像素）按每边
/// `UsedWidth` 的 1/2 内缩（`FloatRoundedRect::Inset` → 矩形内缩、半径 `Outset(−insets)`）。
/// 输入输出都是 (x, y, 宽, 高) 与左上、右上、右下、左下的半径。
pub(crate) fn shrink_background(bounds: Bounds, radii: Radii, widths: [f64; 4]) -> (Bounds, Radii) {
    // float 计算：fractional_inset = 1/2（显示列表没有双线，见模块说明）。
    let inset = widths.map(|w| (w as f32 * 0.5) as f64);
    let [t, r, b, l] = inset;
    let [x, y, w, h] = bounds.map(|v| v as f32);
    let (t32, r32, b32, l32) = (t as f32, r as f32, b as f32, l as f32);
    // gfx::RectF::Inset：原点平移，宽高减去两侧并钳到不小于 0。
    let nx = x + l32;
    let ny = y + t32;
    let nw = (w - (l32 + r32)).max(0.);
    let nh = (h - (t32 + b32)).max(0.);
    let dims = [[l, t], [r, t], [r, b], [l, b]];
    let mut out = radii;
    for (c, d) in out.iter_mut().zip(dims) {
        for (v, dv) in c.iter_mut().zip(d) {
            if *v > 0. {
                *v = clamp_size(f64::from(*v as f32 + -(dv as f32)));
            }
        }
    }
    (
        [
            f64::from(nx),
            f64::from(ny),
            clamp_size(f64::from(nw)),
            clamp_size(f64::from(nh)),
        ],
        out,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: Radii = [[6., 6.]; 4];

    fn part(widths: [f64; 4], color: [u8; 4]) -> BorderPart {
        BorderPart {
            widths,
            color,
            side: None,
        }
    }

    #[test]
    fn opaque_rounded_border_shrinks_the_background() {
        let p = [part([2.; 4], [0, 0, 0, 255])];
        assert_eq!(compute([255, 0, 0, 255], R, &p), Bleed::ShrinkBackground);
        // 缺边仍算遮住（零宽边按不透明处理）。
        let p = [part([2., 0., 2., 0.], [0, 0, 0, 255])];
        assert_eq!(compute([255, 0, 0, 255], R, &p), Bleed::ShrinkBackground);
    }

    #[test]
    fn translucent_border_needs_a_clip_layer() {
        let p = [part([2.; 4], [0, 0, 0, 128])];
        assert_eq!(compute([255, 0, 0, 255], R, &p), Bleed::ClipLayer);
        // 分色时只要有一条可见边半透明。
        let parts = [
            BorderPart {
                widths: [2.; 4],
                color: [0, 0, 0, 255],
                side: Some(0),
            },
            BorderPart {
                widths: [2.; 4],
                color: [0, 0, 255, 200],
                side: Some(1),
            },
            BorderPart {
                widths: [2.; 4],
                color: [0, 0, 0, 255],
                side: Some(2),
            },
            BorderPart {
                widths: [2.; 4],
                color: [0, 0, 0, 255],
                side: Some(3),
            },
        ];
        assert_eq!(compute([255, 0, 0, 255], R, &parts), Bleed::ClipLayer);
    }

    #[test]
    fn square_corners_or_missing_background_need_nothing() {
        let p = [part([2.; 4], [0, 0, 0, 128])];
        assert_eq!(compute([255, 0, 0, 255], [[0.; 2]; 4], &p), Bleed::None);
        assert_eq!(compute([255, 0, 0, 0], R, &p), Bleed::None);
        assert_eq!(compute([255, 0, 0, 255], R, &[]), Bleed::None);
    }

    #[test]
    fn shrink_insets_half_widths_and_reduces_radii() {
        let (b, r) = shrink_background(
            [0., 0., 40., 30.],
            [[6., 6.], [6., 6.], [0., 0.], [3., 1.]],
            [4., 2., 4., 2.],
        );
        assert_eq!(b, [1., 2., 38., 26.]);
        assert_eq!(r[0], [5., 4.]);
        assert_eq!(r[1], [5., 4.]);
        // 为 0 的维度不减。
        assert_eq!(r[2], [0., 0.]);
        // 1 − 2 ≤ 0 钳为 0。
        assert_eq!(r[3], [2., 0.]);
    }

    #[test]
    fn bands_map_back_to_their_sides() {
        let rect = [10., 10., 40., 30.];
        let w = [2., 3., 4., 5.];
        assert_eq!(band_side(rect, w, [10., 10., 40., 2.]), Some(0));
        assert_eq!(band_side(rect, w, [47., 12., 3., 24.]), Some(1));
        assert_eq!(band_side(rect, w, [10., 36., 40., 4.]), Some(2));
        assert_eq!(band_side(rect, w, [10., 12., 5., 24.]), Some(3));
    }
}
