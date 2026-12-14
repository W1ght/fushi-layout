//! Skia 建边前的几何处理：`SkEdgeClipper` / `SkLineClipper` 的几何裁剪、
//! `SkAutoConicToQuads` 的圆锥曲线转二次、`SkChopMonoCubicAtY/X`（含 `SkCubics` / `SkQuads` 求根
//! 与 `SkBezierCubic` 细分）的逐位移植。
//!
//! 对照源码同 `aaa.rs`（Chrome 158 钉的 Skia `3279352f`）：
//! - `src/core/SkLineClipper.cpp`、`src/core/SkEdgeClipper.cpp`；
//! - `src/core/SkGeometry.cpp`（`SkChopQuadAtXExtrema`、`SkChopCubicAtXExtrema`、`SkConic::chop`、
//!   `computeQuadPOW2`、`chopIntoQuadsPOW2`、`SkChopMonoCubicAtY/X`）与 `SkGeometry.h`
//!   （`SkAutoConicToQuads::computeQuads`）；
//! - `src/core/SkCubics.cpp`、`src/core/SkQuads.cpp`、`src/core/SkBezierCurves.cpp`、
//!   `src/core/SkFloatingPoint.cpp`。
//!
//! 浮点按 C++ 的求值顺序逐步写出，不做乘加融合（Chrome 的 x86-64 基线构建没有 FMA 收缩）；
//! 源码里显式的 `std::fma` 用 `f64::mul_add`（正确舍入）；`acos` / `cos` / `cbrt` 用 `libm` crate。

use super::{chop_cubic_at, chop_cubic_at_y_extrema, chop_quad_at, chop_quad_at_y_extrema, Pt};

/// 裁剪矩形 `[left, top, right, bottom]`（`SkRect`）。
pub(super) type Clip = [f32; 4];

const L: usize = 0;
const T: usize = 1;
const R: usize = 2;
const B: usize = 3;

/// `SK_ScalarNearlyZero`。
const SCALAR_NEARLY_ZERO: f32 = 1.0 / 4096.0;

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

/// 交换 x 与 y：x 方向的极值切分与 y 方向逐通道等价。
fn transpose(p: Pt) -> Pt {
    pt(p.y, p.x)
}

/// `std::min(a, b)`：`(b < a) ? b : a`。
fn std_min(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}

/// `sk_float_midpoint`：在 double 里求中点。
fn midpoint(a: f32, b: f32) -> f32 {
    (0.5 * (f64::from(a) + f64::from(b))) as f32
}

/// `SkScalarNearlyZero`。
fn nearly_zero(x: f32) -> bool {
    x.abs() <= SCALAR_NEARLY_ZERO
}

/// `SkRect::BoundsOrEmpty`：点含非有限值时返回空矩形。
fn bounds_or_empty(pts: &[Pt]) -> Clip {
    if !pts.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        return [0.; 4];
    }
    let mut b = [pts[0].x, pts[0].y, pts[0].x, pts[0].y];
    for p in &pts[1..] {
        b[L] = std_min(b[L], p.x);
        b[T] = std_min(b[T], p.y);
        b[R] = if b[R] < p.x { p.x } else { b[R] };
        b[B] = if b[B] < p.y { p.y } else { b[B] };
    }
    b
}

// ───────────────────────────── x 极值切分（SkGeometry.cpp） ─────────────────────────────

/// `SkChopQuadAtXExtrema`。
pub(super) fn chop_quad_at_x_extrema(src: &[Pt; 3], dst: &mut [Pt; 5]) -> usize {
    let t = src.map(transpose);
    let mut d = [pt(0., 0.); 5];
    let n = chop_quad_at_y_extrema(&t, &mut d);
    *dst = d.map(transpose);
    n
}

/// `SkChopCubicAtXExtrema`。
pub(super) fn chop_cubic_at_x_extrema(src: &[Pt; 4], dst: &mut [Pt; 10]) -> usize {
    let t = src.map(transpose);
    let mut d = [pt(0., 0.); 10];
    let n = chop_cubic_at_y_extrema(&t, &mut d);
    *dst = d.map(transpose);
    n
}

fn first3(s: &[Pt]) -> [Pt; 3] {
    [s[0], s[1], s[2]]
}

fn first4(s: &[Pt]) -> [Pt; 4] {
    [s[0], s[1], s[2], s[3]]
}

// ───────────────────────────── SkLineClipper ─────────────────────────────

/// `SkLineClipper::kMaxPoints`。
pub(super) const LINE_MAX_POINTS: usize = 4;

fn pin_unsorted_f64(value: f64, mut l0: f64, mut l1: f64) -> f64 {
    if l1 < l0 {
        std::mem::swap(&mut l0, &mut l1);
    }
    if value < l0 {
        l0
    } else if value > l1 {
        l1
    } else {
        value
    }
}

fn pin_unsorted_f32(value: f32, mut l0: f32, mut l1: f32) -> f32 {
    if l1 < l0 {
        std::mem::swap(&mut l0, &mut l1);
    }
    if value < l0 {
        l0
    } else if value > l1 {
        l1
    } else {
        value
    }
}

/// `sect_with_horizontal`：直线与水平线 `y` 的交点 x。
fn sect_with_horizontal(src: &[Pt; 2], y: f32) -> f32 {
    let dy = src[1].y - src[0].y;
    if nearly_zero(dy) {
        midpoint(src[0].x, src[1].x)
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        let result = x0 + (f64::from(y) - y0) * (x1 - x0) / (y1 - y0);
        pin_unsorted_f64(result, x0, x1) as f32
    }
}

/// `sect_with_vertical`：直线与竖直线 `x` 的交点 y（不夹取）。
fn sect_with_vertical(src: &[Pt; 2], x: f32) -> f32 {
    let dx = src[1].x - src[0].x;
    if nearly_zero(dx) {
        midpoint(src[0].y, src[1].y)
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        (y0 + (f64::from(x) - x0) * (y1 - y0) / (x1 - x0)) as f32
    }
}

