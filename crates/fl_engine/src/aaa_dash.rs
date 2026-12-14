//! Skia 虚线路径效果的纯 Rust 逐位移植：`SkDashPathEffect::Make` → `SkDashImpl`，
//! `SkDashPath::InternalFilter` 与 `SkDashImpl::onAsPoints`。Blink 的虚线 / 点线边框和
//! `StrokeStyle`（`StyledStrokeData::SetupPaintDashPathEffect`）经这里落地。
//!
//! 对照源码：Chrome 158 DEPS 钉的 Skia 提交 `3279352fdf1fbbd01a6dd024a52d3f178a6d5f07`：
//! - `src/utils/SkDashPath.cpp`：`find_first_interval`、`CalcDashParameters`（负相位翻转、
//!   `SkScalarMod`）、`outset_for_stroke`、`adjust_zero_length_line`、`clip_line`、`cull_path`
//!   （直线与矩形，矩形按边累计 double 相位）、`SpecialLineRec`（平头直线直接生成四边形并把
//!   `SkStrokeRec` 改为填充）、`InternalFilter`（闭合矩形首尾都落在实段时补的微小直角、
//!   `kMaxDashCount = 1000000`、double 累计弧长、闭合轮廓跳过首段并在末尾补回）、
//!   `ValidDashPath`；
//! - `src/effects/SkDashPathEffect.cpp`：`SkDashImpl` 构造（`CalcDashParameters`）、
//!   `onFilterPath`、`cull_line`（设备裁剪矩形经 CTM 逆映射回本地坐标）、`onAsPoints`
//!   （等长且为整数的一对间隔、平头、保持矩形的矩阵：切成中点 + 首尾不完整的矩形）；
//! - `src/core/SkPathEffect.cpp`：`filterPath` / `asPoints` 直接转发。
//!
//! 浮点按 C++ 的求值顺序逐步写出；`SkScalarMod` 为 `fmodf`、double 相位用 `fmod`，均取 `libm`。

use super::draw::{invert_matrix, map_rect, rect_stays_rect};
use super::geom::distance;
use super::measure::PathMeasure;
use super::stroke::{Cap, Join, RecStyle};
use super::{rect_contour, Path, Pt, Verb};
use tiny_skia::Transform;

/// `SkDashPath::kMaxDashCount`。
const MAX_DASH_COUNT: f32 = 1_000_000.;
/// `SK_ScalarNearlyZero`。
const SCALAR_NEARLY_ZERO: f32 = 1.0 / 4096.0;

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

/// `SkScalarMod`：`fmodf`。
fn scalar_mod(x: f32, y: f32) -> f32 {
    libm::fmodf(x, y)
}

/// `SkScalarNearlyEqual(x, y)`：容差 `SK_ScalarNearlyZero`。
fn nearly_equal(x: f32, y: f32) -> bool {
    (x - y).abs() <= SCALAR_NEARLY_ZERO
}

fn is_even(x: usize) -> bool {
    x & 1 == 0
}

/// `SkStrokeRec`：路径效果与描边共用的描边描述。`width` 按 Skia 约定：填充为 −1、hairline 为 0。
#[derive(Clone, Copy, Debug)]
pub(crate) struct StrokeRec {
    pub(crate) style: RecStyle,
    pub(crate) width: f32,
    pub(crate) cap: Cap,
    pub(crate) join: Join,
    pub(crate) miter: f32,
    pub(crate) res_scale: f32,
}

impl StrokeRec {
    /// `SkStrokeRec::setFillStyle`。
    fn set_fill_style(&mut self) {
        self.style = RecStyle::Fill;
        self.width = -1.;
    }
}

/// `SkDashImpl`：间隔表与由相位推出的起始参数。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Dash {
    intervals: Vec<f32>,
    phase: f32,
    initial_dash_length: f32,
    initial_dash_index: usize,
    interval_length: f32,
}

/// `SkPathEffectBase::PointData`：`asPoints` 的结果。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PointData {
    /// `fSize`：每个点所代表矩形的半宽 / 半高。
    pub(crate) size: Pt,
    /// `fPoints`：完整实段的中点。
    pub(crate) points: Vec<Pt>,
    /// `fFirst` / `fLast`：首尾不完整的实段（`SkPath::Rect`），为空时 `None`。
    pub(crate) first: Option<[f32; 4]>,
    pub(crate) last: Option<[f32; 4]>,
    /// `kCircles_PointFlag`（`onAsPoints` 要求平头，实际恒为 false）。
    pub(crate) circles: bool,
}

