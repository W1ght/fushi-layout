//! Skia 路径测量的纯 Rust 逐位移植：`SkContourMeasureIter` / `SkContourMeasure` 与
//! `SkPathMeasure`，供虚线路径效果（`aaa_dash.rs`）按弧长切段。
//!
//! 对照源码：Chrome 158 DEPS 钉的 Skia 提交 `3279352fdf1fbbd01a6dd024a52d3f178a6d5f07`：
//! - `src/core/SkContourMeasure.cpp`：`tValue2Scalar`（`kMaxTValue = 0x3FFFFFFF`）、
//!   `SkContourMeasure_segTo`、`tspan_big_enough`、`quad_too_curvy` / `conic_too_curvy` /
//!   `cubic_too_curvy`（`CHEAP_DIST_LIMIT = 0.5`，容差再除以 `resScale`）、`kMaxRecursionDepth = 8`、
//!   `compute_line_seg` / `compute_quad_segs` / `compute_conic_segs` / `compute_cubic_segs`、
//!   `buildSegments`、`compute_pos_tan`（只用位置）、`SkTKSearch`、`distanceToSegment`、
//!   `getSegment`、`Segment::Next`；
//! - `src/core/SkPathMeasure.cpp`：构造时取第一条轮廓、`getLength`、`isClosed`、`nextContour`、
//!   `getSegment`。
//!
//! 圆锥曲线在点表里占三个位置：权重写进 `(w, 0)`，后接两个控制点，与 Skia 一致。

use super::geom::{distance, scalar_interp, Conic};
use super::stroke::{eval_cubic_pos, eval_quad_at};
use super::{chop_cubic_at, chop_quad_at, pts_in_verb, Path, Pt, Verb};

/// `kMaxTValue`。
const MAX_T_VALUE: i32 = 0x3FFF_FFFF;
/// `CHEAP_DIST_LIMIT`。
const CHEAP_DIST_LIMIT: f32 = 0.5;
/// `kMaxRecursionDepth`。
const MAX_RECURSION_DEPTH: i32 = 8;

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

/// `tValue2Scalar`：`t · (1.0f / (float)kMaxTValue)`。
fn t_value_to_scalar(t: i32) -> f32 {
    let reciprocal = 1.0_f32 / (MAX_T_VALUE as f32);
    (t as f32) * reciprocal
}

/// `tspan_big_enough`：`tspan >> 10`（非零即足够大）。
fn tspan_big_enough(tspan: i32) -> bool {
    (tspan >> 10) != 0
}

/// `SkSegType`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SegType {
    Line,
    Quad,
    Cubic,
    Conic,
}

/// `SkContourMeasure::Segment`。
#[derive(Clone, Copy, Debug)]
struct Segment {
    /// 到本段末端的累计弧长。
    distance: f32,
    /// 本段起点在点表中的下标。
    pt_index: usize,
    /// 本段末端的参数，`0..=kMaxTValue`。
    t_value: i32,
    kind: SegType,
}

impl Segment {
    fn scalar_t(&self) -> f32 {
        t_value_to_scalar(self.t_value)
    }
}

/// `quad_too_curvy`。
fn quad_too_curvy(pts: &[Pt; 3], tolerance: f32) -> bool {
    let dx = (pts[1].x / 2.) - (((pts[0].x + pts[2].x) / 2.) / 2.);
    let dy = (pts[1].y / 2.) - (((pts[0].y + pts[2].y) / 2.) / 2.);
    std_max(dx.abs(), dy.abs()) > tolerance
}

/// `conic_too_curvy`。
fn conic_too_curvy(first: Pt, mid_t: Pt, last: Pt, tolerance: f32) -> bool {
    let mid_ends = pt((first.x + last.x) * 0.5, (first.y + last.y) * 0.5);
    let dx = mid_t.x - mid_ends.x;
    let dy = mid_t.y - mid_ends.y;
    std_max(dx.abs(), dy.abs()) > tolerance
}