fn sect_clamp_with_vertical(src: &[Pt; 2], x: f32) -> f32 {
    let y = sect_with_vertical(src, x);
    pin_unsorted_f32(y, src[0].y, src[1].y)
}

/// `SkLineClipper::ClipLine`：把直线裁到 `clip` 内，左右越界部分压成竖直段（右侧可剔除）。
/// 结果是 `lines[0..=返回值]` 组成的折线。
pub(super) fn clip_line(
    pts: &[Pt; 2],
    clip: &Clip,
    lines: &mut [Pt; LINE_MAX_POINTS],
    can_cull_to_the_right: bool,
) -> usize {
    let (i0, i1) = if pts[0].y < pts[1].y { (0, 1) } else { (1, 0) };
    if pts[i1].y <= clip[T] {
        return 0;
    }
    if pts[i0].y >= clip[B] {
        return 0;
    }
    let mut tmp = *pts;
    if pts[i0].y < clip[T] {
        tmp[i0] = pt(sect_with_horizontal(pts, clip[T]), clip[T]);
    }
    if tmp[i1].y > clip[B] {
        tmp[i1] = pt(sect_with_horizontal(pts, clip[B]), clip[B]);
    }

    let mut storage = [pt(0., 0.); LINE_MAX_POINTS];
    let (i0, i1, mut reverse) = if pts[0].x < pts[1].x {
        (0, 1, false)
    } else {
        (1, 0, true)
    };
    let line_count;
    let result: &[Pt] = if tmp[i1].x <= clip[L] {
        tmp[0].x = clip[L];
        tmp[1].x = clip[L];
        reverse = false;
        line_count = 1;
        &tmp
    } else if tmp[i0].x >= clip[R] {
        if can_cull_to_the_right {
            return 0;
        }
        tmp[0].x = clip[R];
        tmp[1].x = clip[R];
        reverse = false;
        line_count = 1;
        &tmp
    } else {
        let mut r = 0;
        if tmp[i0].x < clip[L] {
            storage[r] = pt(clip[L], tmp[i0].y);
            r += 1;
            storage[r] = pt(clip[L], sect_clamp_with_vertical(&tmp, clip[L]));
        } else {
            storage[r] = tmp[i0];
        }
        r += 1;
        if tmp[i1].x > clip[R] {
            storage[r] = pt(clip[R], sect_clamp_with_vertical(&tmp, clip[R]));
            r += 1;
            storage[r] = pt(clip[R], tmp[i1].y);
        } else {
            storage[r] = tmp[i1];
        }
        line_count = r;
        &storage
    };
    if reverse {
        for i in 0..=line_count {
            lines[line_count - i] = result[i];
        }
    } else {
        lines[..=line_count].copy_from_slice(&result[..=line_count]);
    }
    line_count
}

// ───────────────────────────── SkEdgeClipper ─────────────────────────────

/// 裁剪后交给建边器的一段（`SkEdgeClipper::next` 的输出）。
#[derive(Clone, Copy, Debug)]
pub(super) enum Seg {
    Line([Pt; 2]),
    Quad([Pt; 3]),
    Cubic([Pt; 4]),
}

fn clamp_le(value: &mut f32, max: f32) {
    if *value > max {
        *value = max;
    }
}

fn clamp_ge(value: &mut f32, min: f32) {
    if *value < min {
        *value = min;
    }
}

/// `sort_increasing_Y`：单调段按 y 递增排列，返回是否反转了点序。
fn sort_increasing_y<const N: usize>(src: &[Pt; N]) -> ([Pt; N], bool) {
    if src[0].y > src[N - 1].y {
        let mut dst = *src;
        for i in 0..N {
            dst[i] = src[N - i - 1];
        }
        (dst, true)
    } else {
        (*src, false)
    }
}

/// `chopMonoQuadAt`：解单调二次曲线某一坐标分量等于 `target` 的 t。
fn chop_mono_quad_at(c0: f32, c1: f32, c2: f32, target: f32) -> Option<f32> {
    let a = c0 - c1 - c1 + c2;
    let b = 2. * (c1 - c0);
    let c = c0 - target;
    let mut roots = [0_f32; 2];
    let count = super::find_unit_quad_roots(a, b, c, &mut roots);
    (count != 0).then_some(roots[0])
}

fn chop_mono_quad_at_y(pts: &[Pt; 3], y: f32) -> Option<f32> {
    chop_mono_quad_at(pts[0].y, pts[1].y, pts[2].y, y)
}

fn chop_mono_quad_at_x(pts: &[Pt; 3], x: f32) -> Option<f32> {
    chop_mono_quad_at(pts[0].x, pts[1].x, pts[2].x, x)
}

/// `chop_quad_in_Y`：原地把单调二次曲线裁到 `clip` 的上下边之间。
fn chop_quad_in_y(pts: &mut [Pt; 3], clip: &Clip) {
    if pts[0].y < clip[T] {
        if let Some(t) = chop_mono_quad_at_y(pts, clip[T]) {
            let mut tmp = chop_quad_at(pts, t);
            tmp[2].y = clip[T];
            clamp_ge(&mut tmp[3].y, clip[T]);
            pts[0] = tmp[2];
            pts[1] = tmp[3];
        } else {
            for p in pts.iter_mut() {
                if p.y < clip[T] {
                    p.y = clip[T];
                }
            }
        }
    }
    if pts[2].y > clip[B] {
        if let Some(t) = chop_mono_quad_at_y(pts, clip[B]) {
            let mut tmp = chop_quad_at(pts, t);
            clamp_le(&mut tmp[1].y, clip[B]);
            tmp[2].y = clip[B];
            pts[1] = tmp[1];
            pts[2] = tmp[2];
        } else {
            for p in pts.iter_mut() {
                if p.y > clip[B] {
                    p.y = clip[B];
                }
            }
        }
    }
}

