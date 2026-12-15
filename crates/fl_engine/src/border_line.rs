//! 非实线边框。按 Blink BoxBorderPainter 展开：直边的点线、虚线、双线、groove / ridge 落成
//! 填充命令；斜接、圆角与沿圆角中线的虚线由 border_complex 用 fl-display/2 的裁剪与描边命令表达。
//!
//! Blink 在 zoom-for-DSF 下用设备像素整数坐标画边框：外框、各边宽度、虚线段长与端点
//! 修正都以设备像素为单位。这里先把已对齐的 CSS 几何换算为设备像素整数，按 Blink
//! 的整数算式求出每段的位置，再除以 DPR 写回帧坐标。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/box_border_painter.cc
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/platform/graphics/styled_stroke_data.cc
use super::border_complex::ComplexBorder;
use super::{BorderEdge as Edge, Command, Radii, Scene};
use crate::fragments::Rect;

/// 一条边的线型（CSS `border-style` 的可见取值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderLine {
    #[default]
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl BorderLine {
    /// Blink `BorderEdge::EffectiveStyle`：设备宽度不足 3 的 double 画不出两条线、不足 2 的
    /// groove / ridge 分不出两半，都按实线画。
    pub(crate) fn effective(self, device_width: i64) -> Self {
        match self {
            Self::Double if device_width < 3 => Self::Solid,
            Self::Groove | Self::Ridge if device_width < 2 => Self::Solid,
            _ => self,
        }
    }

    /// 用描边加虚线效果绘制的线型（Blink `StyleRequiresClipPolygon`）。
    pub(super) fn stroked(self) -> bool {
        matches!(self, Self::Dotted | Self::Dashed)
    }

    /// Blink `kStylePriority`：点线、虚线最先画，双线与立体线型其次，实线最后，靠覆盖形成斜接。
    pub(super) fn priority(self) -> u8 {
        match self {
            Self::Dotted | Self::Dashed => 1,
            Self::Double | Self::Groove | Self::Ridge | Self::Inset | Self::Outset => 2,
            Self::Solid => 3,
        }
    }

    /// Blink `BorderStyleFillsBorderArea`：点线、虚线、双线不铺满边带，不能靠覆盖相邻边形成斜接。
    pub(super) fn fills_area(self) -> bool {
        !matches!(self, Self::Dotted | Self::Dashed | Self::Double)
    }

    /// 只需单色铺满的线型（实线与 inset / outset），由 frame 的实线路径绘制。
    fn plain(self) -> bool {
        matches!(self, Self::Solid | Self::Inset | Self::Outset)
    }

    /// inset / outset / groove / ridge：颜色由明暗决定，currentColor 的基色另取。
    pub fn three_d(self) -> bool {
        matches!(
            self,
            Self::Groove | Self::Ridge | Self::Inset | Self::Outset
        )
    }
}

/// 交给帧的一条边：未计明暗的颜色（Blink `BorderEdge::GetColor`）、线型，以及该边在元素
/// 局部坐标里是否为上边或左边。镜像变换会交换帧里的边序，明暗仍按局部的边取。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BorderEdge {
    pub color: [u8; 4],
    pub line: BorderLine,
    pub top_left: bool,
}

impl BorderEdge {
    /// 已定好颜色的实线边。
    pub fn solid(color: [u8; 4]) -> Self {
        Self {
            color,
            line: BorderLine::Solid,
            top_left: true,
        }
    }

    /// Blink `CalculateBorderStyleColor`：按 `line` 给本边的 `color` 取明暗。inset 的上、左边与
    /// outset 的右、下边取暗色，另一侧取亮色；其余线型不改色。`color` 的透明度可能已被
    /// 透明图层调整过，所以单独传入。
    pub(super) fn shade(self, line: BorderLine, color: [u8; 4]) -> [u8; 4] {
        match line {
            BorderLine::Inset => crate::style::border_shade(color, self.top_left),
            BorderLine::Outset => crate::style::border_shade(color, !self.top_left),
            _ => color,
        }
    }
}