/// `cheap_dist_exceeds_limit`。
fn cheap_dist_exceeds_limit(p: Pt, x: f32, y: f32, tolerance: f32) -> bool {
    std_max((x - p.x).abs(), (y - p.y).abs()) > tolerance
}

/// `cubic_too_curvy`：控制点与弦三等分点的切比雪夫距离。
fn cubic_too_curvy(pts: &[Pt; 4], tolerance: f32) -> bool {
    let third = 1.0_f32 / 3.;
    let two_thirds = 1.0_f32 * 2. / 3.;
    cheap_dist_exceeds_limit(
        pts[1],
        scalar_interp(pts[0].x, pts[3].x, third),
        scalar_interp(pts[0].y, pts[3].y, third),
        tolerance,
    ) || cheap_dist_exceeds_limit(
        pts[2],
        scalar_interp(pts[0].x, pts[3].x, two_thirds),
        scalar_interp(pts[0].y, pts[3].y, two_thirds),
        tolerance,
    )
}

/// `std::max`：`(a < b) ? b : a`。
fn std_max(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}

/// `SkContourMeasure`：一条轮廓的分段表、点表、总长与是否闭合。
#[derive(Clone, Debug)]
pub(super) struct ContourMeasure {
    segments: Vec<Segment>,
    pts: Vec<Pt>,
    length: f32,
    closed: bool,
}

/// `SkContourMeasureIter::Impl`。
pub(super) struct ContourMeasureIter<'a> {
    path: &'a Path,
    /// 下一个要读的动词下标。
    verb: usize,
    /// 每个动词首点在 `path.pts` 中的下标（`Move` 指向它自己的点，其余指向前一个点）。
    offsets: Vec<usize>,
    tolerance: f32,
    force_closed: bool,
    valid: bool,
    segments: Vec<Segment>,
    pts: Vec<Pt>,
}

impl<'a> ContourMeasureIter<'a> {
    /// `SkContourMeasureIter(path, forceClosed, resScale)`：路径含非有限点时没有轮廓。
    pub(super) fn new(path: &'a Path, force_closed: bool, res_scale: f32) -> Self {
        let mut offsets = Vec::with_capacity(path.verbs.len());
        let mut off = 0_usize;
        for &v in &path.verbs {
            // SkPathPriv::RangeIter：move 的点数组从它自己的点开始，其余动词从前一个点开始。
            offsets.push(if v == Verb::Move {
                off
            } else {
                off.wrapping_sub(1)
            });
            off += pts_in_verb(v);
        }
        let valid = path.pts.iter().all(|p| p.x.is_finite() && p.y.is_finite());
        ContourMeasureIter {
            path,
            verb: 0,
            offsets,
            // CHEAP_DIST_LIMIT * sk_ieee_float_divide(1.0f, resScale)
            tolerance: CHEAP_DIST_LIMIT * (1.0 / res_scale),
            force_closed,
            valid,
            segments: Vec::new(),
            pts: Vec::new(),
        }
    }

    fn has_next_segments(&self) -> bool {
        self.verb < self.path.verbs.len()
    }

    /// `SkContourMeasureIter::next`：跳过长度为零的轮廓。
    pub(super) fn next_contour(&mut self) -> Option<ContourMeasure> {
        if !self.valid {
            return None;
        }
        while self.has_next_segments() {
            if let Some(cm) = self.build_segments() {
                return Some(cm);
            }
        }
        None
    }

    fn push_segment(&mut self, distance: f32, pt_index: usize, kind: SegType, t_value: i32) {
        self.segments.push(Segment {
            distance,
            pt_index,
            t_value,
            kind,
        });
    }

    /// `compute_line_seg`。
    fn compute_line_seg(&mut self, p0: Pt, p1: Pt, dist: f32, pt_index: usize) -> f32 {
        let d = distance(p0, p1);
        let prev = dist;
        let dist = dist + d;
        if dist > prev {
            self.push_segment(dist, pt_index, SegType::Line, MAX_T_VALUE);
        }
        dist
    }

