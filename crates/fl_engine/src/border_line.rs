//! 点线、虚线、双线边框。按 Blink BoxBorderPainter 的画法展开为 fl-display/1 已有的
//! 填充命令（矩形、圆点、实线环），两个绘制端共用同一组命令，帧格式不变。
//!
//! Blink 在 zoom-for-DSF 下用设备像素整数坐标画边框：外框、各边宽度、虚线段长与端点
//! 修正都以设备像素为单位。这里先把已对齐的 CSS 几何换算为设备像素整数，按 Blink
//! 的整数算式求出每段的位置，再除以 DPR 写回帧坐标。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/box_border_painter.cc
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/platform/graphics/styled_stroke_data.cc
use super::{Command, Radii, Scene};
use crate::fragments::Rect;

/// 一条边的线型。groove / ridge / inset / outset 由颜色区分，线型仍是实线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderLine {
    #[default]
    Solid,
    Dotted,
    Dashed,
    Double,
}

impl BorderLine {
    /// Blink `BorderEdge::EffectiveStyle`：设备宽度不足 3 的 double 画不出两条线，按实线画。
    fn effective(self, device_width: i64) -> Self {
        if self == Self::Double && device_width < 3 {
            Self::Solid
        } else {
            self
        }
    }

    /// 用描边加虚线效果绘制的线型（Blink `StyleRequiresClipPolygon`）。
    fn stroked(self) -> bool {
        matches!(self, Self::Dotted | Self::Dashed)
    }

    /// Blink `kStylePriority`：点线、虚线、双线先画，实线最后画，靠覆盖形成斜接。
    fn priority(self) -> u8 {
        match self {
            Self::Solid => 3,
            Self::Dotted | Self::Dashed | Self::Double => 1,
        }
    }
}

/// 边的序号依次为上、右、下、左；Blink `kSidePriority` 按上、下、右、左的顺序绘制同类边。
const SIDE_PRIORITY: [u8; 4] = [0, 2, 1, 3];

/// Skia 虚线效果的一对间隔。`round` 为圆头端点：零长度的实段画成直径等于线宽的圆点。
#[derive(Debug, Clone, Copy, PartialEq)]
struct Dash {
    on: f32,
    off: f32,
    round: bool,
}

/// Blink `SelectBestDashGap`：取使间隔最接近期望值的段数，再按段数均分剩余长度。
fn best_dash_gap(stroke_length: f32, dash_length: f32, gap_length: f32) -> f32 {
    // 边框的每条边是开放路径。
    let available_length = stroke_length + gap_length;
    let min_num_dashes = (available_length / (dash_length + gap_length)).floor();
    let max_num_dashes = min_num_dashes + 1.;
    let min_num_gaps = min_num_dashes - 1.;
    let max_num_gaps = max_num_dashes - 1.;
    let min_gap = (stroke_length - min_num_dashes * dash_length) / min_num_gaps;
    let max_gap = (stroke_length - max_num_dashes * dash_length) / max_num_gaps;
    if max_gap <= 0. || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() {
        min_gap
    } else {
        max_gap
    }
}

/// Blink `StyledStrokeData::StrokeIsDashed`：虚线，以及线宽不超过 3 的点线，用方头短段画。
fn stroke_is_dashed(width: f32, line: BorderLine) -> bool {
    line == BorderLine::Dashed || (line == BorderLine::Dotted && width <= 3.)
}

/// Blink `DashEffectFromStrokeStyle`。`None` 表示不加虚线效果，整段实画。
fn dash_effect(line: BorderLine, width: f32, path_length: f32) -> Option<Dash> {
    if stroke_is_dashed(width, line) {
        let mut dash_length = width;
        let mut gap_length = dash_length;
        if line == BorderLine::Dashed {
            dash_length *= if width >= 3. { 2. } else { 3. };
            gap_length *= if width >= 3. { 1. } else { 2. };
        }
        if path_length <= dash_length * 2. {
            // 放不下两段，画成实线。
            return None;
        }
        let two_dashes_with_gap_length = 2. * dash_length + gap_length;
        if path_length <= two_dashes_with_gap_length {
            // 恰好两段，按比例缩放段长与间隔。
            let multiplier = path_length / two_dashes_with_gap_length;
            return Some(Dash {
                on: dash_length * multiplier,
                off: gap_length * multiplier,
                round: false,
            });
        }
        let gap = if line == BorderLine::Dashed {
            best_dash_gap(path_length, dash_length, gap_length)
        } else {
            gap_length
        };
        return Some(Dash {
            on: dash_length,
            off: gap,
            round: false,
        });
    }
    if line == BorderLine::Dotted {
        let per_dot_length = width * 2.;
        if path_length < per_dot_length {
            // 放不下两个圆点：间隔大于全长，只画起点一个。
            return Some(Dash {
                on: 0.,
                off: per_dot_length,
                round: true,
            });
        }
        // Blink 的 kEpsilon 保证末端圆点不因沿线累加的舍入被丢掉。
        const EPSILON: f32 = 1.0e-2;
        let gap = best_dash_gap(path_length, width, width);
        return Some(Dash {
            on: 0.,
            off: gap + width - EPSILON,
            round: true,
        });
    }
    None
}

