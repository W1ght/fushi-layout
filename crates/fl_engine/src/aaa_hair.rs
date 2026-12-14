//! Skia 抗锯齿 hairline 路径光栅的纯 Rust 逐位移植。
//!
//! 对照源码：Chrome 158 DEPS 钉的 Skia 提交 `3279352fdf1fbbd01a6dd024a52d3f178a6d5f07`：
//! - `src/core/SkScan_Hairline.cpp`：`hair_path` 模板（`SkPathIter` 迭代、`is_next_contour_closed`、
//!   首末段的 cap 延长 `extend_pts`、闭合段）、`hairquad` / `hair_quad`、`haircubic` / `hair_cubic`、
//!   `hairconic`（`SkAutoConicToQuads`，容差 1/4）、`compute_quad_level`、`compute_cubic_segs`，
//!   以及入口 `SkScan::AntiHairPath` / `AntiHairSquarePath` / `AntiHairRoundPath`；
//! - `src/core/SkScan_Antihair.cpp`：`SkScan::AntiHairLineRgn`、`do_anti_hairline`（超长线递归二分、
//!   `HLine_` / `Horish_` / `VLine_` / `Vertish_SkAntiHairBlitter`、矩形裁剪）；
//! - `src/core/SkLineClipper.cpp`：`SkLineClipper::IntersectLine`；
//! - `src/core/SkGeometry.cpp`：`SkChopCubicAtMaxCurvature`（`SkFindCubicMaxCurvature`、
//!   `solve_cubic_poly`、多 t 的 `SkChopCubicAt`）。
//!
//! 语义对应 `skcpu::Draw::drawDevPath` 中 `doFill == false`、paint 抗锯齿的分支，
//! `SkRasterClip` 为矩形 BW 裁剪。定点运算按 C++ 语义写成 `wrapping_*`（Skia 显式饱和处照抄饱和），
//! 浮点超越函数用 `libm`。x86-64 基线没有 FMA，`a * b + c` 均为分开舍入。

use super::blit::{RectClip, Sink};
use super::clip::conic_to_quads;
use super::{
    ceil2int, chop_cubic_at, chop_cubic_at2, find_unit_quad_roots, round_out, too_big_for_math,
    IRect, Pt, RawPath, Verb, FIXED_HALF,
};

/// `SkPaint::Cap`（hairline 只区分这三种）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum HairCap {
    Butt,
    Square,
    Round,
}

/// `SK_FDot6One`。
const FDOT6_ONE: i32 = 64;
/// `SK_FDot6Half`。
const FDOT6_HALF: i32 = 32;
/// `kMaxCubicSubdivideLevel`。
const MAX_CUBIC_SUBDIVIDE_LEVEL: i32 = 9;
/// `kMaxQuadSubdivideLevel`。
const MAX_QUAD_SUBDIVIDE_LEVEL: i32 = 5;
/// `HLINE_STACK_BUFFER`。
const HLINE_STACK_BUFFER: i32 = 100;
/// `SK_ScalarNearlyZero`（1 / 4096）。
const SCALAR_NEARLY_ZERO: f32 = 1.0 / 4096.0;
/// `SK_ScalarPI`（3.14159265f）。
const SCALAR_PI: f32 = std::f32::consts::PI;

type Rect = [f32; 4];
const L: usize = 0;
const T: usize = 1;
const R: usize = 2;
const B: usize = 3;

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

// ───────────────────────────── 入口（drawDevPath 的 hairline 分支） ─────────────────────────────

/// `skcpu::Draw::drawDevPath(raw, paint, ..., doFill = false)`，paint 抗锯齿：先 `TooBigForMath`，
/// 再按 cap 分派 `SkScan::AntiHairPath`（Butt）/ `AntiHairSquarePath`（Square）/
/// `AntiHairRoundPath`（Round），三者都是 `hair_path<cap>(raw, clip, blitter, AntiHairLineRgn)`。
pub(super) fn anti_hair_path(raw: &RawPath, clip: &IRect, sink: &mut dyn Sink, cap: HairCap) {
    if too_big_for_math(raw.bounds) {
        return;
    }
    hair_path(raw, clip, sink, cap);
}

// ───────────────────────────── SkRegion / SkRect 小工具 ─────────────────────────────

/// `SkRegion::quickContains(const SkIRect&)`（矩形区域）：注意这里判空只用 `l < r && t < b`。
fn region_quick_contains(rgn: &IRect, r: &IRect) -> bool {
    r.l < r.r && r.t < r.b && rgn.l <= r.l && rgn.t <= r.t && rgn.r >= r.r && rgn.b >= r.b
}

/// `SkRegion::quickReject(const SkIRect&)`：区域空、矩形空或不相交。
fn region_quick_reject(rgn: &IRect, r: &IRect) -> bool {
    rgn.is_empty() || r.is_empty() || rgn.intersect(r).is_none()
}

/// `is_inverted`（SkScan_Hairline.cpp）。
fn is_inverted(r: &Rect) -> bool {
    r[L] > r[R] || r[T] > r[B]
}

/// `geometric_overlap`：不在乎空矩形（水平线也要画）。
fn geometric_overlap(a: &Rect, b: &Rect) -> bool {
    a[L] < b[R] && b[L] < a[R] && a[T] < b[B] && b[T] < a[B]
}

/// `geometric_contains`。
fn geometric_contains(outer: &Rect, inner: &Rect) -> bool {
    inner[R] <= outer[R] && inner[L] >= outer[L] && inner[B] <= outer[B] && inner[T] >= outer[T]
}

/// `std::min`：`(b < a) ? b : a`。
fn std_min(a: f32, b: f32) -> f32 {
    if b < a {
        b
    } else {
        a
    }
}

/// `std::max`：`(a < b) ? b : a`。
fn std_max(a: f32, b: f32) -> f32 {
    if a < b {
        b
    } else {
        a
    }
}

/// `SkTPin(x, lo, hi)` = `std::max(lo, std::min(x, hi))`（NaN 落到 `lo`）。
fn tpin(x: f32, lo: f32, hi: f32) -> f32 {
    std_max(lo, std_min(x, hi))
}

/// `compute_nocheck_quad_bounds` / `compute_nocheck_cubic_bounds`（`skvx::min/max` 逐分量）。
fn nocheck_bounds(pts: &[Pt]) -> Rect {
    let mut b = [pts[0].x, pts[0].y, pts[0].x, pts[0].y];
    for p in &pts[1..] {
        b[L] = std_min(b[L], p.x);
        b[T] = std_min(b[T], p.y);
        b[R] = std_max(b[R], p.x);
        b[B] = std_max(b[B], p.y);
    }
    b
}

// ───────────────────────────── hair_path（SkScan_Hairline.cpp） ─────────────────────────────

/// `DrawingParameters`：`clip` 为 `None` 表示不裁剪；`inset` / `outset` 为逐段剔除用的浮点矩形。
#[derive(Clone, Copy)]
struct Params {
    clip: Option<IRect>,
    inset: Option<Rect>,
    outset: Option<Rect>,
}

/// `is_next_contour_closed`：从位于 `move_index` 的 kMove 往后看，当前轮廓是否以 kClose 结束。
/// C++ 在 move 之后没有动词时解引用空 `optional`（未定义行为）；这里按「未闭合」处理。
fn is_next_contour_closed(verbs: &[Verb], move_index: usize) -> bool {
    let mut k = move_index + 1;
    match verbs.get(k) {
        None => return false,
        Some(Verb::Close) => return true,
        Some(Verb::Move) => return false,
        Some(_) => {}
    }
    k += 1;
    while let Some(&v) = verbs.get(k) {
        if v == Verb::Move {
            return false;
        }
        if v == Verb::Close {
            return true;
        }
        k += 1;
    }
    false
}

/// `SkPoint::isZero`。
fn is_zero(v: Pt) -> bool {
    v.x == 0. && v.y == 0.
}