    /// `compute_quad_segs`。
    fn compute_quad_segs(
        &mut self,
        pts: &[Pt; 3],
        mut dist: f32,
        mint: i32,
        maxt: i32,
        pt_index: usize,
        depth: i32,
    ) -> f32 {
        if depth < MAX_RECURSION_DEPTH
            && tspan_big_enough(maxt.wrapping_sub(mint))
            && quad_too_curvy(pts, self.tolerance)
        {
            let halft = mint.wrapping_add(maxt) >> 1;
            // SkChopQuadAtHalf
            let tmp = chop_quad_at(pts, 0.5);
            let depth = depth + 1;
            dist = self.compute_quad_segs(
                &[tmp[0], tmp[1], tmp[2]],
                dist,
                mint,
                halft,
                pt_index,
                depth,
            );
            dist = self.compute_quad_segs(
                &[tmp[2], tmp[3], tmp[4]],
                dist,
                halft,
                maxt,
                pt_index,
                depth,
            );
        } else {
            let d = distance(pts[0], pts[2]);
            let prev = dist;
            dist += d;
            if dist > prev {
                self.push_segment(dist, pt_index, SegType::Quad, maxt);
            }
        }
        dist
    }

    /// `compute_conic_segs`。
    #[allow(clippy::too_many_arguments)]
    fn compute_conic_segs(
        &mut self,
        conic: &Conic,
        mut dist: f32,
        mint: i32,
        min_pt: Pt,
        maxt: i32,
        max_pt: Pt,
        pt_index: usize,
        depth: i32,
    ) -> f32 {
        let halft = mint.wrapping_add(maxt) >> 1;
        let half_pt = conic.eval_at(t_value_to_scalar(halft));
        if !(half_pt.x.is_finite() && half_pt.y.is_finite()) {
            return dist;
        }
        if depth < MAX_RECURSION_DEPTH
            && tspan_big_enough(maxt.wrapping_sub(mint))
            && conic_too_curvy(min_pt, half_pt, max_pt, self.tolerance)
        {
            let depth = depth + 1;
            dist =
                self.compute_conic_segs(conic, dist, mint, min_pt, halft, half_pt, pt_index, depth);
            dist =
                self.compute_conic_segs(conic, dist, halft, half_pt, maxt, max_pt, pt_index, depth);
        } else {
            let d = distance(min_pt, max_pt);
            let prev = dist;
            dist += d;
            if dist > prev {
                self.push_segment(dist, pt_index, SegType::Conic, maxt);
            }
        }
        dist
    }

    /// `compute_cubic_segs`。
    fn compute_cubic_segs(
        &mut self,
        pts: &[Pt; 4],
        mut dist: f32,
        mint: i32,
        maxt: i32,
        pt_index: usize,
        depth: i32,
    ) -> f32 {
        if depth < MAX_RECURSION_DEPTH
            && tspan_big_enough(maxt.wrapping_sub(mint))
            && cubic_too_curvy(pts, self.tolerance)
        {
            let halft = mint.wrapping_add(maxt) >> 1;
            // SkChopCubicAtHalf
            let mut tmp = [pt(0., 0.); 7];
            chop_cubic_at(pts, &mut tmp, 0.5);
            let depth = depth + 1;
            dist = self.compute_cubic_segs(
                &[tmp[0], tmp[1], tmp[2], tmp[3]],
                dist,
                mint,
                halft,
                pt_index,
                depth,
            );
            dist = self.compute_cubic_segs(
                &[tmp[3], tmp[4], tmp[5], tmp[6]],
                dist,
                halft,
                maxt,
                pt_index,
                depth,
            );
        } else {
            let d = distance(pts[0], pts[3]);
            let prev = dist;
            dist += d;
            if dist > prev {
                self.push_segment(dist, pt_index, SegType::Cubic, maxt);
            }
        }
        dist
    }