/// 沿一条边的设备像素几何：`along` 是边方向的坐标，`across` 是垂直方向的坐标。
#[derive(Clone, Copy)]
struct SideAxis {
    horizontal: bool,
    scale: f64,
}

impl SideAxis {
    /// 设备像素矩形（沿边区间、垂直区间）换回 CSS px 帧坐标。
    fn rect(self, along: [f64; 2], across: [f64; 2]) -> Rect {
        let [a0, a1] = [along[0].min(along[1]), along[0].max(along[1])];
        let [c0, c1] = [across[0].min(across[1]), across[0].max(across[1])];
        let s = self.scale;
        if self.horizontal {
            Rect {
                x: a0 / s,
                y: c0 / s,
                width: (a1 - a0) / s,
                height: (c1 - c0) / s,
            }
        } else {
            Rect {
                x: c0 / s,
                y: a0 / s,
                width: (c1 - c0) / s,
                height: (a1 - a0) / s,
            }
        }
    }
}

/// Blink `EnforceDotsAtEndpoints`：细点线的长度不是线宽的奇数倍时，显式补画首末点，
/// 并把描边的起止点移到第二个点上。返回补画的点（沿边区间）与修正后的端点。
fn enforce_dots_at_endpoints(
    path_length: i64,
    width: i64,
    p1: f32,
    p2: f32,
) -> ([Option<[f32; 2]>; 2], f32, f32) {
    let mod_4 = path_length.rem_euclid(4);
    let mod_6 = path_length.rem_euclid(6);
    let mut use_start_dot = false;
    let mut start_dot_growth = 0;
    let mut start_line_offset = 0;
    let mut use_end_dot = false;
    let mut end_dot_growth = 0;
    if (width == 1 && path_length.rem_euclid(2) == 0) || (width == 3 && mod_6 == 0) {
        // 第一个点加长 1 像素。
        use_start_dot = true;
        start_dot_growth = 1;
        start_line_offset = 1;
    }
    if (width == 2 && (mod_4 == 0 || mod_4 == 1)) || (width == 3 && (mod_6 == 1 || mod_6 == 2)) {
        // 第一个间隔少 1 像素。
        use_start_dot = true;
        start_line_offset = -1;
    }
    if (width == 2 && mod_4 == 0) || (width == 3 && mod_6 == 1) {
        // 最后一个间隔少 1 像素。
        use_end_dot = true;
    }
    if (width == 2 && mod_4 == 3) || (width == 3 && (mod_6 == 4 || mod_6 == 5)) {
        // 第一个间隔多 1 像素。
        use_start_dot = true;
        start_line_offset = 1;
    }
    if width == 3 && mod_6 == 5 {
        // 最后一个间隔多 1 像素，末点大小不变。
        use_end_dot = true;
    } else if width == 3 && mod_6 == 0 {
        // 最后一个间隔与末点各多 1 像素。
        use_end_dot = true;
        end_dot_growth = 1;
    }
    let (mut p1, mut p2) = (p1, p2);
    let mut dots = [None, None];
    if use_start_dot {
        dots[0] = Some([p1, p1 + (width + start_dot_growth) as f32]);
        p1 += (2 * width + start_line_offset) as f32;
    }
    if use_end_dot {
        dots[1] = Some([p2 - (width + end_dot_growth) as f32, p2]);
        // 在最后一个点之前停笔。
        p2 -= (width + end_dot_growth + 1) as f32;
    }
    (dots, p1, p2)
}