/// `SkPoint::normalize` → `set_point_length<false>(pt, x, y, 1)`：在 double 里求模与倒数，
/// `x *= dscale` 回到 float；非有限或归零时置 (0, 0)。
fn normalize(v: Pt) -> Pt {
    let xx = f64::from(v.x);
    let yy = f64::from(v.y);
    let dmag = (xx * xx + yy * yy).sqrt();
    let dscale = 1.0 / dmag;
    let x = (f64::from(v.x) * dscale) as f32;
    let y = (f64::from(v.y) * dscale) as f32;
    if !(x.is_finite() && y.is_finite()) || (x == 0. && y == 0.) {
        return pt(0., 0.);
    }
    pt(x, y)
}

/// `extend_pts<capStyle>`：沿首 / 末切线把端点外推半个单位（圆头按面积等效取 π/8）；
/// 端点与控制点重合时一起推；整段退化时水平推。
fn extend_pts(cap: HairCap, prev: Option<Verb>, next: Option<Verb>, pts: &mut [Pt]) {
    let cap_outset: f32 = if cap == HairCap::Square {
        0.5
    } else {
        SCALAR_PI / 8.
    };
    let n = pts.len();
    if prev == Some(Verb::Move) {
        let mut ctrl = 0_usize;
        let mut controls = n - 1;
        let mut tangent;
        // do { tangent = *first - *++ctrl; } while (tangent.isZero() && --controls > 0);
        loop {
            ctrl += 1;
            tangent = pt(pts[0].x - pts[ctrl].x, pts[0].y - pts[ctrl].y);
            if !is_zero(tangent) {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if is_zero(tangent) {
            tangent = pt(1., 0.);
            controls = n - 1;
        } else {
            tangent = normalize(tangent);
        }
        let mut i = 0_usize;
        loop {
            pts[i].x += tangent.x * cap_outset;
            pts[i].y += tangent.y * cap_outset;
            i += 1;
            controls += 1;
            if controls >= n {
                break;
            }
        }
    }
    if next.is_none() || next == Some(Verb::Move) || next == Some(Verb::Close) {
        let last = n - 1;
        let mut ctrl = last;
        let mut controls = n - 1;
        let mut tangent;
        loop {
            ctrl -= 1;
            tangent = pt(pts[last].x - pts[ctrl].x, pts[last].y - pts[ctrl].y);
            if !is_zero(tangent) {
                break;
            }
            controls -= 1;
            if controls == 0 {
                break;
            }
        }
        if is_zero(tangent) {
            tangent = pt(-1., 0.);
            controls = n - 1;
        } else {
            tangent = normalize(tangent);
        }
        let mut i = last;
        loop {
            pts[i].x += tangent.x * cap_outset;
            pts[i].y += tangent.y * cap_outset;
            controls += 1;
            if controls >= n {
                break;
            }
            // C++ 先 `--last` 再判断；这里先判断，避免下标越过 0（循环次数不变）。
            i -= 1;
        }
    }
}

/// `hair_path<capStyle>(raw, rclip, blitter, SkScan::AntiHairLineRgn)`。
fn hair_path(raw: &RawPath, rclip: &IRect, sink: &mut dyn Sink, cap: HairCap) {
    // SkPathRaw::empty()
    if raw.verbs.is_empty() || raw.pts.is_empty() {
        return;
    }

    let mut params = Params {
        clip: None,
        inset: None,
        outset: None,
    };
    {
        let cap_out = if cap == HairCap::Butt { 1 } else { 2 };
        // raw.bounds().roundOut().makeOutset(capOut, capOut)（SkIRect::makeOutset 为饱和加减）
        let rb = round_out(raw.bounds);
        let ibounds = IRect {
            l: rb.l.saturating_sub(cap_out),
            t: rb.t.saturating_sub(cap_out),
            r: rb.r.saturating_add(cap_out),
            b: rb.b.saturating_add(cap_out),
        };
        // SkRasterClip::quickReject：!SkIRect::Intersects(bounds, ibounds)
        if rclip.intersect(&ibounds).is_none() {
            return;
        }
        // SkRasterClip::quickContains → SkRegion::quickContains（BW）
        if !region_quick_contains(rclip, &ibounds) {
            params.clip = Some(*rclip);
            let mut inset = [
                rclip.l as f32,
                rclip.t as f32,
                rclip.r as f32,
                rclip.b as f32,
            ];
            let outset = [inset[L] - 1., inset[T] - 1., inset[R] + 1., inset[B] + 1.];
            inset = [inset[L] + 1., inset[T] + 1., inset[R] - 1., inset[B] - 1.];
            if is_inverted(&inset) {
                inset = [0.; 4];
            }
            // rclip.isRect() 恒为真
            params.inset = Some(inset);
            params.outset = Some(outset);
        }
    }

    let verbs = &raw.verbs;
    let src = &raw.pts;
    let mut pts = [pt(0., 0.); 4];
    let mut first_pt = pt(0., 0.);
    let mut last_pt = pt(0., 0.);
    let mut is_closed = false;
    let is_butt = cap == HairCap::Butt;
    let mut prev_verb: Option<Verb> = None;
    // 下一个未消费的点、下一个圆锥权重。
    let mut pi = 0_usize;
    let mut wi = 0_usize;

    for (vi, &verb) in verbs.iter().enumerate() {
        let next_verb = verbs.get(vi + 1).copied();
        // SkPathIter 的记录点：move 为新点；其余带上前一个点。
        let added = match verb {
            Verb::Move | Verb::Line => 1,
            Verb::Quad | Verb::Conic => 2,
            Verb::Cubic => 3,
            Verb::Close => 0,
        };
        if verb != Verb::Move && verb != Verb::Close && pi == 0 {
            return; // 路径不以 move 开头：结构不合法
        }
        if pi + added > src.len() {
            return;
        }
        match verb {
            Verb::Move => {
                first_pt = src[pi];
                last_pt = src[pi];
                is_closed = !is_butt && is_next_contour_closed(verbs, vi);
            }
            Verb::Line => {
                pts[..2].copy_from_slice(&src[pi - 1..pi + 1]);
                if !is_butt && (!is_closed || pts[0] == pts[1]) {
                    extend_pts(cap, prev_verb, next_verb, &mut pts[..2]);
                }
                anti_hair_line_rgn(&pts[..2], params.clip, sink);
                last_pt = pts[1];
            }
            Verb::Quad => {
                pts[..3].copy_from_slice(&src[pi - 1..pi + 2]);
                if !is_butt && (!is_closed || (pts[0] == pts[1] && pts[1] == pts[2])) {
                    extend_pts(cap, prev_verb, next_verb, &mut pts[..3]);
                }
                let q = [pts[0], pts[1], pts[2]];
                hairquad(&q, &params, compute_quad_level(&q), sink);
                last_pt = pts[2];
            }
            Verb::Conic => {
                pts[..3].copy_from_slice(&src[pi - 1..pi + 2]);
                if !is_butt && (!is_closed || (pts[0] == pts[1] && pts[1] == pts[2])) {
                    extend_pts(cap, prev_verb, next_verb, &mut pts[..3]);
                }
                let w = raw.weights.get(wi).copied().unwrap_or(1.);
                wi += 1;
                hairconic(&[pts[0], pts[1], pts[2]], &params, w, sink);
                last_pt = pts[2];
            }
            Verb::Cubic => {
                pts.copy_from_slice(&src[pi - 1..pi + 3]);
                if !is_butt
                    && (!is_closed || (pts[0] == pts[1] && pts[1] == pts[2] && pts[2] == pts[3]))
                {
                    extend_pts(cap, prev_verb, next_verb, &mut pts[..4]);
                }
                haircubic(&pts, &params, sink);
                last_pt = pts[3];
            }
            Verb::Close => {
                pts[0] = last_pt;
                pts[1] = first_pt;
                if !is_butt && prev_verb == Some(Verb::Move) {
                    // moveTo/close 的退化段也要按 SVG 的期望画 cap
                    extend_pts(cap, prev_verb, next_verb, &mut pts[..2]);
                }
                anti_hair_line_rgn(&pts[..2], params.clip, sink);
            }
        }
        pi += added;
        if !is_butt {
            if prev_verb == Some(Verb::Move)
                && matches!(verb, Verb::Line | Verb::Quad | Verb::Conic | Verb::Cubic)
            {
                first_pt = pts[0]; // 曲线移动了起点，闭合时连回新的起点
            }
            prev_verb = Some(verb);
        }
    }
}

// ───────────────────────────── 曲线细分（SkScan_Hairline.cpp） ─────────────────────────────

/// `compute_int_quad_dist`：控制点到首末连线中点的距离（向上取整到整像素后用廉价距离近似）。
fn compute_int_quad_dist(pts: &[Pt; 3]) -> u32 {
    let dx = ((pts[0].x + pts[2].x) / 2.) - pts[1].x;
    let dy = ((pts[0].y + pts[2].y) / 2.) - pts[1].y;
    let dx = dx.abs();
    let dy = dy.abs();
    let idx = ceil2int(dx) as u32;
    let idy = ceil2int(dy) as u32;
    if idx > idy {
        idx.wrapping_add(idy >> 1)
    } else {
        idy.wrapping_add(idx >> 1)
    }
}

/// `compute_quad_level`：`(33 - SkCLZ(d)) >> 1`，上限 5。
fn compute_quad_level(pts: &[Pt; 3]) -> i32 {
    let d = compute_int_quad_dist(pts);
    let level = (33 - d.leading_zeros() as i32) >> 1;
    level.min(MAX_QUAD_SUBDIVIDE_LEVEL)
}

/// `hair_quad`：按 `SkQuadCoeff` 在 `t = k / 2^level` 处求值成折线（`t` 逐次累加 `dt`）；
/// 任一点非有限则整段不画。
fn hair_quad(pts: &[Pt; 3], clip: Option<IRect>, sink: &mut dyn Sink, level: i32) {
    let lines = 1_usize << level;
    // SkQuadCoeff：C = P0，B = 2(P1 − C)，A = P2 − 2·P1 + C（times_2(x) = x + x）。
    let (p0, p1, p2) = (pts[0], pts[1], pts[2]);
    let c = p0;
    let b = pt((p1.x - c.x) + (p1.x - c.x), (p1.y - c.y) + (p1.y - c.y));
    let a = pt((p2.x - (p1.x + p1.x)) + c.x, (p2.y - (p1.y + p1.y)) + c.y);
    let dt = 1.0_f32 / lines as f32;
    let mut t = 0_f32;
    let mut tmp = [pt(0., 0.); (1 << MAX_QUAD_SUBDIVIDE_LEVEL) + 1];
    tmp[0] = p0;
    let mut finite = true;
    for slot in tmp.iter_mut().take(lines).skip(1) {
        t += dt;
        let p = pt((a.x * t + b.x) * t + c.x, (a.y * t + b.y) * t + c.y);
        finite &= p.x.is_finite() && p.y.is_finite();
        *slot = p;
    }
    if finite {
        tmp[lines] = p2;
        anti_hair_line_rgn(&tmp[..=lines], clip, sink);
    }
}

/// `hairquad`：有 insetClip 时按控制点包围盒逐段剔除 / 免裁剪。
fn hairquad(pts: &[Pt; 3], d: &Params, level: i32, sink: &mut dyn Sink) {
    let mut clip = d.clip;
    if let (Some(inset), Some(outset)) = (d.inset, d.outset) {
        let bounds = nocheck_bounds(pts);
        if !geometric_overlap(&outset, &bounds) {
            return;
        } else if geometric_contains(&inset, &bounds) {
            clip = None;
        }
    }
    hair_quad(pts, clip, sink, level);
}

/// `hairconic`：`SkAutoConicToQuads::computeQuads(p, w, 1/4)` 后逐段 `hairquad`。
fn hairconic(p: &[Pt; 3], d: &Params, weight: f32, sink: &mut dyn Sink) {
    let quads = conic_to_quads(p, weight, 0.25);
    let count = (quads.len().saturating_sub(1)) / 2;
    for i in 0..count {
        let q = [quads[2 * i], quads[2 * i + 1], quads[2 * i + 2]];
        let level = compute_quad_level(&q);
        hairquad(&q, d, level, sink);
    }
}

/// `compute_cubic_segs`：控制点偏离三等分点的最大分量，容差 1/8 起每级 ×4，最多 2^9 段。
fn compute_cubic_segs(pts: &[Pt]) -> usize {
    let one_third = 1.0_f32 / 3.0;
    let two_third = 2.0_f32 / 3.0;
    let (p0, p1, p2, p3) = (pts[0], pts[1], pts[2], pts[3]);
    let p13 = pt(
        one_third * p3.x + two_third * p0.x,
        one_third * p3.y + two_third * p0.y,
    );
    let p23 = pt(
        one_third * p0.x + two_third * p3.x,
        one_third * p0.y + two_third * p3.y,
    );
    let mx = std_max((p1.x - p13.x).abs(), (p2.x - p23.x).abs());
    let my = std_max((p1.y - p13.y).abs(), (p2.y - p23.y).abs());
    let diff = std_max(mx, my);
    let mut tol = 1.0_f32 / 8.;
    for i in 0..MAX_CUBIC_SUBDIVIDE_LEVEL {
        if diff < tol {
            return 1 << i;
        }
        tol *= 4.;
    }
    1 << MAX_CUBIC_SUBDIVIDE_LEVEL
}

/// `lt_90`：`(p0 − pivot)·(p2 − pivot) >= 0`。
fn lt_90(p0: Pt, pivot: Pt, p2: Pt) -> bool {
    let a = pt(p0.x - pivot.x, p0.y - pivot.y);
    let b = pt(p2.x - pivot.x, p2.y - pivot.y);
    a.x * b.x + a.y * b.y >= 0.
}

/// `quick_cubic_niceness_check`：两个控制点都在首末点围成的「内侧」。
fn quick_cubic_niceness_check(pts: &[Pt; 4]) -> bool {
    lt_90(pts[1], pts[0], pts[3])
        && lt_90(pts[2], pts[0], pts[3])
        && lt_90(pts[1], pts[3], pts[0])
        && lt_90(pts[2], pts[3], pts[0])
}

/// `hair_cubic`：按 `SkCubicCoeff` 均匀求值成折线；只有 1 段时直接画首末连线。
fn hair_cubic(pts: &[Pt], clip: Option<IRect>, sink: &mut dyn Sink) {
    let lines = compute_cubic_segs(pts);
    if lines == 1 {
        anti_hair_line_rgn(&[pts[0], pts[3]], clip, sink);
        return;
    }
    // SkCubicCoeff：A = P3 + 3(P1 − P2) − P0，B = 3(P2 − 2·P1 + P0)，C = 3(P1 − P0)，D = P0。
    let (p0, p1, p2, p3) = (pts[0], pts[1], pts[2], pts[3]);
    let a = pt(
        (p3.x + 3. * (p1.x - p2.x)) - p0.x,
        (p3.y + 3. * (p1.y - p2.y)) - p0.y,
    );
    let b = pt(
        3. * ((p2.x - (p1.x + p1.x)) + p0.x),
        3. * ((p2.y - (p1.y + p1.y)) + p0.y),
    );
    let c = pt(3. * (p1.x - p0.x), 3. * (p1.y - p0.y));
    let d = p0;
    let dt = 1.0_f32 / lines as f32;
    let mut t = 0_f32;
    let mut tmp = [pt(0., 0.); (1 << MAX_CUBIC_SUBDIVIDE_LEVEL) + 1];
    tmp[0] = p0;
    let mut finite = true;
    for slot in tmp.iter_mut().take(lines).skip(1) {
        t += dt;
        let p = pt(
            ((a.x * t + b.x) * t + c.x) * t + d.x,
            ((a.y * t + b.y) * t + c.y) * t + d.y,
        );
        finite &= p.x.is_finite() && p.y.is_finite();
        *slot = p;
    }
    if finite {
        tmp[lines] = p3;
        anti_hair_line_rgn(&tmp[..=lines], clip, sink);
    }
}

/// `haircubic`：剔除 / 免裁剪判断后，形状「良好」直接细分，否则先在最大曲率处切开。
fn haircubic(pts: &[Pt; 4], d: &Params, sink: &mut dyn Sink) {
    let mut clip = d.clip;
    if let (Some(inset), Some(outset)) = (d.inset, d.outset) {
        let bounds = nocheck_bounds(pts);
        if !geometric_overlap(&outset, &bounds) {
            return;
        } else if geometric_contains(&inset, &bounds) {
            clip = None;
        }
    }
    if quick_cubic_niceness_check(pts) {
        hair_cubic(pts, clip, sink);
    } else {
        let mut tmp = [pt(0., 0.); 13];
        let count = chop_cubic_at_max_curvature(pts, &mut tmp);
        for i in 0..count {
            hair_cubic(&tmp[i * 3..i * 3 + 4], clip, sink);
        }
    }
}

// ───────────────────────────── SkChopCubicAtMaxCurvature（SkGeometry.cpp） ─────────────────────────────

/// `bubble_sort`。
fn bubble_sort(array: &mut [f32]) {
    let count = array.len();
    for i in (1..count).rev() {
        for j in (1..=i).rev() {
            if array[j] < array[j - 1] {
                array.swap(j, j - 1);
            }
        }
    }
}

/// `collaps_duplicates`：去掉相邻重复值，保持顺序，返回新个数。
fn collaps_duplicates(array: &mut [f32], count: usize) -> usize {
    let mut count = count;
    let mut base = 0_usize;
    let mut n = count;
    while n > 1 {
        if array[base] == array[base + 1] {
            array.copy_within(base + 1..base + n, base);
            count -= 1;
        } else {
            base += 1;
        }
        n -= 1;
    }
    count
}

/// `solve_cubic_poly`：求 `coeff[0]t³ + coeff[1]t² + coeff[2]t + coeff[3] = 0` 的根，钳到 [0, 1]，
/// 排序去重。首项近零时退化为 `SkFindUnitQuadRoots`。
fn solve_cubic_poly(coeff: &[f32; 4], t_values: &mut [f32; 3]) -> usize {
    if coeff[0].abs() <= SCALAR_NEARLY_ZERO {
        let mut r = [0_f32; 2];
        let n = find_unit_quad_roots(coeff[1], coeff[2], coeff[3], &mut r);
        t_values[..2].copy_from_slice(&r);
        return n;
    }
    // SkScalarInvert
    let inva = 1. / coeff[0];
    let a = coeff[1] * inva;
    let b = coeff[2] * inva;
    let c = coeff[3] * inva;
    let q = (a * a - b * 3.) / 9.;
    let r = (2. * a * a * a - 9. * a * b + 27. * c) / 54.;
    let q3 = q * q * q;
    let r2_minus_q3 = r * r - q3;
    let adiv3 = a / 3.;

    if r2_minus_q3 < 0. {
        // 三个实根
        let theta = libm::acosf(tpin(r / q3.sqrt(), -1., 1.));
        let neg2_root_q = -2. * q.sqrt();
        t_values[0] = tpin(neg2_root_q * libm::cosf(theta / 3.) - adiv3, 0., 1.);
        t_values[1] = tpin(
            neg2_root_q * libm::cosf((theta + 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        t_values[2] = tpin(
            neg2_root_q * libm::cosf((theta - 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        bubble_sort(&mut t_values[..]);
        collaps_duplicates(&mut t_values[..], 3)
    } else {
        // 一个实根
        let mut aa = r.abs() + r2_minus_q3.sqrt();
        // SkScalarCubeRoot：SkScalarPow(x, 0.3333333f)
        aa = libm::powf(aa, 0.333_333_3);
        if r > 0. {
            aa = -aa;
        }
        if aa != 0. {
            aa += q / aa;
        }
        t_values[0] = tpin(aa - adiv3, 0., 1.);
        1
    }
}

/// `formulate_F1DotF2`：F'·F'' 的三次系数（单个坐标分量）。
fn formulate_f1_dot_f2(src: [f32; 4]) -> [f32; 4] {
    let a = src[1] - src[0];
    let b = src[2] - 2. * src[1] + src[0];
    let c = src[3] + 3. * (src[1] - src[2]) - src[0];
    [c * c, 3. * b * c, 2. * b * b + c * a, a * b]
}

/// `SkFindCubicMaxCurvature`。
fn find_cubic_max_curvature(src: &[Pt; 4], t_values: &mut [f32; 3]) -> usize {
    let cx = formulate_f1_dot_f2([src[0].x, src[1].x, src[2].x, src[3].x]);
    let cy = formulate_f1_dot_f2([src[0].y, src[1].y, src[2].y, src[3].y]);
    let coeff = [cx[0] + cy[0], cx[1] + cy[1], cx[2] + cy[2], cx[3] + cy[3]];
    solve_cubic_poly(&coeff, t_values)
}

/// 多 t 的 `SkChopCubicAt(src, dst, tValues, tCount)`（tCount ≤ 3）：先成对切（四通道版本），
/// 剩下一个 t 时按 `(t − lastT) / (1 − lastT)` 重映射到剩余段上再切。
fn chop_cubic_at_ts(src: &[Pt; 4], dst: &mut [Pt; 13], t_values: &[f32]) {
    let count = t_values.len();
    if count == 0 {
        dst[..4].copy_from_slice(src);
        return;
    }
    let mut cur = *src;
    let mut off = 0_usize;
    let mut i = 0_usize;
    while i + 1 < count {
        // tCount ≤ 3 时只会在 i == 0 进入，C++ 的 i != 0 重映射分支不可达。
        chop_cubic_at2(&cur, &mut dst[off..], t_values[i], t_values[i + 1]);
        off += 6;
        cur = [dst[off], dst[off + 1], dst[off + 2], dst[off + 3]];
        i += 2;
    }
    if i < count {
        let mut t = t_values[i];
        if i != 0 {
            let last_t = t_values[i - 1];
            // SkTPin(sk_ieee_float_divide(t - lastT, 1 - lastT), 0, 1)
            t = tpin((t - last_t) / (1. - last_t), 0., 1.);
        }
        chop_cubic_at(&cur, &mut dst[off..], t);
    }
}

/// `SkChopCubicAtMaxCurvature`：只保留 (0, 1) 内的根，返回切出的三次曲线段数。
fn chop_cubic_at_max_curvature(src: &[Pt; 4], dst: &mut [Pt; 13]) -> usize {
    let mut roots = [0_f32; 3];
    let root_count = find_cubic_max_curvature(src, &mut roots);
    let mut t_values = [0_f32; 3];
    let mut count = 0_usize;
    for &r in roots.iter().take(root_count) {
        if 0. < r && r < 1. {
            t_values[count] = r;
            count += 1;
        }
    }
    chop_cubic_at_ts(src, dst, &t_values[..count]);
    count + 1
}

// ───────────────────────────── SkLineClipper::IntersectLine ─────────────────────────────

/// `sk_float_midpoint`：在 double 里求中点。
fn midpoint(a: f32, b: f32) -> f32 {
    (0.5 * (f64::from(a) + f64::from(b))) as f32
}

/// `pin_unsorted<double>`。
fn pin_unsorted(value: f64, mut l0: f64, mut l1: f64) -> f64 {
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

/// `sect_with_horizontal`：直线与水平线 `y` 的交点 x（double 计算后夹到端点之间）。
fn sect_with_horizontal(src: &[Pt; 2], y: f32) -> f32 {
    let dy = src[1].y - src[0].y;
    if dy.abs() <= SCALAR_NEARLY_ZERO {
        midpoint(src[0].x, src[1].x)
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        let result = x0 + (f64::from(y) - y0) * (x1 - x0) / (y1 - y0);
        pin_unsorted(result, x0, x1) as f32
    }
}

/// `sect_with_vertical`：直线与竖直线 `x` 的交点 y（不夹取）。
fn sect_with_vertical(src: &[Pt; 2], x: f32) -> f32 {
    let dx = src[1].x - src[0].x;
    if dx.abs() <= SCALAR_NEARLY_ZERO {
        midpoint(src[0].y, src[1].y)
    } else {
        let (x0, y0) = (f64::from(src[0].x), f64::from(src[0].y));
        let (x1, y1) = (f64::from(src[1].x), f64::from(src[1].y));
        (y0 + (f64::from(x) - x0) * (y1 - y0) / (x1 - x0)) as f32
    }
}

/// `nestedLT`。
fn nested_lt(a: f32, b: f32, dim: f32) -> bool {
    a <= b && (a < b || dim > 0.)
}

/// `containsNoEmptyCheck`。
fn contains_no_empty_check(outer: &Rect, inner: &Rect) -> bool {
    outer[L] <= inner[L] && outer[T] <= inner[T] && outer[R] >= inner[R] && outer[B] >= inner[B]
}

/// `SkLineClipper::IntersectLine`：把线段裁进 `clip`（与裁剪边共线的竖直线保留）。
fn intersect_line(src: &[Pt; 2], clip: &Rect) -> Option<[Pt; 2]> {
    // SkRect::set(p0, p1)
    let bounds = [
        std_min(src[0].x, src[1].x),
        std_min(src[0].y, src[1].y),
        std_max(src[0].x, src[1].x),
        std_max(src[0].y, src[1].y),
    ];
    if contains_no_empty_check(clip, &bounds) {
        return Some(*src);
    }
    let bw = bounds[R] - bounds[L];
    let bh = bounds[B] - bounds[T];
    if nested_lt(bounds[R], clip[L], bw)
        || nested_lt(clip[R], bounds[L], bw)
        || nested_lt(bounds[B], clip[T], bh)
        || nested_lt(clip[B], bounds[T], bh)
    {
        return None;
    }

    let (i0, i1) = if src[0].y < src[1].y { (0, 1) } else { (1, 0) };
    let mut tmp = *src;
    if tmp[i0].y < clip[T] {
        tmp[i0] = pt(sect_with_horizontal(src, clip[T]), clip[T]);
    }
    if tmp[i1].y > clip[B] {
        tmp[i1] = pt(sect_with_horizontal(src, clip[B]), clip[B]);
    }

    let (i0, i1) = if tmp[0].x < tmp[1].x { (0, 1) } else { (1, 0) };
    // 切过后再做一次 x 方向的快速剔除（与裁剪边重合的竖直线除外）
    if (tmp[i1].x <= clip[L] || tmp[i0].x >= clip[R])
        && (tmp[0].x != tmp[1].x || tmp[0].x < clip[L] || tmp[0].x > clip[R])
    {
        return None;
    }
    if tmp[i0].x < clip[L] {
        tmp[i0] = pt(clip[L], sect_with_vertical(&tmp, clip[L]));
    }
    if tmp[i1].x > clip[R] {
        tmp[i1] = pt(clip[R], sect_with_vertical(&tmp, clip[R]));
    }
    Some(tmp)
}

// ───────────────────────────── SkScan::AntiHairLineRgn（SkScan_Antihair.cpp） ─────────────────────────────

/// `SkScalarToFDot6`：`(int)(x * 64)`（调用方已把坐标裁进 ±32767，截断不会溢出）。
fn scalar_to_fdot6(x: f32) -> i32 {
    (x * FDOT6_ONE as f32) as i32
}

/// `SkFDot6Floor`。
fn fdot6_floor(x: i32) -> i32 {
    x >> 6
}

/// `SkFDot6Ceil`。
fn fdot6_ceil(x: i32) -> i32 {
    x.wrapping_add(63) >> 6
}

/// `SkFDot6ToFixed`：`SkLeftShift(x, 10)`。
fn fdot6_to_fixed(x: i32) -> i32 {
    ((x as u32) << 10) as i32
}

/// `SkFixedFloorToInt`。
fn fixed_floor_to_int(x: i32) -> i32 {
    x >> 16
}

/// `SkFixedCeilToInt`：`(x + SK_Fixed1 - 1) >> 16`。
fn fixed_ceil_to_int(x: i32) -> i32 {
    x.wrapping_add(0xFFFF) >> 16
}

/// `SkScan::AntiHairLineRgn(src, clip, blitter)`：逐段先裁进定点可表示范围 ±32767，
/// 有裁剪时再裁进外扩 1 像素的裁剪框，转 26.6 定点后按区域矩形调用 `do_anti_hairline`。
fn anti_hair_line_rgn(src: &[Pt], clip: Option<IRect>, sink: &mut dyn Sink) {
    if src.is_empty() || clip.is_some_and(|c| c.is_empty()) {
        return;
    }
    let max = 32767_f32;
    let fixed_bounds = [-max, -max, max, max];
    // clipBounds.set(clip->getBounds()); clipBounds.outset(1, 1)
    let clip_bounds = clip.map(|c| {
        [
            c.l as f32 - 1.,
            c.t as f32 - 1.,
            c.r as f32 + 1.,
            c.b as f32 + 1.,
        ]
    });

    for seg in src.windows(2) {
        let Some(mut p) = intersect_line(&[seg[0], seg[1]], &fixed_bounds) else {
            continue;
        };
        if let Some(cb) = clip_bounds {
            match intersect_line(&p, &cb) {
                Some(q) => p = q,
                None => continue,
            }
        }
        let x0 = scalar_to_fdot6(p[0].x);
        let y0 = scalar_to_fdot6(p[0].y);
        let x1 = scalar_to_fdot6(p[1].x);
        let y1 = scalar_to_fdot6(p[1].y);

        if let Some(c) = clip {
            let left = x0.min(x1);
            let top = y0.min(y1);
            let right = x0.max(x1);
            let bottom = y0.max(y1);
            let ir = IRect {
                l: fdot6_floor(left).wrapping_sub(1),
                t: fdot6_floor(top).wrapping_sub(1),
                r: fdot6_ceil(right).wrapping_add(1),
                b: fdot6_ceil(bottom).wrapping_add(1),
            };
            if region_quick_reject(&c, &ir) {
                continue;
            }
            if !region_quick_contains(&c, &ir) {
                // SkRegion::Cliperator：矩形区域只产出一个矩形 = 区域 ∩ ir。
                if let Some(r) = c.intersect(&ir) {
                    do_anti_hairline(x0, y0, x1, y1, Some(r), sink);
                }
                continue;
            }
            // 落到无裁剪的情形
        }
        do_anti_hairline(x0, y0, x1, y1, None, sink);
    }
}

/// `scale_alpha_by_coverage`：`(value * coverage) >> 6`。
fn scale_alpha_by_coverage(value: i32, coverage: i32) -> i32 {
    value.wrapping_mul(coverage) >> 6
}

/// `fixed_to_alpha`：16.16 定点小数部分的高 8 位。
fn fixed_to_alpha(f: i32) -> i32 {
    (f >> 8) & 0xFF
}

/// `call_hline_blitter`：每次至多 `HLINE_STACK_BUFFER` 个像素的恒定 alpha 游程。
fn call_hline_blitter(sink: &mut dyn Sink, mut x: i32, y: i32, mut count: i32, alpha: i32) {
    let buf = [alpha as u8; HLINE_STACK_BUFFER as usize];
    loop {
        let n = count.min(HLINE_STACK_BUFFER);
        sink.blit_anti_h(x, y, &buf[..n.max(0) as usize]);
        x = x.wrapping_add(n);
        count = count.wrapping_sub(n);
        if count <= 0 {
            break;
        }
    }
}

/// `SkAntiHairBlitter` 的四个具体实现。
#[derive(Clone, Copy, PartialEq, Debug)]
enum HairKind {
    /// `HLine_SkAntiHairBlitter`：完全水平。
    HLine,
    /// `Horish_SkAntiHairBlitter`：|斜率| ≤ 1。
    Horish,
    /// `VLine_SkAntiHairBlitter`：完全竖直。
    VLine,
    /// `Vertish_SkAntiHairBlitter`：|斜率| > 1。
    Vertish,
}

impl HairKind {
    /// `drawCap(x, fy, slope, coverage)`：端点处按覆盖率缩放的一列 / 一行，返回下一位置的 fy。
    fn draw_cap(self, s: &mut dyn Sink, x: i32, fy: i32, slope: i32, coverage: i32) -> i32 {
        match self {
            HairKind::HLine => {
                let fy = fy.wrapping_add(FIXED_HALF);
                let y = fixed_floor_to_int(fy);
                let a = fixed_to_alpha(fy);
                // 下面一行
                let ma = scale_alpha_by_coverage(a, coverage);
                if ma != 0 {
                    call_hline_blitter(s, x, y, 1, ma);
                }
                // 上面一行
                let ma = scale_alpha_by_coverage(255 - a, coverage);
                if ma != 0 {
                    call_hline_blitter(s, x, y.wrapping_sub(1), 1, ma);
                }
                fy.wrapping_sub(FIXED_HALF)
            }
            HairKind::Horish => {
                let fy = fy.wrapping_add(FIXED_HALF);
                let lower_y = fixed_floor_to_int(fy);
                let a = fixed_to_alpha(fy);
                let a0 = scale_alpha_by_coverage(255 - a, coverage);
                let a1 = scale_alpha_by_coverage(a, coverage);
                s.blit_anti_v2(x, lower_y.wrapping_sub(1), a0 as u8, a1 as u8);
                fy.wrapping_add(slope).wrapping_sub(FIXED_HALF)
            }
            HairKind::VLine => {
                // 这里 x 是行号 y，fy 是 fx。
                let y = x;
                let fx = fy.wrapping_add(FIXED_HALF);
                let xi = fixed_floor_to_int(fx);
                let a = fixed_to_alpha(fx);
                let ma = scale_alpha_by_coverage(a, coverage);
                if ma != 0 {
                    s.blit_v(xi, y, 1, ma as u8);
                }
                let ma = scale_alpha_by_coverage(255 - a, coverage);
                if ma != 0 {
                    s.blit_v(xi.wrapping_sub(1), y, 1, ma as u8);
                }
                fx.wrapping_sub(FIXED_HALF)
            }
            HairKind::Vertish => {
                let y = x;
                let fx = fy.wrapping_add(FIXED_HALF);
                let xi = fixed_floor_to_int(fx);
                let a = fixed_to_alpha(fx);
                s.blit_anti_h2(
                    xi.wrapping_sub(1),
                    y,
                    scale_alpha_by_coverage(255 - a, coverage) as u8,
                    scale_alpha_by_coverage(a, coverage) as u8,
                );
                fx.wrapping_add(slope).wrapping_sub(FIXED_HALF)
            }
        }
    }

    /// `drawLine(x, stopx, fy, slope)`：中间整像素段，返回结束后的 fy。
    fn draw_line(self, s: &mut dyn Sink, x: i32, stopx: i32, fy: i32, slope: i32) -> i32 {
        match self {
            HairKind::HLine => {
                let count = stopx.wrapping_sub(x);
                let fy = fy.wrapping_add(FIXED_HALF);
                let y = fixed_floor_to_int(fy);
                let mut a = fixed_to_alpha(fy);
                if a != 0 {
                    call_hline_blitter(s, x, y, count, a);
                }
                a = 255 - a;
                if a != 0 {
                    call_hline_blitter(s, x, y.wrapping_sub(1), count, a);
                }
                fy.wrapping_sub(FIXED_HALF)
            }
            HairKind::Horish => {
                let mut fy = fy.wrapping_add(FIXED_HALF);
                let mut x = x;
                loop {
                    let lower_y = fixed_floor_to_int(fy);
                    let a = fixed_to_alpha(fy);
                    s.blit_anti_v2(x, lower_y.wrapping_sub(1), (255 - a) as u8, a as u8);
                    fy = fy.wrapping_add(slope);
                    x = x.wrapping_add(1);
                    if x >= stopx {
                        break;
                    }
                }
                fy.wrapping_sub(FIXED_HALF)
            }
            HairKind::VLine => {
                let (y, stopy) = (x, stopx);
                let fx = fy.wrapping_add(FIXED_HALF);
                let xi = fixed_floor_to_int(fx);
                let mut a = fixed_to_alpha(fx);
                if a != 0 {
                    s.blit_v(xi, y, stopy.wrapping_sub(y), a as u8);
                }
                a = 255 - a;
                if a != 0 {
                    s.blit_v(xi.wrapping_sub(1), y, stopy.wrapping_sub(y), a as u8);
                }
                fx.wrapping_sub(FIXED_HALF)
            }
            HairKind::Vertish => {
                let (mut y, stopy) = (x, stopx);
                let mut fx = fy.wrapping_add(FIXED_HALF);
                loop {
                    let xi = fixed_floor_to_int(fx);
                    let a = fixed_to_alpha(fx);
                    s.blit_anti_h2(xi.wrapping_sub(1), y, (255 - a) as u8, a as u8);
                    fx = fx.wrapping_add(slope);
                    y = y.wrapping_add(1);
                    if y >= stopy {
                        break;
                    }
                }
                fx.wrapping_sub(FIXED_HALF)
            }
        }
    }
}

/// `fastfixdiv`：`SkLeftShift(a, 16) / b`。
fn fastfixdiv(a: i32, b: i32) -> i32 {
    (((a as u32) << 16) as i32).wrapping_div(b)
}

/// `any_bad_ints`：任一值为 `0x80000000`（巨大浮点转来的「整数 NaN」）。
fn any_bad_ints(a: i32, b: i32, c: i32, d: i32) -> bool {
    let bad = |x: i32| x & x.wrapping_neg();
    ((bad(a) | bad(b) | bad(c) | bad(d)) >> 31) != 0
}

/// `fd6_frac`。
fn fd6_frac(x: i32) -> i32 {
    x & (FDOT6_ONE - 1)
}

/// `partial_pixel_coverage`：小数部分，但整像素返回 64 而不是 0。
fn partial_pixel_coverage(pos: i32) -> i32 {
    fd6_frac(pos.wrapping_sub(1)) + 1
}

/// `do_anti_hairline(x0, y0, x1, y1, clip, blitter)`（26.6 定点端点）。
fn do_anti_hairline(
    mut x0: i32,
    mut y0: i32,
    mut x1: i32,
    mut y1: i32,
    clip: Option<IRect>,
    sink: &mut dyn Sink,
) {
    if any_bad_ints(x0, y0, x1, y1) {
        return;
    }
    // 超过 511 像素的线按端点各自右移一位求中点，递归二分。
    if x1.wrapping_sub(x0).wrapping_abs() > (511 << 6)
        || y1.wrapping_sub(y0).wrapping_abs() > (511 << 6)
    {
        let hx = (x0 >> 1).wrapping_add(x1 >> 1);
        let hy = (y0 >> 1).wrapping_add(y1 >> 1);
        do_anti_hairline(x0, y0, hx, hy, clip, sink);
        do_anti_hairline(hx, hy, x1, y1, clip, sink);
        return;
    }

    let mut clip = clip;
    let mut start_coverage;
    let mut stop_coverage;
    let mut istart;
    let mut istop;
    let mut fstart;
    let slope;
    let kind;

    if x1.wrapping_sub(x0).wrapping_abs() > y1.wrapping_sub(y0).wrapping_abs() {
        // 主要水平
        if x0 > x1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        istart = fdot6_floor(x0);
        istop = fdot6_ceil(x1);
        if y0 == y1 {
            slope = 0;
            kind = HairKind::HLine;
            fstart = fdot6_to_fixed(y0);
        } else {
            slope = fastfixdiv(y1.wrapping_sub(y0), x1.wrapping_sub(x0));
            // 把 fstart 调到第一个像素中心处的 y 截距
            let dx_to_center = FDOT6_HALF - fd6_frac(x0);
            fstart = fdot6_to_fixed(y0)
                .wrapping_add(slope.wrapping_mul(dx_to_center).wrapping_add(FDOT6_HALF) >> 6);
            kind = HairKind::Horish;
        }

        if istop.wrapping_sub(istart) == 1 {
            // 落在一个像素内
            start_coverage = x1.wrapping_sub(x0);
            stop_coverage = 0;
        } else {
            start_coverage = FDOT6_ONE - fd6_frac(x0);
            stop_coverage = fd6_frac(x1);
        }

        if let Some(c) = clip {
            if istart >= c.r || istop <= c.l {
                return;
            }
            if istart < c.l {
                fstart = fstart.wrapping_add(slope.wrapping_mul(c.l.wrapping_sub(istart)));
                istart = c.l;
                start_coverage = FDOT6_ONE;
                if istop.wrapping_sub(istart) == 1 {
                    start_coverage = partial_pixel_coverage(x1);
                    stop_coverage = 0;
                }
            }
            if istop > c.r {
                istop = c.r;
                stop_coverage = 0; // 最后一列不画
            }
            if istart == istop {
                return;
            }
            // y 是否完全在裁剪内
            let span = istop
                .wrapping_sub(istart)
                .wrapping_sub(1)
                .wrapping_mul(slope);
            let (mut top, mut bottom);
            if slope >= 0 {
                top = fixed_floor_to_int(fstart.wrapping_sub(FIXED_HALF));
                bottom = fixed_ceil_to_int(fstart.wrapping_add(span).wrapping_add(FIXED_HALF));
            } else {
                bottom = fixed_ceil_to_int(fstart.wrapping_add(FIXED_HALF));
                top = fixed_floor_to_int(fstart.wrapping_add(span).wrapping_sub(FIXED_HALF));
            }
            // 外扩一格，规避数值误差
            top = top.wrapping_sub(1);
            bottom = bottom.wrapping_add(1);
            if top >= c.b || bottom <= c.t {
                return;
            }
            if c.t <= top && c.b >= bottom {
                clip = None;
            }
        }
    } else {
        // 主要竖直
        if y0 > y1 {
            std::mem::swap(&mut x0, &mut x1);
            std::mem::swap(&mut y0, &mut y1);
        }
        istart = fdot6_floor(y0);
        istop = fdot6_ceil(y1);
        if x0 == x1 {
            if y0 == y1 {
                return; // 零长度
            }
            slope = 0;
            kind = HairKind::VLine;
            fstart = fdot6_to_fixed(x0);
        } else {
            slope = fastfixdiv(x1.wrapping_sub(x0), y1.wrapping_sub(y0));
            // 把 fstart 调到第一行像素中心处的 x 截距
            let dy_to_center = FDOT6_HALF - fd6_frac(y0);
            fstart = fdot6_to_fixed(x0)
                .wrapping_add(slope.wrapping_mul(dy_to_center).wrapping_add(FDOT6_HALF) >> 6);
            kind = HairKind::Vertish;
        }

        if istop.wrapping_sub(istart) == 1 {
            start_coverage = y1.wrapping_sub(y0);
            stop_coverage = 0;
        } else {
            start_coverage = FDOT6_ONE - fd6_frac(y0);
            stop_coverage = fd6_frac(y1);
        }

        if let Some(c) = clip {
            if istart >= c.b || istop <= c.t {
                return;
            }
            if istart < c.t {
                fstart = fstart.wrapping_add(slope.wrapping_mul(c.t.wrapping_sub(istart)));
                istart = c.t;
                start_coverage = FDOT6_ONE;
                if istop.wrapping_sub(istart) == 1 {
                    start_coverage = partial_pixel_coverage(y1);
                    stop_coverage = 0;
                }
            }
            if istop > c.b {
                istop = c.b;
                stop_coverage = 0; // 最后一行不画
            }
            if istart == istop {
                return;
            }
            // x 是否完全在裁剪内
            let span = istop
                .wrapping_sub(istart)
                .wrapping_sub(1)
                .wrapping_mul(slope);
            let (mut left, mut right);
            if slope >= 0 {
                left = fixed_floor_to_int(fstart.wrapping_sub(FIXED_HALF));
                right = fixed_ceil_to_int(fstart.wrapping_add(span).wrapping_add(FIXED_HALF));
            } else {
                right = fixed_ceil_to_int(fstart.wrapping_add(FIXED_HALF));
                left = fixed_floor_to_int(fstart.wrapping_add(span).wrapping_sub(FIXED_HALF));
            }
            left = left.wrapping_sub(1);
            right = right.wrapping_add(1);
            if left >= c.r || right <= c.l {
                return;
            }
            if c.l <= left && c.r >= right {
                clip = None;
            }
        }
    }

    // SkRectClipBlitter
    let mut rect_clip;
    let s: &mut dyn Sink = if let Some(c) = clip {
        rect_clip = RectClip {
            inner: sink,
            clip: c,
        };
        &mut rect_clip
    } else {
        sink
    };

    fstart = kind.draw_cap(s, istart, fstart, slope, start_coverage);
    istart = istart.wrapping_add(1);
    let full_spans = istop
        .wrapping_sub(istart)
        .wrapping_sub(i32::from(stop_coverage > 0));
    if full_spans > 0 {
        fstart = kind.draw_line(s, istart, istart.wrapping_add(full_spans), fstart, slope);
    }
    if stop_coverage > 0 {
        kind.draw_cap(s, istop.wrapping_sub(1), fstart, slope, stop_coverage);
    }
}

#[cfg(test)]
mod tests {
    use super::super::blit::MaskRef;
    use super::super::{FillType, Path, RRect};
    use super::*;
    use tiny_skia::Transform;

    /// 只记录覆盖率的 sink：每次写像素按调用顺序记成 (x, y, alpha)（`blitAntiV2` / `blitAntiH2`
    /// 经默认实现展开成单像素 `blitAntiH`）。
    #[derive(Default)]
    struct Log {
        px: Vec<(i32, i32, u8)>,
    }

    impl Sink for Log {
        fn blit_h(&mut self, x: i32, y: i32, width: i32) {
            for i in 0..width {
                self.px.push((x + i, y, 255));
            }
        }
        fn blit_anti_h(&mut self, x: i32, y: i32, aa: &[u8]) {
            for (i, &a) in aa.iter().enumerate() {
                self.px.push((x + i as i32, y, a));
            }
        }
        fn blit_v(&mut self, x: i32, y: i32, height: i32, alpha: u8) {
            for j in 0..height {
                self.px.push((x, y + j, alpha));
            }
        }
        fn blit_rect(&mut self, x: i32, y: i32, width: i32, height: i32) {
            for j in 0..height {
                self.blit_h(x, y + j, width);
            }
        }
        fn blit_mask(&mut self, _mask: &MaskRef, _clip: &IRect) {}
    }

    fn raw_of(path: &Path) -> RawPath {
        RawPath::new(path, Transform::identity(), FillType::WINDING).unwrap()
    }

    fn run(path: &Path, clip: IRect, cap: HairCap) -> Vec<(i32, i32, u8)> {
        let raw = raw_of(path);
        let mut log = Log::default();
        anti_hair_path(&raw, &clip, &mut log, cap);
        log.px
    }

    const CLIP16: IRect = IRect {
        l: 0,
        t: 0,
        r: 16,
        b: 16,
    };

    /// 水平线 (1, 2.25) → (4.5, 2.25)，Butt：
    /// - hair_path：bounds roundOut = [1,2,5,3]，外扩 1 → [0,1,6,4]，被裁剪包含 → 无裁剪；
    /// - 26.6：x0=64、x1=288、y=144；istart=1、istop=(288+63)>>6=5，HLine，fstart=144<<10=147456；
    ///   startCoverage=64−0=64，stopCoverage=288&63=32；
    /// - drawCap(1)：fy+½=180224 → y=2，a=(180224>>8)&255=192；下行 192·64>>6=192，上行 63·64>>6=63；
    /// - drawLine(2..4)：count=2，下行 192，上行 63；
    /// - drawCap(4, coverage 32)：下行 192·32>>6=96，上行 63·32>>6=31。
    #[test]
    fn horizontal_line_hline_blitter() {
        let mut p = Path::new();
        p.move_to(1., 2.25);
        p.line_to(4.5, 2.25);
        let got = run(&p, CLIP16, HairCap::Butt);
        let want = vec![
            (1, 2, 192),
            (1, 1, 63),
            (2, 2, 192),
            (3, 2, 192),
            (2, 1, 63),
            (3, 1, 63),
            (4, 2, 96),
            (4, 1, 31),
        ];
        assert_eq!(got, want);
    }

    /// 竖线 (3.5, 1) → (3.5, 4)，Square cap：
    /// - extend_pts：起点切线 (0,−3) 归一化为 (0,−1)，外推 0.5 → (3.5, 0.5)；终点切线
    ///   (3.5,4)−(3.5,0.5)=(0,3.5) → (0,1) → (3.5, 4.5)；
    /// - hair_path：bounds roundOut [3,1,4,4] 外扩 2 → [1,−1,6,6]，顶边越出 [0,0,16,16] → 带裁剪；
    /// - AntiHairLineRgn：clipBounds [−1,−1,17,17] 包含线段；26.6：x=224、y0=32、y1=288；
    ///   ir=[3−1, 0−1, 4+1, 5+1]=[2,−1,5,6]，不被包含 → Cliperator 矩形 [2,0,5,6]；
    /// - do_anti_hairline：VLine，istart=0、istop=5，startCoverage=64−32=32，stopCoverage=32；
    ///   裁剪检查 left=floor(229376−32768)−1=2、right=ceil(229376+32768)+1=5 → 完全在内，去掉裁剪；
    /// - fx+½=262144 → x=4，a=0：drawCap(0) 只画 x−1=3 列 255·32>>6=127；
    ///   drawLine(1..4) 画 3 列 255；drawCap(4) 再画 127。
    #[test]
    fn vertical_line_square_cap_with_clip() {
        let mut p = Path::new();
        p.move_to(3.5, 1.);
        p.line_to(3.5, 4.);
        let got = run(&p, CLIP16, HairCap::Square);
        let want = vec![
            (3, 0, 127),
            (3, 1, 255),
            (3, 2, 255),
            (3, 3, 255),
            (3, 4, 127),
        ];
        assert_eq!(got, want);
    }

    /// 斜线 (1, 1) → (5, 3)，Horish：
    /// - 26.6：(64,64)→(320,192)；|dx|=256 > |dy|=128；istart=1、istop=5；
    ///   slope=(128<<16)/256=32768；dx_to_center=32；fstart=65536+((32768·32+32)>>6)=81920；
    ///   startCoverage=64、stopCoverage=0；bounds 外扩 1 → [0,0,6,4]，无裁剪；
    /// - drawCap(1)：fy=114688 → lower_y=1，a=192 → blitAntiV2(1,0, 63, 192)；返回 114688；
    /// - drawLine(2..5)：fy=147456 → (2,1,191,64)；180224 → (3,1,63,192)；212992 → (4,2,191,64)。
    #[test]
    fn horish_line() {
        let mut p = Path::new();
        p.move_to(1., 1.);
        p.line_to(5., 3.);
        let got = run(&p, CLIP16, HairCap::Butt);
        let want = vec![
            (1, 0, 63),
            (1, 1, 192),
            (2, 1, 191),
            (2, 2, 64),
            (3, 1, 63),
            (3, 2, 192),
            (4, 2, 191),
            (4, 3, 64),
        ];
        assert_eq!(got, want);
    }

    /// 斜线 (1, 1) → (3, 5)，Vertish：与 `horish_line` 转置对称，定点计算完全相同
    /// （slope=32768、fstart=81920），blitAntiH2 代替 blitAntiV2。
    #[test]
    fn vertish_line() {
        let mut p = Path::new();
        p.move_to(1., 1.);
        p.line_to(3., 5.);
        let got = run(&p, CLIP16, HairCap::Butt);
        let want = vec![
            (0, 1, 63),
            (1, 1, 192),
            (1, 2, 191),
            (2, 2, 64),
            (1, 3, 63),
            (2, 3, 192),
            (2, 4, 191),
            (3, 4, 64),
        ];
        assert_eq!(got, want);
    }

    /// `SkPath::RRect([2,2,18,18], 半径 4)`（kCW、起点 6）：move (2,14)，line → (2,6)，
    /// conic (2,2) → (6,2)（w=√2/2），……
    /// - 左边 (2,14)→(2,6)：VLine，x=128 → fx+½=163840，x=2、a=128；istart=6、istop=14，
    ///   startCoverage=64、stopCoverage=0 → (2,6,128)、(1,6,127)，再 blitV 7 行 128 / 127；
    /// - 左上角圆锥：quad_error k=(w−1)/(4(2+w−1))≈−0.042893，误差 √2·4|k|≈0.2426 ≤ 0.25 →
    ///   pow2=0，一段二次曲线 (2,6),(2,2),(6,2)；compute_int_quad_dist：dx=dy=2 → 2+1=3，
    ///   level=(33−30)>>1=1 → 两段折线，t=½ 处 (A·½+B)·½+C=(3,3)；
    /// - (2,6)→(3,3)：交换后 (192,192)→(128,384)，Vertish，slope=(−64<<16)/192=−21845，
    ///   fstart=196608+((−21845·32+32)>>6)=185686；istart=3、istop=6；
    ///   drawCap(3)：fx=218454 → x=3、a=85 → H2(2,3,170,85)，返回 163841；
    ///   drawLine：196609 → x=3、a=0 → H2(2,4,255,0)；174764 → x=2、a=170 → H2(1,5,85,170)；
    /// - (3,3)→(6,2)：Horish，slope=−21845、fstart=185686、istart=3、istop=6；
    ///   drawCap(3) → V2(3,2,170,85)；drawLine：V2(4,2,255,0)、V2(5,1,85,170)。
    #[test]
    fn rrect_corner_conic() {
        let rr = RRect::new([2., 2., 18., 18.], [[4., 4.]; 4]);
        let p = Path::rrect(&rr);
        let clip = IRect {
            l: 0,
            t: 0,
            r: 32,
            b: 32,
        };
        let got = run(&p, clip, HairCap::Butt);
        let mut want = vec![(2, 6, 128), (1, 6, 127)];
        want.extend((7..14).map(|y| (2, y, 128)));
        want.extend((7..14).map(|y| (1, y, 127)));
        want.extend([
            // (2,6)→(3,3)：Vertish
            (2, 3, 170),
            (3, 3, 85),
            (2, 4, 255),
            (3, 4, 0),
            (1, 5, 85),
            (2, 5, 170),
            // (3,3)→(6,2)：Horish
            (3, 2, 170),
            (3, 3, 85),
            (4, 2, 255),
            (4, 3, 0),
            (5, 1, 85),
            (5, 2, 170),
        ]);
        assert!(got.len() > want.len());
        assert_eq!(&got[..want.len()], &want[..]);
    }
}