    /// `buildSegments`：读到下一个 move（不消费它）或路径末尾为止。
    fn build_segments(&mut self) -> Option<ContourMeasure> {
        // ptIndex 从 −1 开始，move 时加一；用 wrapping 表示与 C++ 的 int 一致。
        let mut pt_index = usize::MAX;
        let mut dist = 0.0_f32;
        let mut have_seen_close = self.force_closed;
        let mut have_seen_move = false;
        self.segments.clear();
        self.pts.clear();
        let path = self.path;
        let mut weight_index = path.verbs[..self.verb]
            .iter()
            .filter(|&&v| v == Verb::Conic)
            .count();
        while self.verb < path.verbs.len() {
            let verb = path.verbs[self.verb];
            if have_seen_move && verb == Verb::Move {
                break;
            }
            let o = self.offsets[self.verb];
            match verb {
                Verb::Move => {
                    pt_index = pt_index.wrapping_add(1);
                    self.pts.push(path.pts[o]);
                    have_seen_move = true;
                }
                Verb::Line => {
                    let prev = dist;
                    dist = self.compute_line_seg(path.pts[o], path.pts[o + 1], dist, pt_index);
                    if dist > prev {
                        self.pts.push(path.pts[o + 1]);
                        pt_index = pt_index.wrapping_add(1);
                    }
                }
                Verb::Quad => {
                    let q = [path.pts[o], path.pts[o + 1], path.pts[o + 2]];
                    let prev = dist;
                    dist = self.compute_quad_segs(&q, dist, 0, MAX_T_VALUE, pt_index, 0);
                    if dist > prev {
                        self.pts.extend([q[1], q[2]]);
                        pt_index = pt_index.wrapping_add(2);
                    }
                }
                Verb::Conic => {
                    let w = path.weights[weight_index];
                    let conic = Conic {
                        pts: [path.pts[o], path.pts[o + 1], path.pts[o + 2]],
                        w,
                    };
                    let prev = dist;
                    dist = self.compute_conic_segs(
                        &conic,
                        dist,
                        0,
                        conic.pts[0],
                        MAX_T_VALUE,
                        conic.pts[2],
                        pt_index,
                        0,
                    );
                    if dist > prev {
                        // 权重存进下一个点，后接两个控制点：
                        // SkConic(pts[0], pts[2], pts[3], weight = pts[1].fX)。
                        self.pts.push(pt(conic.w, 0.));
                        self.pts.extend([conic.pts[1], conic.pts[2]]);
                        pt_index = pt_index.wrapping_add(3);
                    }
                }
                Verb::Cubic => {
                    let c = [
                        path.pts[o],
                        path.pts[o + 1],
                        path.pts[o + 2],
                        path.pts[o + 3],
                    ];
                    let prev = dist;
                    dist = self.compute_cubic_segs(&c, dist, 0, MAX_T_VALUE, pt_index, 0);
                    if dist > prev {
                        self.pts.extend([c[1], c[2], c[3]]);
                        pt_index = pt_index.wrapping_add(3);
                    }
                }
                Verb::Close => have_seen_close = true,
            }
            if verb == Verb::Conic {
                weight_index += 1;
            }
            self.verb += 1;
        }
        if !dist.is_finite() || self.segments.is_empty() {
            return None;
        }
        if have_seen_close {
            let prev = dist;
            let first = self.pts[0];
            dist = self.compute_line_seg(self.pts[pt_index], first, dist, pt_index);
            if dist > prev {
                self.pts.push(first);
            }
        }
        Some(ContourMeasure {
            segments: std::mem::take(&mut self.segments),
            pts: std::mem::take(&mut self.pts),
            length: dist,
            closed: have_seen_close,
        })
    }
}