/// `find_first_interval`。
fn find_first_interval(intervals: &[f32], mut phase: f32) -> (f32, usize) {
    for (i, &gap) in intervals.iter().enumerate() {
        if phase > gap || (phase == gap && gap != 0.) {
            phase -= gap;
        } else {
            return (gap - phase, i);
        }
    }
    // 累计误差让相位看起来比总长还大时，只能吞下这个误差。
    (intervals[0], 0)
}

/// `SkDashPath::ValidDashPath`。
fn valid_dash_path(phase: f32, intervals: &[f32]) -> bool {
    if intervals.len() < 2 || intervals.len() & 1 != 0 {
        return false;
    }
    let mut length = 0.0_f32;
    for &interval in intervals {
        if interval < 0. {
            return false;
        }
        length += interval;
    }
    length > 0. && phase.is_finite() && length.is_finite()
}

/// `outset_for_stroke`。
fn outset_for_stroke(rect: [f32; 4], rec: &StrokeRec) -> [f32; 4] {
    let mut radius = rec.width / 2.;
    if radius == 0. {
        // hairline
        radius = 1.;
    }
    if rec.join == Join::Miter {
        radius *= rec.miter;
    }
    [
        rect[0] - radius,
        rect[1] - radius,
        rect[2] + radius,
        rect[3] + radius,
    ]
}

/// `adjust_zero_length_line`：零长直线把终点往外推一点，让描边能画出端帽。
fn adjust_zero_length_line(pts: &mut [Pt; 2]) {
    let bump = if 1.001_f32 < pts[1].x {
        pts[1].x
    } else {
        1.001
    };
    pts[1].x += bump * SCALAR_NEARLY_ZERO;
}

/// `SkPath::isLine`：恰好是 move + line。
fn path_line(p: &Path) -> Option<[Pt; 2]> {
    (p.verbs.len() == 2 && p.verbs[0] == Verb::Move && p.verbs[1] == Verb::Line)
        .then(|| [p.pts[0], p.pts[1]])
}

/// `SkPath::isRect(nullptr)`。
fn path_is_rect(p: &Path) -> bool {
    let mut line = false;
    for v in &p.verbs {
        match v {
            Verb::Line => line = true,
            Verb::Quad | Verb::Conic | Verb::Cubic => return false,
            Verb::Move | Verb::Close => {}
        }
    }
    rect_contour(&p.pts, &p.verbs, line).is_some()
}

/// `clip_line`：只处理水平 / 竖直线，按相位把超出裁剪矩形的部分切掉。
fn clip_line(pts: &mut [Pt; 2], bounds: [f32; 4], interval_length: f32, prior_phase: f32) -> bool {
    let dx = pts[1].x - pts[0].x;
    let dy = pts[1].y - pts[0].y;
    if dx != 0. && dy != 0. {
        return false;
    }
    // 0 调整水平线，1 调整竖直线。
    let vertical = dy != 0.;
    let get = |p: Pt| if vertical { p.y } else { p.x };
    let mut min_xy = get(pts[0]);
    let mut max_xy = get(pts[1]);
    let swapped = max_xy < min_xy;
    if swapped {
        std::mem::swap(&mut min_xy, &mut max_xy);
    }
    let (left_top, right_bottom) = if vertical {
        (bounds[1], bounds[3])
    } else {
        (bounds[0], bounds[2])
    };
    if max_xy < left_top || min_xy > right_bottom {
        return false;
    }
    if min_xy < left_top {
        min_xy = left_top - scalar_mod(left_top - min_xy, interval_length);
        if !swapped {
            // 矩形按前面各边累计的相位调整。
            min_xy -= prior_phase;
        }
    }
    if max_xy > right_bottom {
        max_xy = right_bottom + scalar_mod(max_xy - right_bottom, interval_length);
        if swapped {
            max_xy += prior_phase;
        }
    }
    if swapped {
        std::mem::swap(&mut min_xy, &mut max_xy);
    }
    if vertical {
        pts[0].y = min_xy;
        pts[1].y = max_xy;
    } else {
        pts[0].x = min_xy;
        pts[1].x = max_xy;
    }
    if min_xy == max_xy {
        adjust_zero_length_line(pts);
    }
    true
}