/// 边的序号依次为上、右、下、左；Blink `kSidePriority` 按上、下、右、左的顺序绘制同类边。
pub(super) const SIDE_PRIORITY: [u8; 4] = [0, 2, 1, 3];

/// Skia 虚线效果的一对间隔。`round` 为圆头端点：零长度的实段画成直径等于线宽的圆点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Dash {
    pub(super) on: f32,
    pub(super) off: f32,
    pub(super) round: bool,
}

/// Blink `SelectBestDashGap`（`styled_stroke_data.cc`）：取使间隔最接近期望值的段数，再按段数
/// 均分剩余长度。闭合路径（沿圆角中线的整圈）首末段相邻，间隔数等于段数。参数与运算都是 `float`，
/// 与 Blink 一样不拦除零（开放路径只放得下一段时得到无穷大，由 Skia 的 `ValidDashPath` 拒绝）。
///
/// 边框与文字装饰（`layout::decoration_geometry`）共用这一份实现，经
/// `crate::frame::border_line::best_dash_gap` 引用。
pub(crate) fn best_dash_gap(
    stroke_length: f32,
    dash_length: f32,
    gap_length: f32,
    closed: bool,
) -> f32 {
    let available_length = if closed {
        stroke_length
    } else {
        stroke_length + gap_length
    };
    let min_num_dashes = (available_length / (dash_length + gap_length)).floor();
    let max_num_dashes = min_num_dashes + 1.;
    let gaps = |dashes: f32| if closed { dashes } else { dashes - 1. };
    let min_num_gaps = gaps(min_num_dashes);
    let max_num_gaps = gaps(max_num_dashes);
    let min_gap = (stroke_length - min_num_dashes * dash_length) / min_num_gaps;
    let max_gap = (stroke_length - max_num_dashes * dash_length) / max_num_gaps;
    if max_gap <= 0. || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() {
        min_gap
    } else {
        max_gap
    }
}

/// Blink `StyledStrokeData::StrokeIsDashed`：虚线，以及线宽不超过 3 的点线，用方头短段画。
pub(super) fn stroke_is_dashed(width: f32, line: BorderLine) -> bool {
    line == BorderLine::Dashed || (line == BorderLine::Dotted && width <= 3.)
}

/// Blink `DashEffectFromStrokeStyle`。`width` 为决定段长的线宽（`dash_thickness`），`closed`
/// 为闭合路径。`None` 表示不加虚线效果，整段实画。
pub(super) fn dash_effect(
    line: BorderLine,
    width: f32,
    path_length: f32,
    closed: bool,
) -> Option<Dash> {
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
        let mut two_dashes_with_gap_length = 2. * dash_length + gap_length;
        if closed {
            two_dashes_with_gap_length += gap_length;
        }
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
            best_dash_gap(path_length, dash_length, gap_length, closed)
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
        let gap = best_dash_gap(path_length, width, width, closed);
        return Some(Dash {
            on: 0.,
            off: gap + width - EPSILON,
            round: true,
        });
    }
    None
}

/// Skia `SkDashPath::kMaxDashCount`：一条路径展开超过这么多段就放弃虚线（crbug.com/165432）。
const MAX_DASH_COUNT: f32 = 1_000_000.;