/// `SkContourMeasure_segTo`：把 [startT, stopT] 这一段接到 `dst` 上。
fn seg_to(pts: &[Pt], kind: SegType, start_t: f32, stop_t: f32, dst: &mut Path) {
    if start_t == stop_t {
        if !dst.verbs.is_empty() {
            // 零长度的实段补一条零长直线，交给描边按端帽处理。
            if let Some(&last) = dst.pts.last() {
                dst.line_to(last.x, last.y);
            }
        }
        return;
    }
    match kind {
        SegType::Line => {
            if stop_t == 1. {
                dst.line_to(pts[1].x, pts[1].y);
            } else {
                dst.line_to(
                    scalar_interp(pts[0].x, pts[1].x, stop_t),
                    scalar_interp(pts[0].y, pts[1].y, stop_t),
                );
            }
        }
        SegType::Quad => {
            let q = [pts[0], pts[1], pts[2]];
            if start_t == 0. {
                if stop_t == 1. {
                    dst.quad_to(q[1].x, q[1].y, q[2].x, q[2].y);
                } else {
                    let t0 = chop_quad_at(&q, stop_t);
                    dst.quad_to(t0[1].x, t0[1].y, t0[2].x, t0[2].y);
                }
            } else {
                let t0 = chop_quad_at(&q, start_t);
                if stop_t == 1. {
                    dst.quad_to(t0[3].x, t0[3].y, t0[4].x, t0[4].y);
                } else {
                    let t1 =
                        chop_quad_at(&[t0[2], t0[3], t0[4]], (stop_t - start_t) / (1. - start_t));
                    dst.quad_to(t1[1].x, t1[1].y, t1[2].x, t1[2].y);
                }
            }
        }
        SegType::Conic => {
            let conic = Conic {
                pts: [pts[0], pts[2], pts[3]],
                w: pts[1].x,
            };
            let emit = |dst: &mut Path, c: &Conic| {
                dst.conic_to(c.pts[1].x, c.pts[1].y, c.pts[2].x, c.pts[2].y, c.w);
            };
            if start_t == 0. {
                if stop_t == 1. {
                    emit(dst, &conic);
                } else if let Some(tmp) = conic.chop_at(stop_t) {
                    emit(dst, &tmp[0]);
                }
            } else if stop_t == 1. {
                if let Some(tmp) = conic.chop_at(start_t) {
                    emit(dst, &tmp[1]);
                }
            } else {
                let tmp = conic.chop_at_range(start_t, stop_t);
                emit(dst, &tmp);
            }
        }
        SegType::Cubic => {
            let c = [pts[0], pts[1], pts[2], pts[3]];
            let mut t0 = [pt(0., 0.); 7];
            if start_t == 0. {
                if stop_t == 1. {
                    dst.cubic_to(c[1].x, c[1].y, c[2].x, c[2].y, c[3].x, c[3].y);
                } else {
                    chop_cubic_at(&c, &mut t0, stop_t);
                    dst.cubic_to(t0[1].x, t0[1].y, t0[2].x, t0[2].y, t0[3].x, t0[3].y);
                }
            } else {
                chop_cubic_at(&c, &mut t0, start_t);
                if stop_t == 1. {
                    dst.cubic_to(t0[4].x, t0[4].y, t0[5].x, t0[5].y, t0[6].x, t0[6].y);
                } else {
                    let mut t1 = [pt(0., 0.); 7];
                    chop_cubic_at(&t0[3..7], &mut t1, (stop_t - start_t) / (1. - start_t));
                    dst.cubic_to(t1[1].x, t1[1].y, t1[2].x, t1[2].y, t1[3].x, t1[3].y);
                }
            }
        }
    }
}

/// `compute_pos_tan` 的位置部分。
fn compute_pos(pts: &[Pt], kind: SegType, t: f32) -> Pt {
    match kind {
        SegType::Line => pt(
            scalar_interp(pts[0].x, pts[1].x, t),
            scalar_interp(pts[0].y, pts[1].y, t),
        ),
        SegType::Quad => eval_quad_at(&[pts[0], pts[1], pts[2]], t),
        SegType::Conic => Conic {
            pts: [pts[0], pts[2], pts[3]],
            w: pts[1].x,
        }
        .eval_at(t),
        SegType::Cubic => eval_cubic_pos(&[pts[0], pts[1], pts[2], pts[3]], t),
    }
}