/// `cull_path`：只处理直线与矩形；返回裁短后的路径。
fn cull_path(
    src: &Path,
    rec: &StrokeRec,
    cull: Option<[f32; 4]>,
    interval_length: f32,
) -> Option<Path> {
    let mut builder = Path::new();
    let Some(cull) = cull else {
        if let Some(mut pts) = path_line(src) {
            if pts[0] == pts[1] {
                adjust_zero_length_line(&mut pts);
                builder.move_to(pts[0].x, pts[0].y);
                builder.line_to(pts[1].x, pts[1].y);
                return Some(builder);
            }
        }
        return None;
    };
    let bounds = outset_for_stroke(cull, rec);
    if let Some(mut pts) = path_line(src) {
        if clip_line(&mut pts, bounds, interval_length, 0.) {
            builder.move_to(pts[0].x, pts[0].y);
            builder.line_to(pts[1].x, pts[1].y);
            return Some(builder);
        }
        return None;
    }
    if path_is_rect(src) {
        // 拆成四条边分别裁剪；累计未裁剪的边长（double）以保持相位。
        let mut accum = 0.0_f64;
        for [a, b] in rect_edges(src) {
            let v = pt(b.x - a.x, b.y - a.y);
            let mut pts = [a, b];
            let prior = libm::fmod(accum, f64::from(interval_length)) as f32;
            if clip_line(&mut pts, bounds, interval_length, prior) {
                // clip_line 可能改了起点：与上一段终点不同就另起一段。
                if builder.pts.last() != Some(&pts[0]) {
                    builder.move_to(pts[0].x, pts[0].y);
                }
                builder.line_to(pts[1].x, pts[1].y);
            }
            accum += f64::from((v.x + v.y).abs());
        }
        return (!builder.verbs.is_empty()).then_some(builder);
    }
    None
}

/// `SkPath::Iter(src, false)` 在 move 之后连续读到的直线（含 close 自动补的闭合边）。
fn rect_edges(src: &Path) -> Vec<[Pt; 2]> {
    let mut edges = Vec::new();
    let Some(&first) = src.pts.first() else {
        return edges;
    };
    let mut cur = first;
    let mut pi = 1;
    for &v in src.verbs.iter().skip(1) {
        match v {
            Verb::Line => {
                let next = src.pts[pi];
                edges.push([cur, next]);
                cur = next;
                pi += 1;
            }
            Verb::Close => {
                // autoClose：末点不等于起点时先补一条直线。
                if cur != first {
                    edges.push([cur, first]);
                }
                break;
            }
            _ => break,
        }
    }
    edges
}

/// `SpecialLineRec`：平头直线的虚线直接生成四边形。
struct SpecialLineRec {
    pts: [Pt; 2],
    tangent: Pt,
    normal: Pt,
    path_length: f32,
}

impl SpecialLineRec {
    /// `SpecialLineRec::init`：成立时把 `rec` 改为填充。
    fn init(
        src: &Path,
        rec: &mut StrokeRec,
        interval_count: usize,
        interval_length: f32,
    ) -> Option<Self> {
        if rec.style == RecStyle::Hairline {
            return None;
        }
        let pts = path_line(src)?;
        // 圆头 / 方头以后也许能放宽。
        if rec.cap != Cap::Butt {
            return None;
        }
        let path_length = distance(pts[0], pts[1]);
        let mut tangent = pt(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
        if tangent.x == 0. && tangent.y == 0. {
            return None;
        }
        let inv = 1.0_f32 / path_length;
        tangent = pt(tangent.x * inv, tangent.y * inv);
        if !(tangent.x.is_finite() && tangent.y.is_finite()) {
            return None;
        }
        // SkPointPriv::RotateCCW：(x, y) → (y, −x)。
        let half = rec.width / 2.;
        let normal = pt(tangent.y * half, -tangent.x * half);
        let mut pt_count = path_length * interval_count as f32 / interval_length;
        if MAX_DASH_COUNT < pt_count {
            pt_count = MAX_DASH_COUNT;
        }
        if pt_count.is_nan() {
            return None;
        }
        rec.set_fill_style();
        Some(SpecialLineRec {
            pts,
            tangent,
            normal,
            path_length,
        })
    }

    /// `SpecialLineRec::addSegment`：`addPolygon(pts, 4, false)`。
    fn add_segment(&self, d0: f32, mut d1: f32, path: &mut Path) {
        if d1 > self.path_length {
            d1 = self.path_length;
        }
        let x0 = self.pts[0].x + self.tangent.x * d0;
        let x1 = self.pts[0].x + self.tangent.x * d1;
        let y0 = self.pts[0].y + self.tangent.y * d0;
        let y1 = self.pts[0].y + self.tangent.y * d1;
        let n = self.normal;
        path.move_to(x0 + n.x, y0 + n.y);
        path.line_to(x1 + n.x, y1 + n.y);
        path.line_to(x1 - n.x, y1 - n.y);
        path.line_to(x0 - n.x, y0 - n.y);
    }
}

impl Dash {
    /// `SkDashPathEffect::Make(intervals, phase)`：间隔无效时没有效果。
    pub(crate) fn new(intervals: &[f32], phase: f32) -> Option<Dash> {
        if !valid_dash_path(phase, intervals) {
            return None;
        }
        // SkDashPath::CalcDashParameters（带 adjustedPhase）。
        let mut len = 0.0_f32;
        for &interval in intervals {
            len += interval;
        }
        let mut phase = phase;
        if phase < 0. {
            phase = -phase;
            if phase > len {
                phase = scalar_mod(phase, len);
            }
            phase = len - phase;
            // 有限精度下相减后可能正好等于 len（crbug.com/124652）。
            if phase == len {
                phase = 0.;
            }
        } else if phase >= len {
            phase = scalar_mod(phase, len);
        }
        let (initial_dash_length, initial_dash_index) = find_first_interval(intervals, phase);
        Some(Dash {
            intervals: intervals.to_vec(),
            phase,
            initial_dash_length,
            initial_dash_index,
            interval_length: len,
        })
    }