/// `mono_cubic_closestT`：数值求解失败时用二分逼近。`src` 是四个控制点的同一坐标分量。
fn mono_cubic_closest_t(src: [f32; 4], mut x: f32) -> f32 {
    let mut t = 0.5_f32;
    let mut last_t;
    let mut best_t = 0_f32;
    let mut step = 0.25_f32;
    let d = src[0];
    let a = src[3] + 3. * (src[1] - src[2]) - d;
    let b = 3. * (src[2] - src[1] - src[1] + d);
    let c = 3. * (src[1] - d);
    x -= d;
    let mut closest = f32::MAX;
    loop {
        let loc = ((a * t + b) * t + c) * t;
        let dist = (loc - x).abs();
        if closest > dist {
            closest = dist;
            best_t = t;
        }
        last_t = t;
        t += if loc < x { step } else { -step };
        step *= 0.5;
        if !(closest > 0.25 && last_t != t) {
            break;
        }
    }
    best_t
}

fn chop_cubic_at7(src: &[Pt; 4], t: f32) -> [Pt; 7] {
    let mut dst = [pt(0., 0.); 7];
    chop_cubic_at(src, &mut dst, t);
    dst
}

/// `chop_mono_cubic_at_y`。
fn chop_mono_cubic_at_y(src: &[Pt; 4], y: f32) -> [Pt; 7] {
    if let Some(dst) = chop_mono_cubic_at(src, y, true) {
        return dst;
    }
    chop_cubic_at7(
        src,
        mono_cubic_closest_t([src[0].y, src[1].y, src[2].y, src[3].y], y),
    )
}

/// `chop_mono_cubic_at_x`。
fn chop_mono_cubic_at_x(src: &[Pt; 4], x: f32) -> [Pt; 7] {
    if let Some(dst) = chop_mono_cubic_at(src, x, false) {
        return dst;
    }
    chop_cubic_at7(
        src,
        mono_cubic_closest_t([src[0].x, src[1].x, src[2].x, src[3].x], x),
    )
}

/// `chop_cubic_in_Y`：原地把单调三次曲线裁到 `clip` 的上下边之间。
fn chop_cubic_in_y(pts: &mut [Pt; 4], clip: &Clip) {
    if pts[0].y < clip[T] {
        let mut tmp = chop_mono_cubic_at_y(pts, clip[T]);
        // 数值切分不准时前三个 y 仍可能在上边之外：以后半段为猜测再切一次。
        if tmp[3].y < clip[T] && tmp[4].y < clip[T] && tmp[5].y < clip[T] {
            let tmp2 = [tmp[3], tmp[4], tmp[5], tmp[6]];
            tmp = chop_mono_cubic_at_y(&tmp2, clip[T]);
        }
        tmp[3].y = clip[T];
        clamp_ge(&mut tmp[4].y, clip[T]);
        pts[0] = tmp[3];
        pts[1] = tmp[4];
        pts[2] = tmp[5];
    }
    if pts[3].y > clip[B] {
        let mut tmp = chop_mono_cubic_at_y(pts, clip[B]);
        tmp[3].y = clip[B];
        clamp_le(&mut tmp[2].y, clip[B]);
        pts[1] = tmp[1];
        pts[2] = tmp[2];
        pts[3] = tmp[3];
    }
}

/// `too_big_for_reliable_float_math`。
fn too_big_for_reliable_float_math(r: &Clip) -> bool {
    let limit = (1 << 22) as f32;
    r[L] < -limit || r[T] < -limit || r[R] > limit || r[B] > limit
}

/// `SkEdgeClipper`：一次裁一段，输出若干直线 / 二次 / 三次段。
pub(super) struct EdgeClipper {
    pub(super) segs: Vec<Seg>,
    can_cull_to_the_right: bool,
}

impl EdgeClipper {
    pub(super) fn new(can_cull_to_the_right: bool) -> EdgeClipper {
        EdgeClipper {
            segs: Vec::new(),
            can_cull_to_the_right,
        }
    }

    fn append_line(&mut self, p0: Pt, p1: Pt) {
        self.segs.push(Seg::Line([p0, p1]));
    }

    fn append_vline(&mut self, x: f32, mut y0: f32, mut y1: f32, reverse: bool) {
        if reverse {
            std::mem::swap(&mut y0, &mut y1);
        }
        self.segs.push(Seg::Line([pt(x, y0), pt(x, y1)]));
    }

    fn append_quad(&mut self, pts: &[Pt; 3], reverse: bool) {
        if reverse {
            self.segs.push(Seg::Quad([pts[2], pts[1], pts[0]]));
        } else {
            self.segs.push(Seg::Quad(*pts));
        }
    }

    fn append_cubic(&mut self, pts: &[Pt; 4], reverse: bool) {
        if reverse {
            self.segs.push(Seg::Cubic([pts[3], pts[2], pts[1], pts[0]]));
        } else {
            self.segs.push(Seg::Cubic(*pts));
        }
    }

    /// `SkEdgeClipper::clipLine`。
    pub(super) fn clip_line(&mut self, p0: Pt, p1: Pt, clip: &Clip) -> bool {
        self.segs.clear();
        let mut lines = [pt(0., 0.); LINE_MAX_POINTS];
        let count = clip_line(&[p0, p1], clip, &mut lines, self.can_cull_to_the_right);
        for i in 0..count {
            self.append_line(lines[i], lines[i + 1]);
        }
        !self.segs.is_empty()
    }