/// `SkTKSearch<Segment, SkScalar>`：按 `fDistance` 二分；未命中时返回插入位置的按位取反。
fn tk_search(base: &[Segment], key: f32) -> i32 {
    if base.is_empty() {
        return !0;
    }
    let mut lo = 0_u32;
    let mut hi = (base.len() - 1) as u32;
    while lo < hi {
        let mid = hi.wrapping_add(lo) >> 1;
        if base[mid as usize].distance < key {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    if base[hi as usize].distance < key {
        hi = hi.wrapping_add(1);
        hi = !hi;
    } else if key < base[hi as usize].distance {
        hi = !hi;
    }
    hi as i32
}

impl ContourMeasure {
    /// `SkContourMeasure::length`。
    pub(super) fn length(&self) -> f32 {
        self.length
    }

    /// `SkContourMeasure::isClosed`。
    pub(super) fn is_closed(&self) -> bool {
        self.closed
    }

    /// `distanceToSegment`：返回段下标与段内参数 t。
    fn distance_to_segment(&self, distance: f32) -> (usize, f32) {
        let mut index = tk_search(&self.segments, distance);
        // 命中与否都不在乎：为负时按位取反。
        index ^= index >> 31;
        let index = index as usize;
        let seg = self.segments[index];
        let mut start_t = 0.0_f32;
        let mut start_d = 0.0_f32;
        if index > 0 {
            let prev = self.segments[index - 1];
            start_d = prev.distance;
            if prev.pt_index == seg.pt_index {
                start_t = prev.scalar_t();
            }
        }
        let t =
            start_t + (seg.scalar_t() - start_t) * (distance - start_d) / (seg.distance - start_d);
        (index, t)
    }

    /// `Segment::Next`：跳到下一个点表起点不同的段。
    fn next_segment(&self, index: usize) -> usize {
        let pt_index = self.segments[index].pt_index;
        let mut i = index;
        loop {
            i += 1;
            if self.segments[i].pt_index != pt_index {
                return i;
            }
        }
    }

    /// `SkContourMeasure::getSegment(startD, stopD, dst, startWithMoveTo)`。
    pub(super) fn get_segment(
        &self,
        mut start_d: f32,
        mut stop_d: f32,
        dst: &mut Path,
        start_with_move_to: bool,
    ) -> bool {
        let length = self.length;
        if start_d < 0. {
            start_d = 0.;
        }
        if stop_d > length {
            stop_d = length;
        }
        // 同时挡住 NaN。
        if start_d.partial_cmp(&stop_d).is_none_or(|o| o.is_gt()) {
            return false;
        }
        if self.segments.is_empty() {
            return false;
        }
        let (mut seg, mut start_t) = self.distance_to_segment(start_d);
        if !start_t.is_finite() {
            return false;
        }
        let (stop_seg, stop_t) = self.distance_to_segment(stop_d);
        if !stop_t.is_finite() {
            return false;
        }
        let at = |i: usize| -> (&[Pt], SegType) {
            let s = self.segments[i];
            (&self.pts[s.pt_index..], s.kind)
        };
        if start_with_move_to {
            let (pts, kind) = at(seg);
            let p = compute_pos(pts, kind, start_t);
            dst.move_to(p.x, p.y);
        }
        if self.segments[seg].pt_index == self.segments[stop_seg].pt_index {
            let (pts, kind) = at(seg);
            seg_to(pts, kind, start_t, stop_t, dst);
        } else {
            loop {
                let (pts, kind) = at(seg);
                seg_to(pts, kind, start_t, 1., dst);
                seg = self.next_segment(seg);
                start_t = 0.;
                if self.segments[seg].pt_index >= self.segments[stop_seg].pt_index {
                    break;
                }
            }
            let (pts, kind) = at(seg);
            seg_to(pts, kind, 0., stop_t, dst);
        }
        true
    }
}

/// `SkPathMeasure`：当前轮廓与后续轮廓的迭代器。
pub(super) struct PathMeasure<'a> {
    iter: ContourMeasureIter<'a>,
    contour: Option<ContourMeasure>,
}

impl<'a> PathMeasure<'a> {
    /// `SkPathMeasure(path, forceClosed, resScale)`：构造时即取第一条轮廓。
    pub(super) fn new(path: &'a Path, force_closed: bool, res_scale: f32) -> Self {
        let mut iter = ContourMeasureIter::new(path, force_closed, res_scale);
        let contour = iter.next_contour();
        PathMeasure { iter, contour }
    }

    /// `getLength`：没有轮廓时为 0。
    pub(super) fn length(&self) -> f32 {
        self.contour.as_ref().map_or(0., ContourMeasure::length)
    }

    /// `isClosed`。
    pub(super) fn is_closed(&self) -> bool {
        self.contour.as_ref().is_some_and(ContourMeasure::is_closed)
    }

    /// `getSegment`。
    pub(super) fn get_segment(
        &self,
        start_d: f32,
        stop_d: f32,
        dst: &mut Path,
        move_to: bool,
    ) -> bool {
        self.contour
            .as_ref()
            .is_some_and(|c| c.get_segment(start_d, stop_d, dst, move_to))
    }

    /// `nextContour`。
    pub(super) fn next_contour(&mut self) -> bool {
        self.contour = self.iter.next_contour();
        self.contour.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_rect_measures_its_perimeter_and_cuts_across_corners() {
        let mut p = Path::new();
        p.add_rect([0., 0., 10., 4.], 0);
        let m = PathMeasure::new(&p, false, 1.);
        assert_eq!(m.length(), 28.);
        assert!(m.is_closed());
        // 跨过右上角：从 (8, 0) 到 (10, 2)。
        let mut seg = Path::new();
        assert!(m.get_segment(8., 12., &mut seg, true));
        assert_eq!(seg.verbs, vec![Verb::Move, Verb::Line, Verb::Line]);
        assert_eq!(seg.pts, vec![pt(8., 0.), pt(10., 0.), pt(10., 2.)]);
    }

    #[test]
    fn zero_length_contours_are_skipped() {
        let mut p = Path::new();
        p.move_to(3., 3.);
        p.line_to(3., 3.);
        p.move_to(0., 0.);
        p.line_to(0., 5.);
        let mut m = PathMeasure::new(&p, false, 1.);
        assert_eq!(m.length(), 5.);
        assert!(!m.next_contour());
    }

    /// 圆的弧长：`SkContourMeasure` 按容差 0.5 / resScale 把圆锥拆成线段量长，结果是内接折线的
    /// 长度，比 2πr（62.83）短。期望值取自真实 Skia（skia-safe 0.158 的 `ContourMeasureIter`，
    /// 见 `oval_length_matches_skia`）。
    #[test]
    fn oval_length_matches_the_skia_chord_approximation() {
        let mut p = Path::new();
        p.add_oval([0., 0., 20., 20.], 0);
        let m = PathMeasure::new(&p, false, 1.);
        assert_eq!(m.length(), 62.42697);
    }

    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn oval_length_matches_skia() {
        let sk = skia_safe::Path::oval(skia_safe::Rect::new(0., 0., 20., 20.), None);
        let mut it = skia_safe::ContourMeasureIter::new(&sk, false, 1.);
        let expected = it.next().unwrap().length();
        let mut p = Path::new();
        p.add_oval([0., 0., 20., 20.], 0);
        let m = PathMeasure::new(&p, false, 1.);
        assert_eq!(m.length(), expected);
    }
}