impl Scene {
    /// 含非实线线型的边框按 Blink 展开并返回 true；全部是实线时返回 false，
    /// 由调用方沿用实线路径。`rect` 与 `widths` 已对齐。
    pub(super) fn styled_border(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [f64; 4],
        colors: [[u8; 4]; 4],
        lines: [BorderLine; 4],
    ) -> bool {
        if lines.iter().all(|&line| line == BorderLine::Solid) {
            return false;
        }
        let scale = if self.dpr > 0. && self.dpr.is_finite() {
            self.dpr
        } else {
            1.
        };
        let device = |v: f64| (v * scale).round() as i64;
        let outer = [
            device(rect.x),
            device(rect.y),
            device(rect.x + rect.width),
            device(rect.y + rect.height),
        ];
        let inner = [
            device(rect.x + widths[3]),
            device(rect.y + widths[0]),
            device(rect.x + rect.width - widths[1]),
            device(rect.y + rect.height - widths[2]),
        ];
        let (outer_width, outer_height) = (outer[2] - outer[0], outer[3] - outer[1]);
        if outer_width <= 0 || outer_height <= 0 {
            return false;
        }
        // Blink `InitFromEdges`：边宽不超过外框（ClampWidth），收窄后重新求有效线型。
        let raw = [
            inner[1] - outer[1],
            outer[2] - inner[2],
            outer[3] - inner[3],
            inner[0] - outer[0],
        ];
        let max = |i: usize| {
            if i % 2 == 0 {
                outer_height
            } else {
                outer_width
            }
        };
        let device_widths: [i64; 4] = std::array::from_fn(|i| raw[i].clamp(0, max(i)));
        let effective: [BorderLine; 4] =
            std::array::from_fn(|i| lines[i].effective(device_widths[i]));
        // Blink `BorderEdge::ShouldRender`：有宽度且颜色不全透明。
        let visible: [bool; 4] = std::array::from_fn(|i| device_widths[i] > 0 && colors[i][3] > 0);
        if !(0..4).any(|i| visible[i] && effective[i] != BorderLine::Solid) {
            return false;
        }
        let device_rect = Rect {
            x: outer[0] as f64 / scale,
            y: outer[1] as f64 / scale,
            width: outer_width as f64 / scale,
            height: outer_height as f64 / scale,
        };
        if (0..4).any(|i| visible[i] && effective[i].stroked()) {
            if radii != [[0.; 2]; 4] {
                // Blink 沿圆角中线描虚线（DrawCurvedDashedDottedBoxSide），fl-display/1
                // 没有描边路径命令，圆角点线与虚线仍按实线画。
                return false;
            }
            self.stroked_border(
                device_rect,
                outer,
                device_widths,
                colors,
                effective,
                visible,
                scale,
            );
            return true;
        }
        self.double_border(device_rect, radii, device_widths, colors, effective, scale);
        true
    }

    /// Blink `DrawDoubleBorder`（四边同色同为 double 的快速路径）：外三分之一和内三分之一
    /// 各画一个实线环，中间留空。外条宽 `round(w/3)`，内条从 `round(2w/3)` 起到内沿。
    /// 与实线混排时实线边的两条重合为整条边宽。
    fn double_border(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [i64; 4],
        colors: [[u8; 4]; 4],
        lines: [BorderLine; 4],
        scale: f64,
    ) {
        let double = |i: usize| lines[i] == BorderLine::Double;
        // Blink `BorderEdge::GetDoubleBorderStripeWidth` 的 roundf。
        let outer_stripe: [f64; 4] = std::array::from_fn(|i| {
            let w = widths[i] as f64;
            if double(i) {
                (w / 3.).round()
            } else {
                w
            }
        });
        let inner_start: [f64; 4] = std::array::from_fn(|i| {
            let w = widths[i] as f64;
            if double(i) {
                (w * 2. / 3.).round()
            } else {
                w
            }
        });
        let css = |v: [f64; 4]| v.map(|w| w / scale);
        self.border_item(
            rect,
            radii,
            css(outer_stripe),
            colors,
            [BorderLine::Solid; 4],
            true,
        );
        let [t, r, b, l] = css(inner_start);
        let stripe_rect = Rect {
            x: rect.x + l,
            y: rect.y + t,
            width: rect.width - l - r,
            height: rect.height - t - b,
        };
        let inner_widths: [f64; 4] =
            std::array::from_fn(|i| (widths[i] as f64 - inner_start[i]).max(0.));
        if stripe_rect.width <= 0.
            || stripe_rect.height <= 0.
            || inner_widths.iter().all(|&w| w <= 0.)
        {
            return;
        }
        // 内条的外沿曲线与 Blink `PixelSnappedContouredBorderWithOutsets` 一致，按内缩量收半径。
        let stripe_radii = crate::style::inset_radii(radii, [t, r, b, l]);
        self.border_item(
            stripe_rect,
            stripe_radii,
            css(inner_widths),
            colors,
            [BorderLine::Solid; 4],
            true,
        );
    }