    /// `SkEdgeClipper::clipMonoQuad`（x、y 均单调）。
    fn clip_mono_quad(&mut self, src: &[Pt; 3], clip: &Clip) {
        let (mut pts, mut reverse) = sort_increasing_y(src);
        if pts[2].y <= clip[T] || pts[0].y >= clip[B] {
            return;
        }
        chop_quad_in_y(&mut pts, clip);
        if pts[0].x > pts[2].x {
            pts.swap(0, 2);
            reverse = !reverse;
        }
        if pts[2].x <= clip[L] {
            self.append_vline(clip[L], pts[0].y, pts[2].y, reverse);
            return;
        }
        if pts[0].x >= clip[R] {
            if !self.can_cull_to_the_right {
                self.append_vline(clip[R], pts[0].y, pts[2].y, reverse);
            }
            return;
        }
        if pts[0].x < clip[L] {
            if let Some(t) = chop_mono_quad_at_x(&pts, clip[L]) {
                let mut tmp = chop_quad_at(&pts, t);
                self.append_vline(clip[L], tmp[0].y, tmp[2].y, reverse);
                tmp[2].x = clip[L];
                clamp_ge(&mut tmp[3].x, clip[L]);
                pts[0] = tmp[2];
                pts[1] = tmp[3];
            } else {
                self.append_vline(clip[L], pts[0].y, pts[2].y, reverse);
                return;
            }
        }
        if pts[2].x > clip[R] {
            if let Some(t) = chop_mono_quad_at_x(&pts, clip[R]) {
                let mut tmp = chop_quad_at(&pts, t);
                clamp_le(&mut tmp[1].x, clip[R]);
                tmp[2].x = clip[R];
                self.append_quad(&first3(&tmp), reverse);
                self.append_vline(clip[R], tmp[2].y, tmp[4].y, reverse);
            } else {
                pts[1].x = std_min(pts[1].x, clip[R]);
                pts[2].x = std_min(pts[2].x, clip[R]);
                self.append_quad(&pts, reverse);
            }
        } else {
            self.append_quad(&pts, reverse);
        }
    }

    /// `SkEdgeClipper::clipQuad`。
    pub(super) fn clip_quad(&mut self, src: &[Pt; 3], clip: &Clip) -> bool {
        self.segs.clear();
        let bounds = bounds_or_empty(src);
        // quick_reject
        if !(bounds[T] >= clip[B] || bounds[B] <= clip[T]) {
            let mut mono_y = [pt(0., 0.); 5];
            let count_y = chop_quad_at_y_extrema(src, &mut mono_y);
            for y in 0..=count_y {
                let mut mono_x = [pt(0., 0.); 5];
                let count_x = chop_quad_at_x_extrema(&first3(&mono_y[y * 2..]), &mut mono_x);
                for x in 0..=count_x {
                    self.clip_mono_quad(&first3(&mono_x[x * 2..]), clip);
                }
            }
        }
        !self.segs.is_empty()
    }

    /// `SkEdgeClipper::clipMonoCubic`（x、y 均单调）。
    fn clip_mono_cubic(&mut self, src: &[Pt; 4], clip: &Clip) {
        let (mut pts, mut reverse) = sort_increasing_y(src);
        if pts[3].y <= clip[T] || pts[0].y >= clip[B] {
            return;
        }
        chop_cubic_in_y(&mut pts, clip);
        if pts[0].x > pts[3].x {
            pts.swap(0, 3);
            pts.swap(1, 2);
            reverse = !reverse;
        }
        if pts[3].x <= clip[L] {
            self.append_vline(clip[L], pts[0].y, pts[3].y, reverse);
            return;
        }
        if pts[0].x >= clip[R] {
            if !self.can_cull_to_the_right {
                self.append_vline(clip[R], pts[0].y, pts[3].y, reverse);
            }
            return;
        }
        if pts[0].x < clip[L] {
            let mut tmp = chop_mono_cubic_at_x(&pts, clip[L]);
            self.append_vline(clip[L], tmp[0].y, tmp[3].y, reverse);
            tmp[3].x = clip[L];
            clamp_ge(&mut tmp[4].x, clip[L]);
            pts[0] = tmp[3];
            pts[1] = tmp[4];
            pts[2] = tmp[5];
        }
        if pts[3].x > clip[R] {
            let mut tmp = chop_mono_cubic_at_x(&pts, clip[R]);
            tmp[3].x = clip[R];
            clamp_le(&mut tmp[2].x, clip[R]);
            self.append_cubic(&first4(&tmp), reverse);
            self.append_vline(clip[R], tmp[3].y, tmp[6].y, reverse);
        } else {
            self.append_cubic(&pts, reverse);
        }
    }

    /// `SkEdgeClipper::clipCubic`。
    pub(super) fn clip_cubic(&mut self, src: &[Pt; 4], clip: &Clip) -> bool {
        self.segs.clear();
        let bounds = bounds_or_empty(src);
        if bounds[B] > clip[T] && bounds[T] < clip[B] {
            if too_big_for_reliable_float_math(&bounds) {
                // 坐标太大时无法可靠切分三次曲线，退化为首尾直线。
                return self.clip_line(src[0], src[3], clip);
            }
            let mut mono_y = [pt(0., 0.); 10];
            let count_y = chop_cubic_at_y_extrema(src, &mut mono_y);
            for y in 0..=count_y {
                let mut mono_x = [pt(0., 0.); 10];
                let count_x = chop_cubic_at_x_extrema(&first4(&mono_y[y * 3..]), &mut mono_x);
                for x in 0..=count_x {
                    self.clip_mono_cubic(&first4(&mono_x[x * 3..]), clip);
                }
            }
        }
        !self.segs.is_empty()
    }
}

// ───────────────────────────── 圆锥曲线转二次（SkConic） ─────────────────────────────

/// `SkConic::kMaxConicToQuadPOW2`。
const MAX_CONIC_TO_QUAD_POW2: i32 = 5;

#[derive(Clone, Copy)]
struct Conic {
    pts: [Pt; 3],
    w: f32,
}

