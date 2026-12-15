//! fl-display/2 的 `stroke` 命令：沿圆角矩形轮廓描边，落到 `fl_aaa::dash` 的 `SkDashPathEffect`
//! 与 `fl_aaa::draw` 的 `drawPath`。
//!
//! 对照源码（Chromium `refs/branch-heads/8127`）：
//! - `third_party/blink/renderer/core/paint/box_border_painter.cc`：`DrawDashedDottedBoxSideFromPath`
//!   （沿圆角中线描边，在设备像素里求路径长度与间隔）；
//! - `third_party/blink/renderer/platform/graphics/graphics_context.cc`：`StrokePath` → `drawPath`；
//! - `cc/paint/path_effect.cc`：`PathEffect::MakeDash` → `SkDashPathEffect::Make(intervals, phase)`。
//!
//! 间隔本身（`DashEffectFromStrokeStyle` / `SelectBestDashGap`）由 frame 端的
//! `border_line::dash_effect` 求出并写进命令；直边点线 / 虚线（`DrawLineWithStyle`、
//! `EnforceDotsAtEndpoints`）也由 border_line 在 frame 端展开成填充命令，绘制端不再重复实现。

use fl_aaa::{
    self,
    dash::Dash,
    draw::{Paint, RasterClip},
    stroke::{Cap, StrokeStyle as Stroke},
    RRect,
};
use tiny_skia::{Pixmap, Transform};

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