    /// Blink `PaintOpacityGroup` / `PaintSide` 的直角路径。同色同线型的点线、虚线边互不需要斜接
    /// （`ComputeMiter` 得 kNoMiter），每条边沿整个外框长度画，角上同色重叠；半透明时
    /// 整组进透明图层，用不透明画笔叠画。与实线混排或颜色不同时，Blink 用多边形裁剪做斜接，
    /// fl-display/1 没有多边形裁剪：点线、虚线边按 Blink 的绘制顺序先画、不裁剪，实线边随后
    /// 由实线路径画，其斜接按点线虚线一侧透明处理。
    #[allow(clippy::too_many_arguments)]
    fn stroked_border(
        &mut self,
        rect: Rect,
        outer: [i64; 4],
        widths: [i64; 4],
        colors: [[u8; 4]; 4],
        lines: [BorderLine; 4],
        visible: [bool; 4],
        scale: f64,
    ) {
        let mut sides: Vec<usize> = (0..4).filter(|&i| visible[i]).collect();
        sides.sort_by_key(|&i| (colors[i][3], lines[i].priority(), SIDE_PRIORITY[i]));
        let first = sides[0];
        let uniform = sides
            .iter()
            .all(|&i| colors[i] == colors[first] && lines[i] == lines[first]);
        if uniform {
            let color = colors[first];
            let horizontal = sides.iter().any(|&i| i % 2 == 0);
            let vertical = sides.iter().any(|&i| i % 2 == 1);
            // Blink 只在组内有相邻边、可能互相覆盖时才开透明图层。
            let layer = color[3] != 255 && horizontal && vertical;
            let paint = if layer {
                self.commands.push(Command::Push {
                    opacity: f64::from(color[3]) / 255.,
                    clip: None,
                });
                [color[0], color[1], color[2], 255]
            } else {
                color
            };
            for &side in &sides {
                self.stroked_side(side, outer, widths[side], lines[side], paint, scale);
            }
            if layer {
                self.commands.push(Command::Pop);
            }
            return;
        }
        for &side in &sides {
            if lines[side].stroked() {
                self.stroked_side(side, outer, widths[side], lines[side], colors[side], scale);
            }
        }
        if (0..4).any(|i| visible[i] && !lines[i].stroked()) {
            let solid_colors: [[u8; 4]; 4] = std::array::from_fn(|i| {
                if lines[i].stroked() {
                    [0; 4]
                } else {
                    colors[i]
                }
            });
            let css_widths = widths.map(|w| w as f64 / scale);
            self.border_item(
                rect,
                [[0.; 2]; 4],
                css_widths,
                solid_colors,
                lines.map(|line| {
                    if line.stroked() {
                        BorderLine::Solid
                    } else {
                        line
                    }
                }),
                true,
            );
        }
    }