fn bad_conic_w(w: f32) -> bool {
    w < 0. || !w.is_finite()
}

fn are_finite(pts: &[Pt]) -> bool {
    pts.iter().all(|p| p.x.is_finite() && p.y.is_finite())
}

/// `SkPointPriv::EqualsWithinTolerance(p1, p2)`：差向量无法归一化（全零或非有限）。
fn equals_within_tolerance(p1: Pt, p2: Pt) -> bool {
    let (dx, dy) = (p1.x - p2.x, p1.y - p2.y);
    !(dx.is_finite() && dy.is_finite() && (dx != 0. || dy != 0.))
}

impl Conic {
    /// `AS_QUAD_ERROR_SETUP`。
    fn quad_error(&self) -> (f32, f32) {
        let a = self.w - 1.;
        let k = a / (4. * (2. + a));
        let p = &self.pts;
        let x = k * (p[0].x - 2. * p[1].x + p[2].x);
        let y = k * (p[0].y - 2. * p[1].y + p[2].y);
        (x, y)
    }

    /// `SkConic::computeQuadPOW2`。
    fn compute_quad_pow2(&self, tol: f32) -> i32 {
        if tol < 0. || !tol.is_finite() || !are_finite(&self.pts) || bad_conic_w(self.w) {
            return 0;
        }
        let (x, y) = self.quad_error();
        let mut error = (x * x + y * y).sqrt();
        let mut pow2 = 0;
        while pow2 < MAX_CONIC_TO_QUAD_POW2 {
            if error <= tol {
                break;
            }
            error *= 0.25;
            pow2 += 1;
        }
        pow2
    }

    /// `SkConic::chop`（非 `SK_SUPPORT_LEGACY_CONIC_CHOP` 分支）。
    fn chop(&self) -> [Conic; 2] {
        let scale = 1. / (1. + self.w);
        let p = &self.pts;
        let t0 = pt(p[0].x * scale, p[0].y * scale);
        let ws = self.w * scale;
        let t1 = pt(p[1].x * ws, p[1].y * ws);
        let t2 = pt(p[2].x * scale, p[2].y * scale);
        let p1 = pt(t0.x + t1.x, t0.y + t1.y);
        let p3 = pt(t1.x + t2.x, t1.y + t2.y);
        let p2 = pt(
            0.5 * t0.x + t1.x + 0.5 * t2.x,
            0.5 * t0.y + t1.y + 0.5 * t2.y,
        );
        // subdivide_w_value
        let w = (0.5 + self.w * 0.5).sqrt();
        [
            Conic {
                pts: [p[0], p1, p2],
                w,
            },
            Conic {
                pts: [p2, p3, p[2]],
                w,
            },
        ]
    }
}

/// `between(a, b, c)`：b 位于 a、c 之间（含端点）。
fn between(a: f32, b: f32, c: f32) -> bool {
    (a - b) * (c - b) <= 0.
}

/// `subdivide`：递归切分，追加每段二次曲线的控制点与终点。
fn subdivide(src: &Conic, out: &mut Vec<Pt>, level: i32) {
    if level == 0 {
        out.push(src.pts[1]);
        out.push(src.pts[2]);
        return;
    }
    let mut dst = src.chop();
    let start_y = src.pts[0].y;
    let end_y = src.pts[2].y;
    if between(start_y, src.pts[1].y, end_y) {
        // 输入单调而输出不单调会让扫描转换卡死：保证切出的两段仍按 y 有序。
        let mid_y = dst[0].pts[2].y;
        if !between(start_y, mid_y, end_y) {
            let closer_y = if (mid_y - start_y).abs() < (mid_y - end_y).abs() {
                start_y
            } else {
                end_y
            };
            dst[0].pts[2].y = closer_y;
            dst[1].pts[0].y = closer_y;
        }
        if !between(start_y, dst[0].pts[1].y, dst[0].pts[2].y) {
            dst[0].pts[1].y = start_y;
        }
        if !between(dst[1].pts[0].y, dst[1].pts[1].y, end_y) {
            dst[1].pts[1].y = end_y;
        }
    }
    subdivide(&dst[0], out, level - 1);
    subdivide(&dst[1], out, level - 1);
}

/// `SkConic::chopIntoQuadsPOW2`：返回 `1 + 2·n` 个点（n 段二次曲线首尾相接）。
fn chop_into_quads_pow2(conic: &Conic, mut pow2: i32) -> Vec<Pt> {
    if bad_conic_w(conic.w) {
        pow2 = 0;
    }
    let mut pts = vec![conic.pts[0]];
    let mut done = false;
    if pow2 == MAX_CONIC_TO_QUAD_POW2 {
        let dst = conic.chop();
        // 第一次切分就得到两条直线时直接输出。
        if equals_within_tolerance(dst[0].pts[1], dst[0].pts[2])
            && equals_within_tolerance(dst[1].pts[0], dst[1].pts[1])
        {
            pts.extend([dst[0].pts[1], dst[0].pts[1], dst[0].pts[1], dst[1].pts[2]]);
            pow2 = 1;
            done = true;
        }
    }
    if !done {
        subdivide(conic, &mut pts, pow2);
    }
    let quad_count = 1_usize << pow2;
    let pt_count = 2 * quad_count + 1;
    if !are_finite(&pts[..pt_count]) {
        // 出现非有限值时把中间点钉到控制多边形的中点（首尾本就在端点上）。
        for p in &mut pts[1..pt_count - 1] {
            *p = conic.pts[1];
        }
    }
    pts.truncate(pt_count);
    pts
}