    /// `SkDashImpl::onFilterPath` → `SkDashPath::InternalFilter`（允许改写 `rec`）。
    /// 返回 `None` 表示效果没有接管（调用方改用原路径）；`Some` 为虚线化后的路径。
    pub(crate) fn filter_path(
        &self,
        src: &Path,
        rec: &mut StrokeRec,
        cull: Option<[f32; 4]>,
    ) -> Option<Path> {
        let mut dst = Path::new();
        if src.pts.is_empty() {
            return Some(dst);
        }
        let count = self.intervals.len();
        // 要填充的源路径不做虚线。
        if matches!(rec.style, RecStyle::Fill | RecStyle::StrokeAndFill) {
            return None;
        }
        let intervals = &self.intervals;
        let mut dash_count = 0.0_f32;
        let culled = cull_path(src, rec, cull, self.interval_length);
        let src_ref: &Path;
        let storage;
        if let Some(mut builder) = culled {
            // 闭合矩形以实段开始、又以实段结束：补上起点处的拐角（skbug.com/40038693）。
            if path_is_rect(src)
                && src.verbs.last() == Some(&Verb::Close)
                && is_even(self.initial_dash_index)
            {
                let path_length = PathMeasure::new(src, false, rec.res_scale).length();
                let mut end_phase = scalar_mod(path_length + self.phase, self.interval_length);
                let mut index = 0_usize;
                while end_phase > intervals[index] {
                    end_phase -= intervals[index];
                    index += 1;
                    if index == count {
                        // 相减下溢时按正好走完整个间隔表处理（crbug.com/875494）。
                        end_phase = 0.;
                        break;
                    }
                }
                // 结束在实段内，或正好结束在空段的开头。
                if is_even(index) == (end_phase > 0.) {
                    let src_pts = &src.pts;
                    let mid = src_pts[0];
                    let mut last = src_pts.len() - 1;
                    while mid == src_pts[last] {
                        last -= 1;
                    }
                    let mut next = 1;
                    while mid == src_pts[next] {
                        next += 1;
                    }
                    let tiny = SCALAR_NEARLY_ZERO;
                    let v = pt(
                        (mid.x - src_pts[last].x) * tiny,
                        (mid.y - src_pts[last].y) * tiny,
                    );
                    builder.move_to(mid.x - v.x, mid.y - v.y);
                    builder.line_to(mid.x, mid.y);
                    let v = pt(
                        (mid.x - src_pts[next].x) * tiny,
                        (mid.y - src_pts[next].y) * tiny,
                    );
                    builder.line_to(mid.x - v.x, mid.y - v.y);
                }
            }
            storage = builder;
            src_ref = &storage;
        } else {
            src_ref = src;
        }
        let line_rec = SpecialLineRec::init(src_ref, rec, count >> 1, self.interval_length);
        let mut meas = PathMeasure::new(src_ref, false, rec.res_scale);
        loop {
            let mut skip_first_segment = meas.is_closed();
            let mut added_segment = false;
            let length = meas.length();
            let mut index = self.initial_dash_index;
            // 路径长 / 虚线长之比可以任意大：超过一百万段就放弃（crbug.com/165432）。
            dash_count += length * (count >> 1) as f32 / self.interval_length;
            if dash_count > MAX_DASH_COUNT {
                return None;
            }
            // double 累计，避免极端比例下单精度舍入导致死循环。
            let mut dist = 0.0_f64;
            let mut dlen = f64::from(self.initial_dash_length);
            while dist < f64::from(length) {
                added_segment = false;
                if is_even(index) && !skip_first_segment {
                    added_segment = true;
                    if let Some(lr) = &line_rec {
                        lr.add_segment(dist as f32, (dist + dlen) as f32, &mut dst);
                    } else {
                        meas.get_segment(dist as f32, (dist + dlen) as f32, &mut dst, true);
                    }
                }
                dist += dlen;
                // 只在第一圈尊重跳过首段。
                skip_first_segment = false;
                index += 1;
                if index == count {
                    index = 0;
                }
                dlen = f64::from(intervals[index]);
            }
            // 闭合轮廓以实段结束：接上开头跳过的那一段。
            if meas.is_closed()
                && is_even(self.initial_dash_index)
                && self.initial_dash_length >= 0.
            {
                meas.get_segment(0., self.initial_dash_length, &mut dst, !added_segment);
            }
            if !meas.next_contour() {
                break;
            }
        }
        Some(dst)
    }