/// Skia `SkDashPath::ValidDashPath` + `InternalFilter`（两个间隔、相位 0、开放直线）：沿长度
/// `length` 依次交替取实段与空段，返回各实段的 `(起点, 终点)`，终点截到 `length`
/// （`SpecialLineRec::addSegment`）。间隔非法（有负值、总长不为正或不是有限值）或段数超过
/// `kMaxDashCount` 时 Skia 不加虚线效果，返回 `None`，调用方按原描边实画。
///
/// 距离按 Skia 用 `double` 累加（单精度累加在长度 / 段长比极大时会卡住不前），段号为整数，
/// 循环次数不超过 `kMaxDashCount` 决定的上限，不会死循环。Blink 绘制时还带裁剪矩形，Skia 会先把
/// 直线裁到可见范围（`cull_path`）再计段数；帧在这里不知道裁剪，按整段计。
fn dash_segments(on: f32, off: f32, length: f32) -> Option<Vec<(f32, f32)>> {
    let interval_length = on + off;
    if on < 0. || off < 0. || interval_length <= 0. || !interval_length.is_finite() {
        return None;
    }
    // `dashCount += length * (count >> 1) / intervalLength`，两个间隔时 `count >> 1` 为 1。
    let dash_count = length / interval_length;
    if dash_count.is_nan() || dash_count > MAX_DASH_COUNT {
        return None;
    }
    let intervals = [f64::from(on), f64::from(off)];
    let length64 = f64::from(length);
    // 每段实段之后都跟一个空段，实段数不超过 ⌈dash_count⌉ + 1。
    let max_steps = 2 * (dash_count.max(0.).ceil() as usize + 1);
    let mut segments = Vec::new();
    let mut distance = 0_f64;
    for step in 0..max_steps {
        if distance >= length64 {
            break;
        }
        let dlen = intervals[step % 2];
        if step % 2 == 0 {
            // `SkDoubleToScalar(distance)` / `SkDoubleToScalar(distance + dlen)`，终点截到全长。
            let d0 = distance as f32;
            let d1 = ((distance + dlen) as f32).min(length);
            segments.push((d0, d1));
        }
        distance += dlen;
    }
    Some(segments)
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
    /// 含点线、虚线、双线、groove、ridge 的边框按 Blink 展开并返回 `None`。只剩实线类线型时
    /// 返回各边明暗后的颜色，由调用方沿用实线路径。`rect` 与 `widths` 已对齐。
    pub(super) fn styled_border(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [f64; 4],
        edges: [Edge; 4],
    ) -> Option<[[u8; 4]; 4]> {
        let plain = |lines: [BorderLine; 4]| -> [[u8; 4]; 4] {
            std::array::from_fn(|i| edges[i].shade(lines[i], edges[i].color))
        };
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
            return Some(plain(edges.map(|e| e.line)));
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
            std::array::from_fn(|i| edges[i].line.effective(device_widths[i]));
        // Blink `BorderEdge::ShouldRender`：有宽度且颜色不全透明。
        let visible: [bool; 4] =
            std::array::from_fn(|i| device_widths[i] > 0 && edges[i].color[3] > 0);
        if !(0..4).any(|i| visible[i] && !effective[i].plain()) {
            return Some(plain(effective));
        }
        let edges: [Edge; 4] = std::array::from_fn(|i| Edge {
            line: effective[i],
            ..edges[i]
        });
        let border = ComplexBorder {
            outer,
            widths: device_widths,
            edges,
            visible,
            radii: radii.map(|corner| corner.map(|v| v * scale)),
            scale,
        };
        // Blink `PaintBorderFastPath`：四边同色、同为 double 且内轮廓可绘时画两个实线环。
        let first = edges[0];
        if visible.iter().all(|&v| v)
            && edges
                .iter()
                .all(|e| e.line == BorderLine::Double && e.color == first.color)
            && border.inner_renderable()
        {
            let device_rect = Rect {
                x: outer[0] as f64 / scale,
                y: outer[1] as f64 / scale,
                width: outer_width as f64 / scale,
                height: outer_height as f64 / scale,
            };
            self.double_border(device_rect, radii, device_widths, first.color, scale);
            return None;
        }
        border.paint(self);
        None
    }

    /// Blink `DrawDoubleBorder`（四边同色同为 double 的快速路径）：外三分之一和内三分之一
    /// 各画一个实线环，中间留空。外条宽 `round(w/3)`，内条从 `round(2w/3)` 起到内沿。
    fn double_border(
        &mut self,
        rect: Rect,
        radii: Radii,
        widths: [i64; 4],
        color: [u8; 4],
        scale: f64,
    ) {
        // Blink `BorderEdge::GetDoubleBorderStripeWidth` 的 roundf。
        let outer_stripe: [f64; 4] = widths.map(|w| f64::from((w as f32 / 3.).round()));
        let inner_start: [f64; 4] = widths.map(|w| f64::from((w as f32 * 2. / 3.).round()));
        let css = |v: [f64; 4]| v.map(|w| w / scale);
        let solid = [Edge::solid(color); 4];
        self.border_item(rect, radii, css(outer_stripe), solid, true);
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
        // 内条的外沿曲线与 Blink `PixelSnappedRoundedBorderWithOutsets` 一致，按内缩量收半径。
        let stripe_radii = crate::style::inset_radii(radii, [t, r, b, l]);
        self.border_item(stripe_rect, stripe_radii, css(inner_widths), solid, true);
    }

    /// Blink `DrawDashedOrDottedBoxSide` + `DrawLineWithStyle`：沿边的中线画一条带虚线效果的
    /// 描边，落成填充。`[x1, y1, x2, y2]` 为该边的设备像素矩形，宽度取垂直于边的尺寸。
    pub(super) fn stroked_side(
        &mut self,
        side: usize,
        [x1, y1, x2, y2]: [i64; 4],
        line: BorderLine,
        color: [u8; 4],
        scale: f64,
    ) {
        let horizontal = side % 2 == 0;
        let (start, end, across, width) = if horizontal {
            (x1, x2, y1, y2 - y1)
        } else {
            (y1, y2, x1, x2 - x1)
        };
        let length = end - start;
        if length <= 0 || width <= 0 {
            return;
        }
        let axis = SideAxis { horizontal, scale };
        // 描边宽度覆盖 [across, across + width]：Blink 取中线 `y1 + thickness / 2`，
        // 奇数宽度时再给整数中线加 0.5，覆盖范围仍是整条边带。
        let band = [across as f64, (across + width) as f64];
        let thickness = width as f32;
        let dash = dash_effect(line, thickness, length as f32, false);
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
        let half = f64::from(thickness) / 2.;
        let center = (band[0] + band[1]) / 2.;
        let round = dash.is_some_and(|d| d.round);
        let segments = dash.and_then(|d| dash_segments(d.on, d.off, span));
        let Some(segments) = segments else {
            // 不加虚线效果，或 Skia 拒绝 / 放弃这组间隔（见 `dash_segments`）：按原描边整段实画。
            // `SetupPaintDashPathEffect` 的端帽照样生效：粗点线的圆头各伸出半个线宽。
            let (a, b) = (f64::from(p1), f64::from(p2));
            if round {
                let r = axis.rect([a - half, b + half], [center - half, center + half]);
                let corner = half / scale;
                self.box_item(r, [[corner; 2]; 4], None, color);
            } else {
                self.box_item(axis.rect([a, b], band), [[0.; 2]; 4], None, color);
            }
            return;
        };
        for (d0, d1) in segments {
            let a = f64::from(p1 + direction * d0);
            let b = f64::from(p1 + direction * d1);
            if round {
                // 零长度实段配圆头端点：以该点为圆心、直径为线宽的圆。
                let r = axis.rect([a - half, a + half], [center - half, center + half]);
                let corner = half / scale;
                self.box_item(r, [[corner; 2]; 4], None, color);
            } else if d1 > d0 {
                self.box_item(axis.rect([a, b], band), [[0.; 2]; 4], None, color);
            }
        }
    }

    /// 结束一层图层（与 `push` / `push_path` / `push_outside` 配对）。
    pub(super) fn pop_layer(&mut self) {
        self.commands.push(Command::Pop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dashed(line: BorderLine) -> Edge {
        Edge {
            color: [0, 0, 0, 255],
            line,
            top_left: true,
        }
    }

    #[test]
    fn thin_dashes_use_three_to_two_ratio_and_best_gap() {
        // 1px 虚线：段长 3、间隔 2，100 像素长时按 Blink 取最接近 2 的间隔。
        let dash = dash_effect(BorderLine::Dashed, 1., 100., false).unwrap();
        assert_eq!(dash.on, 3.);
        assert!(!dash.round);
        let count = ((100. + dash.off) / (dash.on + dash.off)).round();
        assert!((count * dash.on + (count - 1.) * dash.off - 100.).abs() < 1e-3);
    }

    #[test]
    fn short_dashed_line_is_solid() {
        assert_eq!(dash_effect(BorderLine::Dashed, 3., 12., false), None);
    }

    #[test]
    fn thick_dots_are_round() {
        let dash = dash_effect(BorderLine::Dotted, 4., 40., false).unwrap();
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
    fn dash_segments_alternate_like_sk_dash_path() {
        // 实段 3、空段 2，全长 12：[0, 3]、[5, 8]、[10, 12]（末段截到全长）。
        assert_eq!(
            dash_segments(3., 2., 12.),
            Some(vec![(0., 3.), (5., 8.), (10., 12.)])
        );
        // 零长实段（圆点）：起点落在全长之内才画。
        assert_eq!(dash_segments(0., 4., 8.), Some(vec![(0., 0.), (4., 4.)]));
    }

    #[test]
    fn invalid_or_excessive_dashes_fall_back_to_solid() {
        // `ValidDashPath`：间隔无穷大（开放路径只放得下一段时 `SelectBestDashGap` 除以零）、
        // 全为 0 或为负都不加虚线效果。
        assert_eq!(dash_segments(0., f32::INFINITY, 8.), None);
        assert_eq!(dash_segments(0., 0., 8.), None);
        assert_eq!(dash_segments(-1., 3., 8.), None);
        // 段数超过 `kMaxDashCount`：极小的间隔或极长的线都直接放弃，不逐段累加。
        assert_eq!(dash_segments(0., 1e-30, 1.), None);
        assert_eq!(dash_segments(1., 1., 1e9), None);
    }

    #[test]
    fn huge_dashed_side_terminates_with_a_solid_fill() {
        // 回归：单精度累加 `distance += period` 在 2^25 之后加不动 2 像素的周期，原来会死循环。
        // 1 亿像素长的 1px 虚线超过 `kMaxDashCount`，按 Skia 放弃虚线、整段实画。
        let mut scene = Scene::new(1., super::super::RasterMode::Portable);
        scene.stroked_side(
            0,
            [0, 0, 100_000_000, 1],
            BorderLine::Dashed,
            [0, 0, 0, 255],
            1.,
        );
        assert_eq!(scene.commands.len(), 1);
        assert!(matches!(
            &scene.commands[0],
            Command::Box { rect, widths: None, .. } if rect.width == 100_000_000.
        ));
        // 圆点线放弃虚线时保留圆头端帽：实画的长条两端各伸出半个线宽并带圆角。
        let mut scene = Scene::new(1., super::super::RasterMode::Portable);
        scene.stroked_side(
            0,
            [0, 0, 100_000_000, 6],
            BorderLine::Dotted,
            [0, 0, 0, 255],
            1.,
        );
        assert_eq!(scene.commands.len(), 1);
        assert!(matches!(
            &scene.commands[0],
            Command::Box { rect, radii, .. } if rect.x == 0. && radii[0] == [3., 3.]
        ));
    }

    #[test]
    fn double_needs_three_device_pixels() {
        assert_eq!(BorderLine::Double.effective(2), BorderLine::Solid);
        assert_eq!(BorderLine::Double.effective(3), BorderLine::Double);
        assert_eq!(BorderLine::Groove.effective(1), BorderLine::Solid);
        assert_eq!(BorderLine::Ridge.effective(2), BorderLine::Ridge);
    }

    #[test]
    fn closed_path_counts_one_gap_per_dash() {
        // 闭合 100 像素、段长 6 间隔 3：开放路径 11 段 10 隔，闭合路径段数与间隔数相等。
        let open = best_dash_gap(100., 6., 3., false);
        let closed = best_dash_gap(100., 6., 3., true);
        assert!((open - 3.4).abs() < 1e-4);
        assert!((closed - (100. - 11. * 6.) / 11.).abs() < 1e-4);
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
            [dashed(BorderLine::Dashed); 4],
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
            [dashed(BorderLine::Double); 4],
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