/// `SkAutoConicToQuads::computeQuads(pts, weight, tol)`：返回 `1 + 2·n` 个点。
pub(super) fn conic_to_quads(pts: &[Pt; 3], weight: f32, tol: f32) -> Vec<Pt> {
    if weight <= 0. {
        // 权重非正时把它当作两端点之间的直线（控制点取中点）。
        return vec![
            pts[0],
            pt((pts[0].x + pts[2].x) * 0.5, (pts[0].y + pts[2].y) * 0.5),
            pts[2],
        ];
    }
    let conic = Conic {
        pts: *pts,
        w: weight,
    };
    let pow2 = conic.compute_quad_pow2(tol);
    chop_into_quads_pow2(&conic, pow2)
}

// ───────────────────────────── 单调三次曲线按坐标切分（SkChopMonoCubicAtY/X） ─────────────────────────────

/// `sk_double_nearly_zero`。
fn double_nearly_zero(a: f64) -> bool {
    a == 0. || a.abs() < f64::from(f32::EPSILON)
}

/// `magnitude`：只保留指数位。
fn magnitude(a: f64) -> f64 {
    const EXTRACT_MAGNITUDE: u64 = 0x7FF0_0000_0000_0000;
    f64::from_bits(a.to_bits() & EXTRACT_MAGNITUDE)
}

/// `sk_doubles_nearly_equal_ulps(a, b, 16)`。
fn doubles_nearly_equal_ulps(a: f64, b: f64) -> bool {
    let max_ulps_diff = 16.0_f64;
    let max_magnitude = magnitude(a).max(f64::MIN_POSITIVE).max(magnitude(b));
    let tolerance = max_magnitude * (f64::EPSILON * (max_ulps_diff + 1.));
    a == b || (b - a).abs() < tolerance
}

/// `std::max(a, b)`：`(a < b) ? b : a`。
fn std_max_f64(a: f64, b: f64) -> f64 {
    if a < b {
        b
    } else {
        a
    }
}