    /// `SkDashImpl::onAsPoints`：把一条水平 / 竖直的平头虚线拆成等大的点（矩形）与首尾不完整段。
    /// `cull` 为设备空间的裁剪包围盒。
    pub(crate) fn as_points(
        &self,
        src: [Pt; 2],
        rec: &StrokeRec,
        ts: &Transform,
        cull: [f32; 4],
    ) -> Option<PointData> {
        // 宽度 < 0 为填充、= 0 为 hairline，都不行。
        if rec.width <= 0. {
            return None;
        }
        let iv = &self.intervals;
        if iv.len() != 2
            || !nearly_equal(iv[0], iv[1])
            || iv[0] != iv[0].floor()
            || iv[1] != iv[1].floor()
        {
            return None;
        }
        if rec.cap != Cap::Butt {
            return None;
        }
        if !rect_stays_rect(ts) {
            return None;
        }
        let mut pts = src;
        if !cull_line(&mut pts, rec, ts, cull, self.interval_length) {
            return None;
        }
        let length = distance(pts[1], pts[0]);
        let mut tangent = pt(pts[1].x - pts[0].x, pts[1].y - pts[0].y);
        if tangent.x == 0. && tangent.y == 0. {
            return None;
        }
        let inv = 1. / length;
        tangent = pt(tangent.x * inv, tangent.y * inv);
        let mut is_x_axis = true;
        let size;
        if nearly_equal(1., tangent.x) || nearly_equal(-1., tangent.x) {
            size = pt(iv[0] / 2., rec.width / 2.);
        } else if nearly_equal(1., tangent.y) || nearly_equal(-1., tangent.y) {
            size = pt(rec.width / 2., iv[0] / 2.);
            is_x_axis = false;
        } else if rec.cap != Cap::Round {
            // 斜线没有轴对齐的盒子。
            return None;
        } else {
            // Skia 在这里不设 `fSize`（圆点不看盒子尺寸）；平头的要求已在上面排除了这条分支。
            size = pt(0., 0.);
        }
        // `kCircles_PointFlag`：圆头。与 Skia 3279352f 一样，上面要求平头，所以恒为 false；
        // 按源码保留，Skia 放开圆头时圆点由 `draw_line` 的圆点分支绘制。
        let circles = rec.cap == Cap::Round;
        let clamped_initial = if self.initial_dash_length < length {
            self.initial_dash_length
        } else {
            length
        };
        let mut num_points = 0_usize;
        let mut len2 = length;
        if clamped_initial > 0. || self.initial_dash_index == 0 {
            if self.initial_dash_index == 0 {
                if clamped_initial > 0. {
                    if clamped_initial >= iv[0] {
                        // 不完整的首段
                        num_points += 1;
                    }
                    len2 -= clamped_initial;
                }
                // 同时跳过第一个空段。
                len2 -= iv[1];
                if len2 < 0. {
                    len2 = 0.;
                }
            } else {
                // 跳过开头不完整的空段。
                len2 -= clamped_initial;
            }
        }
        let num_intervals = len2 / self.interval_length;
        if !num_intervals.is_finite() || num_intervals > MAX_DASH_COUNT {
            return None;
        }
        let mut num_mid_points = num_intervals.floor() as i32;
        num_points += num_mid_points as usize;
        len2 -= num_mid_points as f32 * self.interval_length;
        let mut partial_last = false;
        if len2 > 0. {
            if len2 < iv[0] {
                partial_last = true;
            } else {
                num_mid_points += 1;
                num_points += 1;
            }
        }
        let mut out = PointData {
            size,
            points: Vec::with_capacity(num_points),
            first: None,
            last: None,
            circles,
        };
        let half_w = rec.width / 2.;
        let block = |x: f32, y: f32, along: f32| -> [f32; 4] {
            let (hw, hh) = if is_x_axis {
                (along, half_w)
            } else {
                (half_w, along)
            };
            [x - hw, y - hh, x + hw, y + hh]
        };
        let mut dist = 0.0_f32;
        if clamped_initial > 0. || self.initial_dash_index == 0 {
            if self.initial_dash_index == 0 {
                if clamped_initial > 0. {
                    // 不完整的首段
                    let x = pts[0].x + tangent.x * (clamped_initial / 2.);
                    let y = pts[0].y + tangent.y * (clamped_initial / 2.);
                    if clamped_initial < iv[0] {
                        out.first = Some(block(x, y, clamped_initial / 2.));
                    } else {
                        out.points.push(pt(x, y));
                    }
                    dist += clamped_initial;
                }
                // 再跳过后面的空段。
                dist += iv[1];
            } else {
                dist += clamped_initial;
            }
        }
        if num_mid_points != 0 {
            dist += iv[0] / 2.;
            for _ in 0..num_mid_points {
                let x = pts[0].x + tangent.x * dist;
                let y = pts[0].y + tangent.y * dist;
                out.points.push(pt(x, y));
                dist += self.interval_length;
            }
            dist -= iv[0] / 2.;
        }
        if partial_last {
            // 不完整的末段
            let temp = length - dist;
            let x = pts[0].x + tangent.x * (dist + (temp / 2.));
            let y = pts[0].y + tangent.y * (dist + (temp / 2.));
            out.last = Some(block(x, y, temp / 2.));
        }
        Some(out)
    }
}

/// `cull_line`（SkDashPathEffect.cpp）：把水平 / 竖直线裁到（逆映射回本地坐标的）裁剪矩形，保持相位。
fn cull_line(
    pts: &mut [Pt; 2],
    rec: &StrokeRec,
    ts: &Transform,
    cull: [f32; 4],
    interval_length: f32,
) -> bool {
    let dx = pts[1].x - pts[0].x;
    let dy = pts[1].y - pts[0].y;
    if (dx != 0. && dy != 0.) || (dx == 0. && dy == 0.) {
        return false;
    }
    let bounds = outset_for_stroke(cull, rec);
    // 裁剪矩形在设备空间，点在 CTM 定义的本地坐标里。
    let Some(inv) = invert_matrix(ts) else {
        return false;
    };
    let bounds = map_rect(&inv, bounds);
    let (lo, hi, a, b) = if dx != 0. {
        (bounds[0], bounds[2], pts[0].x, pts[1].x)
    } else {
        (bounds[1], bounds[3], pts[0].y, pts[1].y)
    };
    let d = if dx != 0. { dx } else { dy };
    let (mut min, mut max) = if d < 0. { (b, a) } else { (a, b) };
    if max <= lo || min >= hi {
        return false;
    }
    if min < lo {
        min = lo - scalar_mod(lo - min, interval_length);
    }
    if max > hi {
        max = hi + scalar_mod(max - hi, interval_length);
    }
    if d < 0. {
        std::mem::swap(&mut min, &mut max);
    }
    if dx != 0. {
        pts[0].x = min;
        pts[1].x = max;
    } else {
        pts[0].y = min;
        pts[1].y = max;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke_rec(width: f32, cap: Cap) -> StrokeRec {
        StrokeRec {
            style: if width == 0. {
                RecStyle::Hairline
            } else {
                RecStyle::Stroke
            },
            width,
            cap,
            join: Join::Miter,
            miter: 4.,
            res_scale: 1.,
        }
    }

    #[test]
    fn negative_phase_wraps_and_picks_the_interval() {
        let d = Dash::new(&[6., 4.], -3.).unwrap();
        // 相位 −3 等价于 7：落在第二个间隔（空段）里，剩 3。
        assert_eq!(d.phase, 7.);
        assert_eq!(d.initial_dash_index, 1);
        assert_eq!(d.initial_dash_length, 3.);
        assert!(Dash::new(&[1.], 0.).is_none());
        assert!(Dash::new(&[0., 0.], 0.).is_none());
        assert!(Dash::new(&[2., -1.], 0.).is_none());
    }

    #[test]
    fn butt_line_dashes_become_filled_quads() {
        let d = Dash::new(&[4., 2.], 0.).unwrap();
        let mut line = Path::new();
        line.move_to(0., 5.);
        line.line_to(15., 5.);
        let mut rec = stroke_rec(2., Cap::Butt);
        let out = d.filter_path(&line, &mut rec, None).unwrap();
        // SpecialLineRec：样式改为填充，0–4、6–10、12–15 三段四边形。
        assert_eq!(rec.style, RecStyle::Fill);
        let moves: Vec<Pt> = out
            .verbs
            .iter()
            .zip(0..)
            .filter(|(v, _)| **v == Verb::Move)
            // 每个动词恰好一个点：动词下标即点下标。
            .map(|(_, i)| out.pts[i])
            .collect();
        assert_eq!(moves, vec![pt(0., 4.), pt(6., 4.), pt(12., 4.)]);
        assert_eq!(out.pts[out.pts.len() - 3], pt(15., 4.));
    }

    #[test]
    fn round_cap_line_keeps_stroking_the_segments() {
        let d = Dash::new(&[0., 6.], 0.).unwrap();
        let mut line = Path::new();
        line.move_to(0., 0.);
        line.line_to(0., 13.);
        let mut rec = stroke_rec(3., Cap::Round);
        let out = d.filter_path(&line, &mut rec, None).unwrap();
        // 零长实段：每段是 move + 零长 line（端帽画成圆点），位于 0、6、12。
        assert_eq!(rec.style, RecStyle::Stroke);
        assert_eq!(out.verbs.iter().filter(|v| **v == Verb::Move).count(), 3);
        assert_eq!(out.pts[4], pt(0., 12.));
    }

    #[test]
    fn closed_rect_dash_wraps_around_the_start_corner() {
        // 周长 40，间隔 (5, 5)：起点落在实段、终点也在实段，起点拐角补成连续的一段。
        let d = Dash::new(&[5., 5.], 0.).unwrap();
        let mut r = Path::new();
        r.add_rect([0., 0., 10., 10.], 0);
        let mut rec = stroke_rec(2., Cap::Butt);
        let out = d
            .filter_path(&r, &mut rec, Some([-50., -50., 50., 50.]))
            .unwrap();
        assert_eq!(rec.style, RecStyle::Stroke);
        assert!(!out.verbs.is_empty());
    }

    #[test]
    fn square_dots_take_the_points_fast_path() {
        let d = Dash::new(&[2., 2.], 0.).unwrap();
        let rec = stroke_rec(2., Cap::Butt);
        let pd = d
            .as_points(
                [pt(0., 1.), pt(11., 1.)],
                &rec,
                &Transform::identity(),
                [0., 0., 100., 100.],
            )
            .unwrap();
        // 0–2 实、2–4 空 …：完整的点在 1、5、9（首段完整，计为点），末尾 10–11 落在空段。
        assert_eq!(pd.size, pt(1., 1.));
        assert_eq!(pd.points, vec![pt(1., 1.), pt(5., 1.), pt(9., 1.)]);
        assert_eq!(pd.first, None);
        assert_eq!(pd.last, None);
        // 圆头与不等长间隔都不走快路径。
        assert!(d
            .as_points(
                [pt(0., 1.), pt(11., 1.)],
                &stroke_rec(2., Cap::Round),
                &Transform::identity(),
                [0., 0., 100., 100.]
            )
            .is_none());
        let uneven = Dash::new(&[3., 2.], 0.).unwrap();
        assert!(uneven
            .as_points(
                [pt(0., 1.), pt(11., 1.)],
                &rec,
                &Transform::identity(),
                [0., 0., 100., 100.]
            )
            .is_none());
    }
}
