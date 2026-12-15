//! Blink 的背景渗色规避（`BackgroundBleedAvoidance`）在绘制端的部分：选择本身由 frame 端按
//! `BoxDecorationData::ComputeBleedAvoidance` 求出，写进 fl-display/2 背景 `box` 的 `bleed` 字段
//! （`fl_engine::paint_hints`），这里只给出 `kBackgroundBleedShrinkBackground` 的背景几何。
//! `kBackgroundBleedClipLayer` 的绘制（外框 AA 裁剪 + 图层、背景按直角吸附矩形填充、边框改画内框的
//! 反向填充、复杂路径不再裁外框）在 `layers.rs`。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/core/paint/box_painter_base.cc`：
//!   `BackgroundContouredRectAdjustedForBleedAvoidance`（按 `UsedWidth` 的 1/2 内缩，双线 1/6）、
//!   `FillLayerInfo::is_rounded_fill`（裁剪类渗色规避时背景不再画圆角）；
//! - `third_party/blink/renderer/platform/geometry/float_rounded_rect.{h,cc}`：`Inset` →
//!   `Outset(−insets)`，半径每维大于 0 才减；
//! - `third_party/blink/renderer/core/paint/rounded_inner_rect_clipper.cc`：内缩后的圆角矩形不可
//!   渲染时，`PaintFastBottomLayer` 改用逐角的圆角矩形裁剪，再按直角矩形填充。

type Bounds = [f64; 4];
type Radii = [[f64; 2]; 4];

/// `BackgroundBleedAvoidance`（`kBackgroundBleedClipOnly` 来自 `BackgroundShouldAlwaysBeClipped`，
/// 没有需要它的盒）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Bleed {
    #[default]
    None,
    ClipLayer,
}

impl Bleed {
    /// `BleedAvoidanceIsClipping`。
    pub(crate) fn is_clipping(self) -> bool {
        self == Bleed::ClipLayer
    }
}

/// `gfx::SizeF` 的钳制。
fn clamp_size(v: f64) -> f64 {
    let v = v as f32;
    f64::from(if v > 8. * f32::EPSILON { v } else { 0. })
}

/// `BackgroundContouredRectAdjustedForBleedAvoidance`：背景圆角矩形（设备像素）按每边
/// `UsedWidth` 乘 `fraction`（frame 给出：1/2，有双线边时 1/6）内缩（`FloatRoundedRect::Inset` →
/// 矩形内缩、半径 `Outset(−insets)`）。输入输出都是 (x, y, 宽, 高) 与左上、右上、右下、左下的半径。
pub(crate) fn shrink_background(
    bounds: Bounds,
    radii: Radii,
    widths: [f64; 4],
    fraction: f64,
) -> (Bounds, Radii) {
    // float 计算：`fractional_inset · UsedWidth`。
    let fraction = fraction as f32;
    let inset = widths.map(|w| (w as f32 * fraction) as f64);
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

/// `RoundedInnerRectClipper`（`clip_rect` 不可渲染的分支）：对角成对，每个非空角各取一个只带该角
/// 半径的圆角矩形，矩形从该角伸到 `rect`（盒的 `PhysicalRect`）的对边。返回依次 AA 求交的裁剪
/// （外框与半径同 [`shrink_background`] 的排列）。角非空即 `gfx::SizeF::IsEmpty` 为假（两维都非零）。
pub(crate) fn rounded_inner_rect_clips(
    rect: Bounds,
    clip: Bounds,
    radii: Radii,
) -> Vec<(Bounds, Radii)> {
    let f = |v: f64| f64::from(v as f32);
    let [rx, ry, rw, rh] = rect.map(f);
    let (right, bottom) = (f(rx + rw), f(ry + rh));
    let [cx, cy, cw, ch] = clip.map(f);
    let (c_right, c_bottom) = (f(cx + cw), f(cy + ch));
    let present = |c: [f64; 2]| c[0] != 0. && c[1] != 0.;
    let only = |i: usize| {
        let mut r = [[0.; 2]; 4];
        r[i] = radii[i];
        r
    };
    let [tl, tr, br, bl] = radii;
    let mut out = Vec::new();
    if present(tl) || present(br) {
        out.push(([cx, cy, f(right - cx), f(bottom - cy)], only(0)));
        out.push(([rx, ry, f(c_right - rx), f(c_bottom - ry)], only(2)));
    }
    if present(tr) || present(bl) {
        out.push(([rx, cy, f(c_right - rx), f(bottom - cy)], only(1)));
        out.push(([cx, ry, f(right - cx), f(c_bottom - ry)], only(3)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_insets_half_widths_and_reduces_radii() {
        let (b, r) = shrink_background(
            [0., 0., 40., 30.],
            [[6., 6.], [6., 6.], [0., 0.], [3., 1.]],
            [4., 2., 4., 2.],
            0.5,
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
    fn unrenderable_inner_rect_is_clipped_corner_by_corner() {
        let rect = [0., 0., 40., 30.];
        let clip = [2., 3., 36., 24.];
        // 只有左上角：对角一组两块，右上 / 左下一组不出现。
        let r = [[30., 20.], [0., 0.], [0., 0.], [0., 0.]];
        let clips = rounded_inner_rect_clips(rect, clip, r);
        assert_eq!(
            clips,
            vec![
                ([2., 3., 38., 27.], [[30., 20.], [0.; 2], [0.; 2], [0.; 2]]),
                ([0., 0., 38., 27.], [[0.; 2]; 4]),
            ]
        );
        // 四角都有：四块，各带一个角。
        let clips = rounded_inner_rect_clips(rect, clip, [[30., 20.]; 4]);
        assert_eq!(clips.len(), 4);
        assert_eq!(
            clips[2],
            ([0., 3., 38., 27.], [[0.; 2], [30., 20.], [0.; 2], [0.; 2]])
        );
        assert_eq!(
            clips[3],
            ([2., 0., 38., 27.], [[0.; 2], [0.; 2], [0.; 2], [30., 20.]])
        );
    }

    #[test]
    fn double_borders_shrink_by_a_sixth() {
        let sixth = f64::from(1.0_f32 / 6.);
        let (b, r) = shrink_background([0., 0., 40., 30.], [[6., 6.]; 4], [6.; 4], sixth);
        // 6 · (1/6)f32 在 f32 里为 1。
        assert_eq!(b, [1., 1., 38., 28.]);
        assert_eq!(r[0], [5., 5.]);
    }
}