    /// Blink `DrawDashedOrDottedBoxSide` + `DrawLineWithStyle`：沿边的中线画一条带虚线效果的
    /// 描边。`outer` 为设备像素外框，`width` 为该边设备像素宽度。
    fn stroked_side(
        &mut self,
        side: usize,
        outer: [i64; 4],
        width: i64,
        line: BorderLine,
        color: [u8; 4],
        scale: f64,
    ) {
        let [x0, y0, x1, y1] = outer;
        // PaintSide 的 side_rect：上下边横跨整个外框宽，左右边纵跨整个外框高。
        let (start, end, across) = match side {
            0 => (x0, x1, y0),
            1 => (y0, y1, x1 - width),
            2 => (x0, x1, y1 - width),
            _ => (y0, y1, x0),
        };
        let length = end - start;
        if length <= 0 || width <= 0 {
            return;
        }
        let axis = SideAxis {
            horizontal: side % 2 == 0,
            scale,
        };
        // 描边宽度覆盖 [across, across + width]：奇数宽度时 Blink 给整数中线加 0.5。
        let band = [across as f64, (across + width) as f64];
        let thickness = width as f32;
        let dash = dash_effect(line, thickness, length as f32);
        let (mut p1, mut p2) = (start as f32, end as f32);
        if line == BorderLine::Dotted {
            if stroke_is_dashed(thickness, line) {
                let (dots, a, b) = enforce_dots_at_endpoints(length, width, p1, p2);
                for dot in dots.into_iter().flatten() {
                    let r = axis.rect(dot.map(f64::from), band);
                    self.box_item(r, [[0.; 2]; 4], None, color);
                }
                (p1, p2) = (a, b);
            } else {
                // 圆头端点超出线段端点半个线宽，先向内收。
                p1 += thickness / 2.;
                p2 -= thickness / 2.;
            }
        }
        let direction = if p2 >= p1 { 1. } else { -1. };
        let span = (p2 - p1).abs();
        let Some(dash) = dash else {
            self.box_item(
                axis.rect([f64::from(p1), f64::from(p2)], band),
                [[0.; 2]; 4],
                None,
                color,
            );
            return;
        };
        // SkDashPath：从相位 0 起交替取实段与空段，实段起点在全长之内才画，末段截到终点。
        let period = dash.on + dash.off;
        if period <= 0. || !period.is_finite() {
            return;
        }
        let half = f64::from(thickness) / 2.;
        let center = (band[0] + band[1]) / 2.;
        let mut distance: f32 = 0.;
        while distance < span {
            let stop = (distance + dash.on).min(span);
            let a = f64::from(p1 + direction * distance);
            let b = f64::from(p1 + direction * stop);
            if dash.round {
                // 零长度实段配圆头端点：以该点为圆心、直径为线宽的圆。
                let r = axis.rect([a - half, a + half], [center - half, center + half]);
                let corner = half / scale;
                self.box_item(r, [[corner; 2]; 4], None, color);
            } else if stop > distance {
                self.box_item(axis.rect([a, b], band), [[0.; 2]; 4], None, color);
            }
            distance += period;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thin_dashes_use_three_to_two_ratio_and_best_gap() {
        // 1px 虚线：段长 3、间隔 2，100 像素长时按 Blink 取最接近 2 的间隔。
        let dash = dash_effect(BorderLine::Dashed, 1., 100.).unwrap();
        assert_eq!(dash.on, 3.);
        assert!(!dash.round);
        let count = ((100. + dash.off) / (dash.on + dash.off)).round();
        assert!((count * dash.on + (count - 1.) * dash.off - 100.).abs() < 1e-3);
    }

    #[test]
    fn short_dashed_line_is_solid() {
        assert_eq!(dash_effect(BorderLine::Dashed, 3., 12.), None);
    }

    #[test]
    fn thick_dots_are_round() {
        let dash = dash_effect(BorderLine::Dotted, 4., 40.).unwrap();
        assert!(dash.round);
        assert_eq!(dash.on, 0.);
    }

    #[test]
    fn one_pixel_dots_grow_first_dot_on_even_length() {
        let (dots, p1, p2) = enforce_dots_at_endpoints(10, 1, 0., 10.);
        assert_eq!(dots, [Some([0., 2.]), None]);
        assert_eq!((p1, p2), (3., 10.));
    }

    #[test]
    fn double_needs_three_device_pixels() {
        assert_eq!(BorderLine::Double.effective(2), BorderLine::Solid);
        assert_eq!(BorderLine::Double.effective(3), BorderLine::Double);
    }

    #[test]
    fn uniform_dashed_border_emits_only_fills() {
        let mut scene = Scene::new(1., super::super::RasterMode::Portable);
        scene.border_item(
            Rect {
                x: 0.,
                y: 0.,
                width: 40.,
                height: 20.,
            },
            [[0.; 2]; 4],
            [1.; 4],
            [[0, 0, 0, 255]; 4],
            [BorderLine::Dashed; 4],
            false,
        );
        assert!(scene.commands.len() > 4);
        assert!(scene
            .commands
            .iter()
            .all(|c| matches!(c, Command::Box { widths: None, .. })));
    }

    #[test]
    fn double_border_is_two_rings() {
        let mut scene = Scene::new(1., super::super::RasterMode::Portable);
        scene.border_item(
            Rect {
                x: 0.,
                y: 0.,
                width: 40.,
                height: 20.,
            },
            [[0.; 2]; 4],
            [5.; 4],
            [[0, 0, 0, 255]; 4],
            [BorderLine::Double; 4],
            false,
        );
        let rings: Vec<_> = scene
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::Box {
                    rect,
                    widths: Some(w),
                    ..
                } => Some((rect.x, w[0])),
                _ => None,
            })
            .collect();
        assert_eq!(rings, [(0., 2.), (3., 2.)]);
    }
}