/// `std::min(a, b)`：`(b < a) ? b : a`。
fn std_min_f64(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// `SkQuads::Discriminant`（四分之一判别式，带舍入误差修正）。
fn quad_discriminant(a: f64, b: f64, c: f64) -> f64 {
    let b2 = b * b;
    let ac = a * c;
    let rough = b2 - ac;
    if 3. * rough.abs() >= b2 + ac {
        return rough;
    }
    let b2_err = b.mul_add(b, -b2);
    let ac_err = a.mul_add(c, -ac);
    (b2 - ac) + (b2_err - ac_err)
}

/// `SkQuads::Roots`：`A·t² − 2B·t + C`（调用方传入 `-0.5·B`）。
fn quad_roots(a: f64, b: f64, c: f64) -> (f64, f64, f64) {
    let discriminant = quad_discriminant(a, b, c);
    if a == 0. {
        let root = if b == 0. {
            if c == 0. {
                f64::INFINITY
            } else {
                f64::NAN
            }
        } else {
            c / (2. * b)
        };
        return (discriminant, root, root);
    }
    if discriminant == 0. {
        return (discriminant, b / a, b / a);
    }
    if discriminant > 0. {
        let d = discriminant.sqrt();
        let r = if b > 0. { b + d } else { b - d };
        return (discriminant, r / a, c / r);
    }
    (discriminant, f64::NAN, f64::NAN)
}

/// `SkQuads::RootsReal`。
fn quad_roots_real(a: f64, b: f64, c: f64, solution: &mut [f64]) -> usize {
    // close_to_linear
    let linear = if a != 0. {
        (b / a).abs() >= 1.0e+16
    } else {
        true
    };
    if linear {
        // solve_linear(B, C)
        if double_nearly_zero(b) {
            solution[0] = 0.;
            return usize::from(double_nearly_zero(c));
        }
        solution[0] = -c / b;
        return usize::from(solution[0].is_finite());
    }
    let (discriminant, root0, root1) = quad_roots(a, -0.5 * b, c);
    if !discriminant.is_finite() || discriminant < 0. {
        return 0;
    }
    let zero_if_tiny = |x: f64| if double_nearly_zero(x) { 0. } else { x };
    let mut roots = 0;
    let r0 = zero_if_tiny(root0);
    if r0.is_finite() {
        solution[roots] = r0;
        roots += 1;
    }
    let r1 = zero_if_tiny(root1);
    if r1.is_finite() {
        solution[roots] = r1;
        roots += 1;
    }
    if roots == 2 && doubles_nearly_equal_ulps(solution[0], solution[1]) {
        roots = 1;
    }
    roots
}

/// `SkCubics::EvalAt`：`fma(t, fma(t, fma(t, A, B), C), D)`。
fn cubic_eval_at(a: f64, b: f64, c: f64, d: f64, t: f64) -> f64 {
    t.mul_add(t.mul_add(t.mul_add(a, b), c), d)
}

/// `SkCubics::RootsReal`。
fn cubic_roots_real(a: f64, b: f64, c: f64, d: f64, solution: &mut [f64; 3]) -> usize {
    // close_to_a_quadratic
    let close_to_quadratic = if double_nearly_zero(b) {
        double_nearly_zero(a)
    } else {
        (a / b).abs() < 1.0e-7
    };
    if close_to_quadratic {
        return quad_roots_real(b, c, d, solution);
    }
    if double_nearly_zero(d) {
        let mut num = quad_roots_real(a, b, c, solution);
        for i in 0..num {
            if double_nearly_zero(solution[i]) {
                return num;
            }
        }
        solution[num] = 0.;
        num += 1;
        return num;
    }
    if double_nearly_zero(a + b + c + d) {
        let mut num = quad_roots_real(a, a + b, -d, solution);
        for i in 0..num {
            if doubles_nearly_equal_ulps(solution[i], 1.) {
                return num;
            }
        }
        solution[num] = 1.;
        num += 1;
        return num;
    }
    let (ca, cb, cc) = {
        let inv_a = 1. / a;
        (b * inv_a, c * inv_a, d * inv_a)
    };
    let a2 = ca * ca;
    let q = (a2 - cb * 3.) / 9.;
    let r = (2. * a2 * ca - 9. * ca * cb + 27. * cc) / 54.;
    let r2 = r * r;
    let q3 = q * q * q;
    let r2_minus_q3 = r2 - q3;
    if !r2_minus_q3.is_finite() {
        return 0;
    }
    let adiv3 = ca / 3.;
    let nearly_equal = |x: f64, y: f64| {
        if double_nearly_zero(x) {
            double_nearly_zero(y)
        } else {
            doubles_nearly_equal_ulps(x, y)
        }
    };
    let mut n = 0;
    if r2_minus_q3 < 0. {
        // 三个实根。SkTPin(x, -1, 1) = max(-1, min(x, 1))。
        let pinned = std_max_f64(-1., std_min_f64(r / q3.sqrt(), 1.));
        let theta = libm::acos(pinned);
        let neg2_root_q = -2. * q.sqrt();
        let pi = std::f64::consts::PI;
        solution[n] = neg2_root_q * libm::cos(theta / 3.) - adiv3;
        n += 1;
        let r1 = neg2_root_q * libm::cos((theta + 2. * pi) / 3.) - adiv3;
        if !nearly_equal(solution[0], r1) {
            solution[n] = r1;
            n += 1;
        }
        let r2v = neg2_root_q * libm::cos((theta - 2. * pi) / 3.) - adiv3;
        if !nearly_equal(solution[0], r2v) && (n == 1 || !nearly_equal(solution[1], r2v)) {
            solution[n] = r2v;
            n += 1;
        }
    } else {
        // 一个实根。
        let sqrt_r2_minus_q3 = r2_minus_q3.sqrt();
        let mut big_a = r.abs() + sqrt_r2_minus_q3;
        big_a = libm::cbrt(big_a);
        if r > 0. {
            big_a = -big_a;
        }
        if !double_nearly_zero(big_a) {
            big_a += q / big_a;
        }
        solution[n] = big_a - adiv3;
        n += 1;
        if !double_nearly_zero(r2) && doubles_nearly_equal_ulps(r2, q3) {
            let rv = -big_a / 2. - adiv3;
            if !nearly_equal(solution[0], rv) {
                solution[n] = rv;
                n += 1;
            }
        }
    }
    n
}

/// `SkCubics::RootsValidT`：只保留 [0, 1] 内（端点附近吸附到端点）的根。
fn cubic_roots_valid_t(a: f64, b: f64, c: f64, d: f64, solution: &mut [f64; 3]) -> usize {
    let mut all = [0_f64; 3];
    let real = cubic_roots_real(a, b, c, d, &mut all);
    let mut found = 0;
    for &t in &all[..real] {
        if t <= 1.00005 && (t >= 1.0 || doubles_nearly_equal_ulps(t, 1.0)) {
            if (found < 1 || !doubles_nearly_equal_ulps(solution[0], 1.))
                && (found < 2 || !doubles_nearly_equal_ulps(solution[1], 1.))
            {
                solution[found] = 1.;
                found += 1;
            }
        } else if t >= -0.00005 && (t <= 0.0 || double_nearly_zero(t)) {
            if (found < 1 || !double_nearly_zero(solution[0]))
                && (found < 2 || !double_nearly_zero(solution[1]))
            {
                solution[found] = 0.;
                found += 1;
            }
        } else if t > 0.0 && t < 1.0 {
            solution[found] = t;
            found += 1;
        }
    }
    found
}

fn approximately_zero(x: f64) -> bool {
    x.abs() < 0.000_000_01
}

/// `find_extrema_valid_t`。
fn find_extrema_valid_t(a: f64, b: f64, c: f64, t: &mut [f64; 2]) -> usize {
    let mut roots = [0_f64; 2];
    let num = quad_roots_real(3. * a, 2. * b, c, &mut roots);
    let mut valid = 0;
    for &v in &roots[..num] {
        if (0. ..=1.0).contains(&v) {
            t[valid] = v;
            valid += 1;
        }
    }
    valid
}

/// `binary_search`：在 [start, stop] 上二分找根，失败返回 -1。
fn binary_search(a: f64, b: f64, c: f64, d: f64, mut start: f64, mut stop: f64) -> f64 {
    let left = cubic_eval_at(a, b, c, d, start);
    if approximately_zero(left) {
        return start;
    }
    let right = cubic_eval_at(a, b, c, d, stop);
    if !left.is_finite() || !right.is_finite() {
        return -1.;
    }
    if (left > 0. && right > 0.) || (left < 0. && right < 0.) {
        return -1.;
    }
    for _ in 0..1000 {
        let step = (start + stop) / 2.;
        let curr = cubic_eval_at(a, b, c, d, step);
        if approximately_zero(curr) {
            return step;
        }
        if (curr < 0. && left < 0.) || (curr > 0. && left > 0.) {
            start = step;
        } else {
            stop = step;
        }
    }
    -1.
}

/// `SkCubics::BinarySearchRootsValidT`。
fn cubic_binary_search_roots_valid_t(
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    solution: &mut [f64; 3],
) -> usize {
    if !(a.is_finite() && b.is_finite() && c.is_finite() && d.is_finite()) {
        return 0;
    }
    let mut regions = [0., 0., 0., 1.];
    let mut min_max = [0_f64; 2];
    let extrema = find_extrema_valid_t(a, b, c, &mut min_max);
    let mut start = 2 - extrema;
    if extrema == 1 {
        regions[start + 1] = min_max[0];
    }
    if extrema == 2 {
        regions[start + 1] = std_min_f64(min_max[0], min_max[1]);
        regions[start + 2] = std_max_f64(min_max[0], min_max[1]);
    }
    let mut found = 0;
    while start < 3 {
        let root = binary_search(a, b, c, d, regions[start], regions[start + 1]);
        if root >= 0.
            && (found < 1 || !approximately_zero(solution[0] - root))
            && (found < 2 || !approximately_zero(solution[1] - root))
        {
            solution[found] = root;
            found += 1;
        }
        start += 1;
    }
    found
}

/// `SkBezierCubic::ConvertToPolynomial`。
fn convert_to_polynomial(curve: &[f64; 8], y_values: bool) -> [f64; 4] {
    let o = usize::from(y_values);
    let p = |n: usize| curve[2 * n + o];
    [
        -p(0) + 3. * p(1) - 3. * p(2) + p(3),
        3. * p(0) - 6. * p(1) + 3. * p(2),
        -3. * p(0) + 3. * p(1),
        p(0),
    ]
}

/// `SkBezierCubic::Subdivide`：de Casteljau 切分，输出 7 个点（14 个分量）。
fn bezier_subdivide(curve: &[f64; 8], t: f64) -> [f64; 14] {
    let interpolate = |a: f64, b: f64| a + (b - a) * t;
    let x = |n: usize| curve[2 * n];
    let y = |n: usize| curve[2 * n + 1];
    let mut out = [0_f64; 14];
    out[0] = x(0);
    out[1] = y(0);
    out[12] = x(3);
    out[13] = y(3);
    let x01 = interpolate(x(0), x(1));
    let y01 = interpolate(y(0), y(1));
    let x12 = interpolate(x(1), x(2));
    let y12 = interpolate(y(1), y(2));
    let x23 = interpolate(x(2), x(3));
    let y23 = interpolate(y(2), y(3));
    out[2] = x01;
    out[3] = y01;
    out[10] = x23;
    out[11] = y23;
    out[4] = interpolate(x01, x12);
    out[5] = interpolate(y01, y12);
    out[8] = interpolate(x12, x23);
    out[9] = interpolate(y12, y23);
    out[6] = interpolate(out[4], out[8]);
    out[7] = interpolate(out[5], out[9]);
    out
}

/// `first_axis_intersection`。
fn first_axis_intersection(curve: &[f64; 8], y_direction: bool, intercept: f64) -> Option<f64> {
    let [a, b, c, mut d] = convert_to_polynomial(curve, y_direction);
    d -= intercept;
    let close_enough_to_zero = |x: f64| x.abs() < 0.00001;
    let mut roots = [0_f64; 3];
    let count = cubic_roots_valid_t(a, b, c, d, &mut roots);
    if count == 0 {
        return None;
    }
    for &r in &roots[..count] {
        if close_enough_to_zero(cubic_eval_at(a, b, c, d, r)) {
            return Some(r);
        }
    }
    // 常规求根精度不够时退回二分。
    let count = cubic_binary_search_roots_valid_t(a, b, c, d, &mut roots);
    for &r in &roots[..count] {
        if close_enough_to_zero(cubic_eval_at(a, b, c, d, r)) {
            return Some(r);
        }
    }
    None
}

/// `SkChopMonoCubicAtY` / `SkChopMonoCubicAtX`。
fn chop_mono_cubic_at(src: &[Pt; 4], v: f32, y_direction: bool) -> Option<[Pt; 7]> {
    let curve = [
        f64::from(src[0].x),
        f64::from(src[0].y),
        f64::from(src[1].x),
        f64::from(src[1].y),
        f64::from(src[2].x),
        f64::from(src[2].y),
        f64::from(src[3].x),
        f64::from(src[3].y),
    ];
    let t = first_axis_intersection(&curve, y_direction, f64::from(v))?;
    let pair = bezier_subdivide(&curve, t);
    let mut dst = [pt(0., 0.); 7];
    for (i, p) in dst.iter_mut().enumerate() {
        *p = pt(pair[i * 2] as f32, pair[i * 2 + 1] as f32);
    }
    Some(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_clipper_turns_left_overhang_into_vertical_segment() {
        let mut lines = [pt(0., 0.); LINE_MAX_POINTS];
        let n = clip_line(
            &[pt(-4., 0.), pt(4., 8.)],
            &[0., 0., 10., 10.],
            &mut lines,
            true,
        );
        assert_eq!(n, 2);
        assert_eq!(lines[0], pt(0., 0.));
        assert_eq!(lines[1], pt(0., 4.));
        assert_eq!(lines[2], pt(4., 8.));
    }

    #[test]
    fn right_overhang_is_culled_only_when_allowed() {
        let mut lines = [pt(0., 0.); LINE_MAX_POINTS];
        let seg = [pt(12., 1.), pt(14., 9.)];
        assert_eq!(clip_line(&seg, &[0., 0., 10., 10.], &mut lines, true), 0);
        assert_eq!(clip_line(&seg, &[0., 0., 10., 10.], &mut lines, false), 1);
        assert_eq!(lines[0], pt(10., 1.));
        assert_eq!(lines[1], pt(10., 9.));
    }

    #[test]
    fn quarter_circle_conic_splits_into_monotonic_quads() {
        let w = std::f32::consts::FRAC_1_SQRT_2;
        let quads = conic_to_quads(&[pt(10., 0.), pt(10., 10.), pt(0., 10.)], w, 0.25);
        assert!(quads.len() >= 5 && quads.len() % 2 == 1);
        assert_eq!(quads[0], pt(10., 0.));
        assert_eq!(*quads.last().unwrap(), pt(0., 10.));
        for q in quads.windows(2) {
            assert!(q[1].y >= q[0].y);
        }
    }

    #[test]
    fn mono_cubic_chop_hits_the_requested_y() {
        let c = [pt(0., 0.), pt(1., 3.), pt(3., 7.), pt(4., 10.)];
        let d = chop_mono_cubic_at_y(&c, 5.);
        assert!((d[3].y - 5.).abs() < 1e-3);
        assert_eq!(d[0], c[0]);
        assert_eq!(d[6], c[3]);
    }
}
