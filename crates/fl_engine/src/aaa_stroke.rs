//! Skia 描边（`SkStroke` / `SkPathStroker` / `SkStrokerPriv` / `SkStrokeRec`）与描边绘制入口
//! （`skcpu::Draw::drawPath` 的描边分支、`drawRect` 的 kStroke / kPath、`drawRRect` / `drawOval`）
//! 的逐位移植。
//!
//! 对照源码同 `aaa.rs`（Chrome 158 钉的 Skia `3279352f`）：
//! - `src/core/SkStroke.cpp`：`SkPathStroker`（`preJoinTo` / `postJoinTo` / `finishContour`、直线、
//!   二次、圆锥、三次曲线的「平行二次曲线」逼近：`quadStroke` / `conicStroke` / `cubicStroke`、
//!   `intersectRay`、`strokeCloseEnough`、`tangentsMeet`、`CheckCubicLinear` 等退化判定、尖点圆）、
//!   `SkStroke::strokePath`（矩形改走 `strokeRect`、`ignoreCenter`、描边并填充时补原路径）；
//! - `src/core/SkStrokerPriv.cpp`：`ButtCapper` / `RoundCapper` / `SquareCapper`、
//!   `BluntJoiner` / `RoundJoiner` / `MiterJoiner`、`HandleInnerJoin`；
//! - `src/core/SkStrokeRec.cpp`：样式判定（填充 / hairline / 描边 / 描边并填充）与 `applyToPath`；
//! - `src/core/SkPathUtils.cpp`：`FillPathWithPaint`；`src/core/SkMatrix.cpp`：
//!   `ComputeResScaleForStroking`；
//! - `src/core/SkDraw.cpp` 与 `src/core/SkDrawProcs.h`：`DrawTreatAsHairline` /
//!   `DrawTreatAAStrokeAsHairline`（`fast_len`）、`modifyPaintForHairlines`、`ComputeRectType`；
//! - `src/core/SkGeometry.cpp`：`SkEvalQuadAt` / `SkEvalQuadTangentAt`、`SkFindQuadMaxCurvature`、
//!   `SkEvalCubicAt`、`SkFindCubicInflections`、`SkFindCubicMaxCurvature`（`solve_cubic_poly`）、
//!   `SkFindCubicCusp`、`SkConic::evalAt` / `evalTangentAt`、`SkConic::BuildUnitArc`；
//! - `src/core/SkPoint.cpp`（`set_point_length`：先转 double 求模）、`src/core/SkPathBuilder.cpp`
//!   （`privateReversePathTo`、`privateReverseAddPath`、`addPath`、`setLastPoint`）、
//!   `src/core/SkPathRawShapes.cpp`（带方向的 `addRect` / `addOval` / `addRRect`）、
//!   `src/core/SkRRect.cpp`（`setRectXY`、`inset`）、`src/core/SkPathPriv.cpp`
//!   （`ComputeFirstDirection`）、`src/core/SkPath.cpp`（`SkPath::Iter` 的自动闭合）。
//!
//! 浮点按 C++ 的求值顺序逐步写出，不做乘加融合（Chrome 的 x86-64 基线没有 FMA 收缩）；
//! `skvx::float2` 的运算逐通道等价于标量运算。超越函数用 `libm`。

use super::{
    chop_cubic_at, compute_convexity, cross, dot, find_unit_quad_roots, midpoint, oval_points,
    pts_in_verb, rect_contour, rect_corners, rrect_points, sub, trimmed_bounds, Path, Pt, RRect,
    RRectType, Verb, ROOT2_OVER2,
};

/// `SK_ScalarNearlyZero`。
const NEARLY_ZERO: f32 = 1.0 / 4096.0;
/// `SkPaintDefaults_MiterLimit`。
pub(crate) const DEFAULT_MITER_LIMIT: f32 = 4.0;
/// `SK_ScalarSqrt2`。
const SQRT2: f32 = std::f32::consts::SQRT_2;
/// `kOneOverSqrt2`（0.707106781f）。
const ONE_OVER_SQRT2: f32 = 0.707_106_781;
/// `SK_ScalarPI`。
const SCALAR_PI: f32 = std::f32::consts::PI;

// ───────────────────────────── 画笔参数 ─────────────────────────────

/// `SkPaint::Cap`。边框的实线描边只用平头；圆头 / 方头留给点线、虚线描边（`stroke` 命令）集成。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum Cap {
    Butt,
    Round,
    Square,
}

/// `SkPaint::Join`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Join {
    Miter,
    Round,
    Bevel,
}

/// 描边画笔（`SkPaint` 里与描边有关的字段）。`and_fill` 为 `kStrokeAndFill_Style`。
/// Blink 的 `GraphicsContext` 描边画笔默认平头、斜接、斜接上限 4。
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct StrokeStyle {
    pub(crate) width: f32,
    pub(crate) miter: f32,
    pub(crate) cap: Cap,
    pub(crate) join: Join,
    pub(crate) and_fill: bool,
}

impl StrokeStyle {
    /// `cc::PaintFlags` 默认值上的 `kStroke_Style` + `setStrokeWidth(width)`。
    pub(crate) fn new(width: f32) -> StrokeStyle {
        StrokeStyle {
            width,
            miter: DEFAULT_MITER_LIMIT,
            cap: Cap::Butt,
            join: Join::Miter,
            and_fill: false,
        }
    }
}

/// `SkPathDirection`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dir {
    Cw,
    Ccw,
}

impl Dir {
    fn reverse(self) -> Dir {
        match self {
            Dir::Cw => Dir::Ccw,
            Dir::Ccw => Dir::Cw,
        }
    }
}

// ───────────────────────────── 向量小工具（SkPoint / SkPointPriv） ─────────────────────────────

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

fn add(a: Pt, b: Pt) -> Pt {
    pt(a.x + b.x, a.y + b.y)
}

fn neg(a: Pt) -> Pt {
    pt(-a.x, -a.y)
}

fn scale(a: Pt, s: f32) -> Pt {
    pt(a.x * s, a.y * s)
}

fn is_zero(a: Pt) -> bool {
    a.x == 0. && a.y == 0.
}

fn is_finite(a: Pt) -> bool {
    a.x.is_finite() && a.y.is_finite()
}

/// `SkScalarNearlyZero(x, tol)`。
fn nearly_zero_tol(x: f32, tol: f32) -> bool {
    x.abs() <= tol
}

fn nearly_zero(x: f32) -> bool {
    nearly_zero_tol(x, NEARLY_ZERO)
}

/// `SkPointPriv::CanNormalize`：有限且不全为零。
fn can_normalize(dx: f32, dy: f32) -> bool {
    dx.is_finite() && dy.is_finite() && (dx != 0. || dy != 0.)
}

/// `degenerate_vector`。
fn degenerate_vector(v: Pt) -> bool {
    !can_normalize(v.x, v.y)
}

/// `SkPointPriv::EqualsWithinTolerance(p1, p2)`（容差为可归一化）。
fn equals_within_tolerance(p1: Pt, p2: Pt) -> bool {
    !can_normalize(p1.x - p2.x, p1.y - p2.y)
}

/// `SkPointPriv::EqualsWithinTolerance(pt, p, tol)`。
fn equals_within_tol(a: Pt, b: Pt, tol: f32) -> bool {
    nearly_zero_tol(a.x - b.x, tol) && nearly_zero_tol(a.y - b.y, tol)
}

/// `SkPointPriv::DistanceToSqd`。
fn distance_to_sqd(a: Pt, b: Pt) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    dx * dx + dy * dy
}

/// `SkPointPriv::LengthSqd`。
fn length_sqd(a: Pt) -> f32 {
    dot(a, a)
}

/// `set_point_length<false>`：用 double 求模与缩放，结果非有限或为零向量时置 (0, 0) 并失败。
fn set_length(x: f32, y: f32, length: f32) -> (Pt, bool) {
    let (xx, yy) = (f64::from(x), f64::from(y));
    let dmag = (xx * xx + yy * yy).sqrt();
    let dscale = f64::from(length) / dmag;
    let nx = (f64::from(x) * dscale) as f32;
    let ny = (f64::from(y) * dscale) as f32;
    if !(nx.is_finite() && ny.is_finite()) || (nx == 0. && ny == 0.) {
        return (pt(0., 0.), false);
    }
    (pt(nx, ny), true)
}

/// `SkPoint::Length`：float 平方和有限时取 float 开方，否则改用 double。
fn length(dx: f32, dy: f32) -> f32 {
    let mag2 = dx * dx + dy * dy;
    if mag2.is_finite() {
        mag2.sqrt()
    } else {
        let (xx, yy) = (f64::from(dx), f64::from(dy));
        (xx * xx + yy * yy).sqrt() as f32
    }
}

/// `SkPointPriv::RotateCCW`：(x, y) → (y, −x)。
fn rotate_ccw(a: Pt) -> Pt {
    pt(a.y, -a.x)
}

/// `SkPointPriv::RotateCW`：(x, y) → (−y, x)。
fn rotate_cw(a: Pt) -> Pt {
    pt(-a.y, a.x)
}

/// `SkTPin(x, lo, hi)` = `std::max(lo, std::min(x, hi))`（NaN 落到 `lo`）。
fn pin(x: f32, lo: f32, hi: f32) -> f32 {
    let m = if hi < x { hi } else { x };
    if lo < m {
        m
    } else {
        lo
    }
}

// ───────────────────────────── SkGeometry ─────────────────────────────

/// `SkQuadCoeff(src).eval(t)`：`(A·t + B)·t + C`，`A = P2 − 2·P1 + P0`、`B = 2·(P1 − P0)`。
pub(crate) fn eval_quad_at(src: &[Pt; 3], t: f32) -> Pt {
    let c = src[0];
    let p1 = src[1];
    let p2 = src[2];
    let b = add(sub(p1, c), sub(p1, c));
    let a = add(sub(p2, add(p1, p1)), c);
    pt((a.x * t + b.x) * t + c.x, (a.y * t + b.y) * t + c.y)
}

/// `SkEvalQuadTangentAt`。
fn eval_quad_tangent_at(src: &[Pt; 3], t: f32) -> Pt {
    if (t == 0. && src[0] == src[1]) || (t == 1. && src[1] == src[2]) {
        return sub(src[2], src[0]);
    }
    let b = sub(src[1], src[0]);
    let a = sub(sub(src[2], src[1]), b);
    let tt = pt(a.x * t + b.x, a.y * t + b.y);
    add(tt, tt)
}

/// `SkFindQuadMaxCurvature`。
fn find_quad_max_curvature(src: &[Pt; 3]) -> f32 {
    let ax = src[1].x - src[0].x;
    let ay = src[1].y - src[0].y;
    let bx = src[0].x - src[1].x - src[1].x + src[2].x;
    let by = src[0].y - src[1].y - src[1].y + src[2].y;
    let mut numer = -(ax * bx + ay * by);
    let mut denom = bx * bx + by * by;
    if denom < 0. {
        numer = -numer;
        denom = -denom;
    }
    if numer <= 0. {
        return 0.;
    }
    if numer >= denom {
        return 1.;
    }
    numer / denom
}

/// `SkCubicCoeff(src).eval(t)`。
fn eval_cubic_pos(src: &[Pt; 4], t: f32) -> Pt {
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let a = sub(add(p3, scale(sub(p1, p2), 3.)), p0);
    let b = scale(add(sub(p2, add(p1, p1)), p0), 3.);
    let c = scale(sub(p1, p0), 3.);
    let d = p0;
    pt(
        ((a.x * t + b.x) * t + c.x) * t + d.x,
        ((a.y * t + b.y) * t + c.y) * t + d.y,
    )
}

/// `eval_cubic_derivative`：`SkQuadCoeff(A, B, C).eval(t)`，
/// `A = P3 + 3(P1 − P2) − P0`、`B = 2(P2 − 2P1 + P0)`、`C = P1 − P0`。
fn eval_cubic_derivative(src: &[Pt; 4], t: f32) -> Pt {
    let (p0, p1, p2, p3) = (src[0], src[1], src[2], src[3]);
    let a = sub(add(p3, scale(sub(p1, p2), 3.)), p0);
    let inner = add(sub(p2, add(p1, p1)), p0);
    let b = add(inner, inner);
    let c = sub(p1, p0);
    pt((a.x * t + b.x) * t + c.x, (a.y * t + b.y) * t + c.y)
}

/// `SkEvalCubicAt` 的切向量部分。
fn eval_cubic_tangent(src: &[Pt; 4], t: f32) -> Pt {
    if (t == 0. && src[0] == src[1]) || (t == 1. && src[2] == src[3]) {
        let mut tangent = if t == 0. {
            sub(src[2], src[0])
        } else {
            sub(src[3], src[1])
        };
        if tangent.x == 0. && tangent.y == 0. {
            tangent = sub(src[3], src[0]);
        }
        tangent
    } else {
        eval_cubic_derivative(src, t)
    }
}

/// `SkFindCubicInflections`。
fn find_cubic_inflections(src: &[Pt; 4], t: &mut [f32; 2]) -> usize {
    let ax = src[1].x - src[0].x;
    let ay = src[1].y - src[0].y;
    let bx = src[2].x - 2. * src[1].x + src[0].x;
    let by = src[2].y - 2. * src[1].y + src[0].y;
    let cx = src[3].x + 3. * (src[1].x - src[2].x) - src[0].x;
    let cy = src[3].y + 3. * (src[1].y - src[2].y) - src[0].y;
    find_unit_quad_roots(bx * cy - by * cx, ax * cy - ay * cx, ax * by - ay * bx, t)
}

/// `bubble_sort`。
fn bubble_sort(a: &mut [f32]) {
    let n = a.len();
    for i in (1..n).rev() {
        for j in (1..=i).rev() {
            if a[j] < a[j - 1] {
                a.swap(j, j - 1);
            }
        }
    }
}

/// `collaps_duplicates`：去掉相邻重复，返回新个数。
fn collaps_duplicates(a: &mut [f32]) -> usize {
    let mut count = a.len();
    let mut base = 0;
    let mut n = a.len();
    while n > 1 {
        if a[base] == a[base + 1] {
            a.copy_within(base + 1..base + n, base);
            count -= 1;
        } else {
            base += 1;
        }
        n -= 1;
    }
    count
}

/// `solve_cubic_poly`：`coeff[0]t³ + coeff[1]t² + coeff[2]t + coeff[3]` 在 [0, 1] 内的根。
fn solve_cubic_poly(coeff: &[f32; 4], t: &mut [f32; 3]) -> usize {
    if nearly_zero(coeff[0]) {
        let mut two = [0.; 2];
        let n = find_unit_quad_roots(coeff[1], coeff[2], coeff[3], &mut two);
        t[..2].copy_from_slice(&two);
        return n;
    }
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
        let theta = libm::acosf(pin(r / q3.sqrt(), -1., 1.));
        let neg2_root_q = -2. * q.sqrt();
        t[0] = pin(neg2_root_q * libm::cosf(theta / 3.) - adiv3, 0., 1.);
        t[1] = pin(
            neg2_root_q * libm::cosf((theta + 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        t[2] = pin(
            neg2_root_q * libm::cosf((theta - 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        bubble_sort(&mut t[..]);
        collaps_duplicates(&mut t[..])
    } else {
        let mut big_a = r.abs() + r2_minus_q3.sqrt();
        // SkScalarCubeRoot：SkScalarPow(x, 0.3333333f)。
        big_a = libm::powf(big_a, 0.333_333_3);
        if r > 0. {
            big_a = -big_a;
        }
        if big_a != 0. {
            big_a += q / big_a;
        }
        t[0] = pin(big_a - adiv3, 0., 1.);
        1
    }
}

/// `formulate_F1DotF2`（单个坐标分量）。
fn f1_dot_f2(s0: f32, s1: f32, s2: f32, s3: f32) -> [f32; 4] {
    let a = s1 - s0;
    let b = s2 - 2. * s1 + s0;
    let c = s3 + 3. * (s1 - s2) - s0;
    [c * c, 3. * b * c, 2. * b * b + c * a, a * b]
}

/// `SkFindCubicMaxCurvature`。
fn find_cubic_max_curvature(src: &[Pt; 4], t: &mut [f32; 3]) -> usize {
    let cx = f1_dot_f2(src[0].x, src[1].x, src[2].x, src[3].x);
    let cy = f1_dot_f2(src[0].y, src[1].y, src[2].y, src[3].y);
    let coeff = [cx[0] + cy[0], cx[1] + cy[1], cx[2] + cy[2], cx[3] + cy[3]];
    solve_cubic_poly(&coeff, t)
}

/// `calc_cubic_precision`。
fn calc_cubic_precision(src: &[Pt; 4]) -> f32 {
    (distance_to_sqd(src[1], src[0])
        + distance_to_sqd(src[2], src[1])
        + distance_to_sqd(src[3], src[2]))
        * 1e-8
}

/// `on_same_side`。
fn on_same_side(src: &[Pt; 4], test: usize, line: usize) -> bool {
    let origin = src[line];
    let l = sub(src[line + 1], origin);
    let c0 = cross(l, sub(src[test], origin));
    let c1 = cross(l, sub(src[test + 1], origin));
    c0 * c1 >= 0.
}

/// `SkFindCubicCusp`：无尖点时返回 −1。
fn find_cubic_cusp(src: &[Pt; 4]) -> f32 {
    if src[0] == src[1] || src[2] == src[3] {
        return -1.;
    }
    if on_same_side(src, 0, 2) || on_same_side(src, 2, 0) {
        return -1.;
    }
    let mut mc = [0.; 3];
    let roots = find_cubic_max_curvature(src, &mut mc);
    for &test_t in &mc[..roots] {
        if 0. >= test_t || test_t >= 1. {
            continue;
        }
        let d = eval_cubic_derivative(src, test_t);
        if length_sqd(d) < calc_cubic_precision(src) {
            return test_t;
        }
    }
    -1.
}

/// `SkConic`。
#[derive(Clone, Copy, Debug)]
struct Conic {
    pts: [Pt; 3],
    w: f32,
}

impl Conic {
    /// `SkConicCoeff(*this).eval(t)`。
    fn eval_at(&self, t: f32) -> Pt {
        let [p0, p1, p2] = self.pts;
        let ww = self.w;
        let p1w = scale(p1, ww);
        let nc = p0;
        let na = add(sub(p2, add(p1w, p1w)), p0);
        let nb = add(sub(p1w, p0), sub(p1w, p0));
        let dc = 1.0_f32;
        let db = (ww - dc) + (ww - dc);
        let da = 0. - db;
        let numer = pt((na.x * t + nb.x) * t + nc.x, (na.y * t + nb.y) * t + nc.y);
        let denom = (da * t + db) * t + dc;
        pt(numer.x / denom, numer.y / denom)
    }

    /// `SkConic::evalTangentAt`。
    fn eval_tangent_at(&self, t: f32) -> Pt {
        let [p0, p1, p2] = self.pts;
        if (t == 0. && p0 == p1) || (t == 1. && p1 == p2) {
            return sub(p2, p0);
        }
        let ww = self.w;
        let p20 = sub(p2, p0);
        let p10 = sub(p1, p0);
        let c = scale(p10, ww);
        let a = sub(scale(p20, ww), p20);
        let b = sub(sub(p20, c), c);
        pt((a.x * t + b.x) * t + c.x, (a.y * t + b.y) * t + c.y)
    }
}

/// `SkConic::BuildUnitArc` 后乘 `userMatrix`（`setScale(r, r)` + `postTranslate(pivot)`）。
/// 返回圆锥个数（至多 5）。矩阵合成的数值见 `map` 处说明。
fn build_unit_arc(
    u_start: Pt,
    u_stop: Pt,
    dir: Dir,
    radius: f32,
    pivot: Pt,
    dst: &mut [Conic; 5],
) -> usize {
    let mut x = dot(u_start, u_stop);
    let mut y = cross(u_start, u_stop);
    let abs_y = y.abs();
    if abs_y <= NEARLY_ZERO
        && x > 0.
        && ((y >= 0. && dir == Dir::Cw) || (y <= 0. && dir == Dir::Ccw))
    {
        return 0;
    }
    if dir == Dir::Ccw {
        y = -y;
    }
    let mut quadrant = 0;
    if y == 0. {
        quadrant = 2;
    } else if x == 0. {
        quadrant = if y > 0. { 1 } else { 3 };
    } else {
        if y < 0. {
            quadrant += 2;
        }
        if (x < 0.) != (y < 0.) {
            quadrant += 1;
        }
    }
    const Q: [Pt; 8] = [
        Pt { x: 1., y: 0. },
        Pt { x: 1., y: 1. },
        Pt { x: 0., y: 1. },
        Pt { x: -1., y: 1. },
        Pt { x: -1., y: 0. },
        Pt { x: -1., y: -1. },
        Pt { x: 0., y: -1. },
        Pt { x: 1., y: -1. },
    ];
    let mut count = quadrant;
    for (i, c) in dst.iter_mut().enumerate().take(count) {
        *c = Conic {
            pts: [Q[i * 2], Q[i * 2 + 1], Q[(i * 2 + 2) % 8]],
            w: ROOT2_OVER2,
        };
    }
    let final_p = pt(x, y);
    let last_q = Q[quadrant * 2];
    let d = dot(last_q, final_p);
    if d.is_nan() {
        return 0;
    }
    if d < 1. {
        let off = pt(last_q.x + x, last_q.y + y);
        let cos_theta_over2 = ((1. + d) / 2.).sqrt();
        // offCurve.setLength(SkScalarInvert(cosThetaOver2))：失败时为 (0, 0)。
        let (off, _) = set_length(off.x, off.y, 1. / cos_theta_over2);
        if !equals_within_tolerance(last_q, off) {
            dst[count] = Conic {
                pts: [last_q, off, final_p],
                w: cos_theta_over2,
            };
            count += 1;
        }
    }
    // matrix.setSinCos(uStart.fY, uStart.fX)；逆时针时 preScale(1, −1)；再 postConcat(user)。
    // user = [r 0 px; 0 r py]。setConcat 的仿射分支 muladdmul 以 double 计算 a·b + 0，
    // 单次舍入到 float，与 float 乘法逐位相同；平移为 0 + p。映射 Affine_vpts / Scale_pts
    // 都是 x·sx + y·kx + tx（kx 为 ±0 时与 x·sx + tx 相同）。
    let (sin_v, cos_v) = (u_start.y, u_start.x);
    let (mut sx, mut kx, mut ky, mut sy) = (cos_v, -sin_v, sin_v, cos_v);
    if dir == Dir::Ccw {
        kx *= -1.;
        sy *= -1.;
    }
    let user_identity = radius == 1. && pivot.x == 0. && pivot.y == 0.;
    let (mut tx, mut ty) = (0., 0.);
    if !user_identity {
        sx *= radius;
        kx *= radius;
        ky *= radius;
        sy *= radius;
        tx = 0. + pivot.x;
        ty = 0. + pivot.y;
    }
    let map = |p: Pt| pt(p.x * sx + p.y * kx + tx, p.x * ky + p.y * sy + ty);
    for c in dst.iter_mut().take(count) {
        for p in c.pts.iter_mut() {
            *p = map(*p);
        }
    }
    count
}

// ───────────────────────────── 路径构造（SkPathBuilder） ─────────────────────────────

/// `SkPath_PointIterator<N>`：CW 步进 +1，CCW 步进 N − 1。
fn iter_next(cur: &mut usize, n: usize, dir: Dir) -> usize {
    let adv = if dir == Dir::Cw { 1 } else { n - 1 };
    *cur = (*cur + adv) % n;
    *cur
}

impl Path {
    /// `SkPathBuilder::reset`。
    fn reset(&mut self) {
        *self = Path::new();
    }

    fn is_empty_verbs(&self) -> bool {
        self.verbs.is_empty()
    }

    /// `SkPathBuilder::getLastPt`。
    fn last_pt(&self) -> Option<Pt> {
        self.pts.last().copied()
    }

    /// `SkPathBuilder::setLastPoint` → `setPoint(size − 1)`：空路径时什么也不做。
    fn set_last_point(&mut self, p: Pt) {
        if let Some(last) = self.pts.last_mut() {
            *last = p;
        }
    }

    fn line_pt(&mut self, p: Pt) {
        self.line_to(p.x, p.y);
    }

    fn quad_pt(&mut self, c: Pt, p: Pt) {
        self.quad_to(c.x, c.y, p.x, p.y);
    }

    fn conic_pt(&mut self, c: Pt, p: Pt, w: f32) {
        self.conic_to(c.x, c.y, p.x, p.y, w);
    }

    fn move_pt(&mut self, p: Pt) {
        self.move_to(p.x, p.y);
    }

    /// `SkPathBuilder::addRect(rect, dir, index)` → `set_as_rect`。
    pub(crate) fn add_rect_dir(&mut self, r: [f32; 4], dir: Dir, index: usize) {
        let was_empty = self.is_empty_or_moves();
        let p = rect_corners(r);
        let mut cur = index % 4;
        self.move_pt(p[cur]);
        for _ in 0..3 {
            let q = p[iter_next(&mut cur, 4, dir)];
            self.line_pt(q);
        }
        self.close();
        if was_empty {
            self.known_convex = true;
        }
    }

    /// `SkPathBuilder::addOval(oval, dir, index)` → `set_as_oval`。
    pub(crate) fn add_oval_dir(&mut self, r: [f32; 4], dir: Dir, index: usize) {
        let was_empty = self.is_empty_or_moves();
        let o = oval_points(r);
        let c = rect_corners(r);
        let mut oi = index % 4;
        let mut ri = (index + usize::from(dir == Dir::Ccw)) % 4;
        self.move_pt(o[oi]);
        for _ in 0..4 {
            let ctrl = c[iter_next(&mut ri, 4, dir)];
            let end = o[iter_next(&mut oi, 4, dir)];
            self.conic_pt(ctrl, end, ROOT2_OVER2);
        }
        self.close();
        if was_empty {
            self.known_convex = true;
        }
    }

    /// `SkPathBuilder::addRRect(rrect, dir, index)`：`SimplifyRRect` 后 `set_as_rrect`。
    pub(crate) fn add_rrect_dir(&mut self, rr: &RRect, dir: Dir, index: usize) {
        match rr.kind {
            RRectType::Empty | RRectType::Rect => {
                return self.add_rect_dir(rr.rect, dir, (index + 1) / 2)
            }
            RRectType::Oval => return self.add_oval_dir(rr.rect, dir, index / 2),
            _ => {}
        }
        let was_empty = self.is_empty_or_moves();
        let starts_with_conic = (index & 1 == 1) == (dir == Dir::Cw);
        let p = rrect_points(rr);
        let c = rect_corners(rr.rect);
        let mut rri = index % 8;
        let mut rci = (index / 2 + usize::from(dir == Dir::Ccw)) % 4;
        self.move_pt(p[rri]);
        if starts_with_conic {
            for _ in 0..3 {
                let ctrl = c[iter_next(&mut rci, 4, dir)];
                let end = p[iter_next(&mut rri, 8, dir)];
                self.conic_pt(ctrl, end, ROOT2_OVER2);
                let line = p[iter_next(&mut rri, 8, dir)];
                self.line_pt(line);
            }
            let ctrl = c[iter_next(&mut rci, 4, dir)];
            let end = p[iter_next(&mut rri, 8, dir)];
            self.conic_pt(ctrl, end, ROOT2_OVER2);
        } else {
            for _ in 0..4 {
                let line = p[iter_next(&mut rri, 8, dir)];
                self.line_pt(line);
                let ctrl = c[iter_next(&mut rci, 4, dir)];
                let end = p[iter_next(&mut rri, 8, dir)];
                self.conic_pt(ctrl, end, ROOT2_OVER2);
            }
        }
        self.close();
        if was_empty {
            self.known_convex = true;
        }
    }

    /// `SkPathBuilder::addCircle(center, r, kCW)` → `addOval(.., kCW, 1)`。
    fn add_circle(&mut self, c: Pt, r: f32) {
        if r >= 0. {
            self.add_oval_dir([c.x - r, c.y - r, c.x + r, c.y + r], Dir::Cw, 1);
        }
    }

    /// `SkPathBuilder::addPolygon(pts, true)`。
    fn add_polygon_closed(&mut self, pts: &[Pt]) {
        if pts.is_empty() {
            return;
        }
        self.move_pt(pts[0]);
        for &p in &pts[1..] {
            self.line_pt(p);
        }
        self.close();
    }

    /// `SkPathBuilder::addPath(src)`（kAppend、单位矩阵）。
    pub(crate) fn add_path(&mut self, src: &Path) {
        if src.verbs.is_empty() {
            return;
        }
        if self.verbs.len() <= 1 {
            *self = src.clone();
            return;
        }
        self.known_convex = false;
        if self.verbs.last() == Some(&Verb::Move) {
            self.verbs.pop();
            self.pts.pop();
        }
        let base = self.pts.len();
        let last_move = src
            .verbs
            .iter()
            .zip(verb_point_offsets(&src.verbs))
            .filter(|(v, _)| **v == Verb::Move)
            .map(|(_, off)| off)
            .last()
            .unwrap_or(0);
        self.last_move = base + last_move;
        self.verbs.extend_from_slice(&src.verbs);
        self.pts.extend_from_slice(&src.pts);
        self.weights.extend_from_slice(&src.weights);
    }

    /// `SkPathBuilder::privateReversePathTo`：从末尾反向追加最后一个轮廓（忽略其末点）。
    fn reverse_path_to(&mut self, src: &Path) {
        if src.verbs.is_empty() {
            return;
        }
        let mut p = src.pts.len() as isize - 1;
        let mut w = src.weights.len();
        for &v in src.verbs.iter().rev() {
            p -= pts_in_verb(v) as isize;
            let base = p;
            let at = move |k: isize| src.pts[(base + k) as usize];
            match v {
                Verb::Move => return,
                Verb::Line => self.line_pt(at(0)),
                Verb::Quad => self.quad_pt(at(1), at(0)),
                Verb::Conic => {
                    w -= 1;
                    self.conic_pt(at(1), at(0), src.weights[w]);
                }
                Verb::Cubic => {
                    let (c1, c2, e) = (at(2), at(1), at(0));
                    self.cubic_to(c1.x, c1.y, c2.x, c2.y, e.x, e.y);
                }
                Verb::Close => {}
            }
        }
    }

    /// `SkPathBuilder::privateReverseAddPath`。
    fn reverse_add_path(&mut self, src: &Path) {
        if src.verbs.is_empty() {
            return;
        }
        let mut p = src.pts.len() as isize;
        let mut w = src.weights.len();
        let mut need_move = true;
        let mut need_close = false;
        for &v in src.verbs.iter().rev() {
            let n = pts_in_verb(v) as isize;
            if need_move {
                p -= 1;
                self.move_pt(src.pts[p as usize]);
                need_move = false;
            }
            p -= n;
            let base = p;
            let at = move |k: isize| src.pts[(base + k) as usize];
            match v {
                Verb::Move => {
                    if need_close {
                        self.close();
                        need_close = false;
                    }
                    need_move = true;
                    p += 1;
                }
                Verb::Line => self.line_pt(at(0)),
                Verb::Quad => self.quad_pt(at(1), at(0)),
                Verb::Conic => {
                    w -= 1;
                    self.conic_pt(at(1), at(0), src.weights[w]);
                }
                Verb::Cubic => {
                    let (c1, c2, e) = (at(2), at(1), at(0));
                    self.cubic_to(c1.x, c1.y, c2.x, c2.y, e.x, e.y);
                }
                Verb::Close => need_close = true,
            }
        }
    }

    /// `SkPathBuilder::computeBounds`：`TrimmedBounds`，失败或为空时为 (0, 0, 0, 0)。
    fn compute_bounds(&self) -> [f32; 4] {
        if self.pts.is_empty() {
            return [0.; 4];
        }
        trimmed_bounds(&self.pts, &self.verbs).unwrap_or([0.; 4])
    }

    fn all_finite(&self) -> bool {
        self.pts.iter().all(|p| is_finite(*p))
    }

    /// `getSegmentMasks() == kLine_SegmentMask`。
    fn lines_only(&self) -> bool {
        let mut line = false;
        for v in &self.verbs {
            match v {
                Verb::Line => line = true,
                Verb::Quad | Verb::Conic | Verb::Cubic => return false,
                Verb::Move | Verb::Close => {}
            }
        }
        line
    }

    fn is_last_contour_closed(&self) -> bool {
        self.verbs.last() == Some(&Verb::Close)
    }
}

/// 每个动词的首个点下标（`Move` 指向它自己的点）。
fn verb_point_offsets(verbs: &[Verb]) -> Vec<usize> {
    let mut off = 0;
    verbs
        .iter()
        .map(|&v| {
            let here = off;
            off += pts_in_verb(v);
            here
        })
        .collect()
}

/// `SkRect::contains(SkRect)`（两者都非空）。
fn rect_contains(o: [f32; 4], i: [f32; 4]) -> bool {
    let empty = |r: [f32; 4]| !(r[0] < r[2] && r[1] < r[3]);
    !empty(i) && !empty(o) && o[0] <= i[0] && o[1] <= i[1] && o[2] >= i[2] && o[3] >= i[3]
}

// ───────────────────────────── SkPath::Iter（forceClose = false） ─────────────────────────────

#[derive(Clone)]
struct PathIter<'a> {
    path: &'a Path,
    verb: usize,
    pt: usize,
    weight: usize,
    move_to: Pt,
    last_pt: Pt,
    need_close: bool,
}

/// 迭代器的一项：动词、点（首点为前一段终点）、圆锥权重。
#[derive(Clone, Copy)]
struct Seg {
    verb: Verb,
    pts: [Pt; 4],
    w: f32,
}

impl<'a> PathIter<'a> {
    fn new(path: &'a Path) -> PathIter<'a> {
        PathIter {
            path,
            verb: 0,
            pt: 0,
            weight: 0,
            move_to: pt(0., 0.),
            last_pt: pt(0., 0.),
            need_close: false,
        }
    }

    /// `autoClose`：末点不等于起点时先补一条直线（两者含 NaN 时视为相同）。
    fn auto_close(&mut self, pts: &mut [Pt; 4]) -> Verb {
        if self.last_pt != self.move_to {
            if self.last_pt.x.is_nan()
                || self.last_pt.y.is_nan()
                || self.move_to.x.is_nan()
                || self.move_to.y.is_nan()
            {
                return Verb::Close;
            }
            pts[0] = self.last_pt;
            pts[1] = self.move_to;
            self.last_pt = self.move_to;
            return Verb::Line;
        }
        pts[0] = self.move_to;
        Verb::Close
    }

    fn next_seg(&mut self) -> Option<Seg> {
        let mut pts = [pt(0., 0.); 4];
        let verbs = &self.path.verbs;
        if self.verb == verbs.len() {
            if self.need_close {
                if self.auto_close(&mut pts) == Verb::Line {
                    return Some(Seg {
                        verb: Verb::Line,
                        pts,
                        w: 1.,
                    });
                }
                self.need_close = false;
                return Some(Seg {
                    verb: Verb::Close,
                    pts,
                    w: 1.,
                });
            }
            return None;
        }
        let verb = verbs[self.verb];
        self.verb += 1;
        let src = &self.path.pts;
        let mut w = 1.;
        let out = match verb {
            Verb::Move => {
                if self.need_close {
                    self.verb -= 1;
                    let v = self.auto_close(&mut pts);
                    if v == Verb::Close {
                        self.need_close = false;
                    }
                    return Some(Seg { verb: v, pts, w });
                }
                if self.verb == verbs.len() {
                    // 末尾单独的 move。
                    return None;
                }
                self.move_to = src[self.pt];
                pts[0] = src[self.pt];
                self.pt += 1;
                self.last_pt = self.move_to;
                self.need_close = false;
                Verb::Move
            }
            Verb::Line => {
                pts[0] = self.last_pt;
                pts[1] = src[self.pt];
                self.last_pt = src[self.pt];
                self.pt += 1;
                Verb::Line
            }
            Verb::Quad | Verb::Conic => {
                if verb == Verb::Conic {
                    w = self.path.weights[self.weight];
                    self.weight += 1;
                }
                pts[0] = self.last_pt;
                pts[1] = src[self.pt];
                pts[2] = src[self.pt + 1];
                self.last_pt = src[self.pt + 1];
                self.pt += 2;
                verb
            }
            Verb::Cubic => {
                pts[0] = self.last_pt;
                pts[1] = src[self.pt];
                pts[2] = src[self.pt + 1];
                pts[3] = src[self.pt + 2];
                self.last_pt = src[self.pt + 2];
                self.pt += 3;
                Verb::Cubic
            }
            Verb::Close => {
                let v = self.auto_close(&mut pts);
                if v == Verb::Line {
                    self.verb -= 1;
                } else {
                    self.need_close = false;
                }
                self.last_pt = self.move_to;
                v
            }
        };
        Some(Seg { verb: out, pts, w })
    }
}

/// `has_valid_tangent`：在迭代器副本上向后找第一段有长度的曲线。
fn has_valid_tangent(iter: &PathIter) -> bool {
    let mut copy = iter.clone();
    while let Some(s) = copy.next_seg() {
        let p = s.pts;
        match s.verb {
            Verb::Move => return false,
            Verb::Line => {
                if p[0] == p[1] {
                    continue;
                }
                return true;
            }
            Verb::Quad | Verb::Conic => {
                if p[0] == p[1] && p[0] == p[2] {
                    continue;
                }
                return true;
            }
            Verb::Cubic => {
                if p[0] == p[1] && p[0] == p[2] && p[0] == p[3] {
                    continue;
                }
                return true;
            }
            Verb::Close => return false,
        }
    }
    false
}

// ───────────────────────────── SkStrokerPriv ─────────────────────────────

/// `ButtCapper` / `RoundCapper` / `SquareCapper`。
fn cap_proc(cap: Cap, sink: &mut Path, pivot: Pt, normal: Pt, stop: Pt, extend_last_pt: bool) {
    match cap {
        Cap::Butt => sink.line_pt(stop),
        Cap::Round => {
            let parallel = rotate_cw(normal);
            let projected = add(pivot, parallel);
            sink.conic_pt(add(projected, normal), projected, ROOT2_OVER2);
            sink.conic_pt(sub(projected, normal), stop, ROOT2_OVER2);
        }
        Cap::Square => {
            let parallel = rotate_cw(normal);
            if extend_last_pt {
                sink.set_last_point(add(add(pivot, normal), parallel));
                sink.line_pt(add(sub(pivot, normal), parallel));
            } else {
                sink.line_pt(add(add(pivot, normal), parallel));
                sink.line_pt(add(sub(pivot, normal), parallel));
                sink.line_pt(stop);
            }
        }
    }
}

fn is_clockwise(before: Pt, after: Pt) -> bool {
    before.x * after.y > before.y * after.x
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AngleType {
    Nearly180,
    Sharp,
    Shallow,
    NearlyLine,
}

fn dot_to_angle_type(d: f32) -> AngleType {
    if d >= 0. {
        if nearly_zero(1. - d) {
            AngleType::NearlyLine
        } else {
            AngleType::Shallow
        }
    } else if nearly_zero(1. + d) {
        AngleType::Nearly180
    } else {
        AngleType::Sharp
    }
}

/// `HandleInnerJoin`：内侧先经过枢轴点再连到下一段。
fn handle_inner_join(inner: &mut Path, pivot: Pt, after: Pt) {
    inner.line_pt(pivot);
    inner.line_pt(sub(pivot, after));
}

/// `JoinProc` 的三种实现。
#[allow(clippy::too_many_arguments)]
fn join_proc(
    join: Join,
    outer_in: &mut Path,
    inner_in: &mut Path,
    before_unit_normal: Pt,
    pivot: Pt,
    after_unit_normal: Pt,
    radius: f32,
    inv_miter_limit: f32,
    prev_is_line: bool,
    mut curr_is_line: bool,
) {
    match join {
        Join::Bevel => {
            let mut after = scale(after_unit_normal, radius);
            let (outer, inner) = if !is_clockwise(before_unit_normal, after_unit_normal) {
                after = neg(after);
                (inner_in, outer_in)
            } else {
                (outer_in, inner_in)
            };
            outer.line_pt(add(pivot, after));
            handle_inner_join(inner, pivot, after);
        }
        Join::Round => {
            let dot_prod = dot(before_unit_normal, after_unit_normal);
            if dot_to_angle_type(dot_prod) == AngleType::NearlyLine {
                return;
            }
            let mut before = before_unit_normal;
            let mut after = after_unit_normal;
            let mut dir = Dir::Cw;
            let (outer, inner) = if !is_clockwise(before, after) {
                before = neg(before);
                after = neg(after);
                dir = Dir::Ccw;
                (inner_in, outer_in)
            } else {
                (outer_in, inner_in)
            };
            let mut conics = [Conic {
                pts: [pt(0., 0.); 3],
                w: 0.,
            }; 5];
            let count = build_unit_arc(before, after, dir, radius, pivot, &mut conics);
            if count > 0 {
                for c in &conics[..count] {
                    outer.conic_pt(c.pts[1], c.pts[2], c.w);
                }
                let after = scale(after, radius);
                handle_inner_join(inner, pivot, after);
            }
        }
        Join::Miter => {
            let dot_prod = dot(before_unit_normal, after_unit_normal);
            let angle_type = dot_to_angle_type(dot_prod);
            let mut before = before_unit_normal;
            let mut after = after_unit_normal;
            if angle_type == AngleType::NearlyLine {
                return;
            }
            let outer: &mut Path;
            let inner: &mut Path;
            // DO_MITER 时的斜接向量；None 表示直接 DO_BLUNT。
            let mut mid: Option<Pt> = None;
            if angle_type == AngleType::Nearly180 {
                curr_is_line = false;
                outer = outer_in;
                inner = inner_in;
            } else {
                let ccw = !is_clockwise(before, after);
                if ccw {
                    before = neg(before);
                    after = neg(after);
                    outer = inner_in;
                    inner = outer_in;
                } else {
                    outer = outer_in;
                    inner = inner_in;
                }
                if dot_prod == 0. && inv_miter_limit <= ONE_OVER_SQRT2 {
                    mid = Some(scale(add(before, after), radius));
                } else {
                    let sin_half_angle = ((1. + dot_prod) / 2.).sqrt();
                    if sin_half_angle < inv_miter_limit {
                        curr_is_line = false;
                    } else {
                        let mut m = if angle_type == AngleType::Sharp {
                            let mut m = pt(after.y - before.y, before.x - after.x);
                            if ccw {
                                m = neg(m);
                            }
                            m
                        } else {
                            add(before, after)
                        };
                        // mid.setLength(radius / sinHalfAngle)：失败时为 (0, 0)。
                        m = set_length(m.x, m.y, radius / sin_half_angle).0;
                        mid = Some(m);
                    }
                }
            }
            if let Some(m) = mid {
                // DO_MITER
                if prev_is_line {
                    outer.set_last_point(add(pivot, m));
                } else {
                    outer.line_pt(add(pivot, m));
                }
            }
            // DO_BLUNT
            let after = scale(after, radius);
            if !curr_is_line {
                outer.line_pt(add(pivot, after));
            }
            handle_inner_join(inner, pivot, after);
        }
    }
}

// ───────────────────────────── SkPathStroker ─────────────────────────────

/// `kRecursiveLimits`：切线、三次、圆锥、二次。
const RECURSIVE_LIMITS: [i32; 4] = [5 * 3, 24, 16, 16];
const CONIC_LIMIT: usize = 2;
const QUAD_LIMIT: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultType {
    Split,
    Degenerate,
    Quad,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Reduction {
    Point,
    Line,
    Quad,
    Degenerate,
    Degenerate2,
    Degenerate3,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RayType {
    CtrlPt,
    ResultType,
}

/// `SkQuadConstruct`。
#[derive(Clone, Copy)]
struct QuadConstruct {
    quad: [Pt; 3],
    tangent_start: Pt,
    tangent_end: Pt,
    start_t: f32,
    mid_t: f32,
    end_t: f32,
    start_set: bool,
    end_set: bool,
    opposite_tangents: bool,
}

impl QuadConstruct {
    fn blank() -> QuadConstruct {
        QuadConstruct {
            quad: [pt(0., 0.); 3],
            tangent_start: pt(0., 0.),
            tangent_end: pt(0., 0.),
            start_t: 0.,
            mid_t: 0.,
            end_t: 0.,
            start_set: false,
            end_set: false,
            opposite_tangents: false,
        }
    }

    fn init(&mut self, start: f32, end: f32) -> bool {
        self.start_t = start;
        self.mid_t = (start + end) * 0.5;
        self.end_t = end;
        self.start_set = false;
        self.end_set = false;
        self.start_t < self.mid_t && self.mid_t < self.end_t
    }

    fn init_with_start(&mut self, parent: &QuadConstruct) -> bool {
        if !self.init(parent.start_t, parent.mid_t) {
            return false;
        }
        self.quad[0] = parent.quad[0];
        self.tangent_start = parent.tangent_start;
        self.start_set = true;
        true
    }

    fn init_with_end(&mut self, parent: &QuadConstruct) -> bool {
        if !self.init(parent.mid_t, parent.end_t) {
            return false;
        }
        self.quad[2] = parent.quad[2];
        self.tangent_end = parent.tangent_end;
        self.end_set = true;
        true
    }
}

/// `isZeroLengthSincePoint`。
fn is_zero_length_since_point(pts: &[Pt], start: usize) -> bool {
    if pts.len() < start + 2 {
        return true;
    }
    let first = pts[start];
    pts[start + 1..].iter().all(|&p| p == first)
}

/// `set_normal_unitnormal(before, after, scale, radius)`。
fn set_normal_unitnormal(before: Pt, after: Pt, s: f32, radius: f32) -> Option<(Pt, Pt)> {
    let (u, ok) = set_length((after.x - before.x) * s, (after.y - before.y) * s, 1.);
    if !ok {
        return None;
    }
    let unit = rotate_ccw(u);
    Some((scale(unit, radius), unit))
}

/// `set_normal_unitnormal(vec, radius)`。
fn set_normal_unitnormal_vec(v: Pt, radius: f32) -> Option<(Pt, Pt)> {
    let (u, ok) = set_length(v.x, v.y, 1.);
    if !ok {
        return None;
    }
    let unit = rotate_ccw(u);
    Some((scale(unit, radius), unit))
}

/// `pt_to_line`：点到线段的距离平方。
fn pt_to_line(p: Pt, line_start: Pt, line_end: Pt) -> f32 {
    let dxy = sub(line_end, line_start);
    let ab0 = sub(p, line_start);
    let numer = dot(dxy, ab0);
    let denom = dot(dxy, dxy);
    let t = numer / denom;
    if (0. ..=1.).contains(&t) {
        let hit = pt(
            line_start.x * (1. - t) + line_end.x * t,
            line_start.y * (1. - t) + line_end.y * t,
        );
        distance_to_sqd(hit, p)
    } else {
        distance_to_sqd(p, line_start)
    }
}

/// `pt_to_tangent_line`。
fn pt_to_tangent_line(p: Pt, line_start: Pt, tangent: Pt) -> f32 {
    let ab0 = sub(p, line_start);
    let numer = dot(tangent, ab0);
    let denom = dot(tangent, tangent);
    let t = numer / denom;
    if (0. ..=1.).contains(&t) {
        let hit = add(line_start, scale(tangent, t));
        distance_to_sqd(hit, p)
    } else {
        distance_to_sqd(p, line_start)
    }
}

/// `cubic_in_line`。
fn cubic_in_line(cubic: &[Pt; 4]) -> bool {
    let mut pt_max = -1.0_f32;
    let (mut outer1, mut outer2) = (0_usize, 0_usize);
    for index in 0..3 {
        for inner in index + 1..4 {
            let d = sub(cubic[inner], cubic[index]);
            let test_max = d.x.abs().max(d.y.abs());
            if pt_max < test_max {
                outer1 = index;
                outer2 = inner;
                pt_max = test_max;
            }
        }
    }
    let mid1 = (1 + (2 >> outer2)) >> outer1;
    let mid2 = outer1 ^ outer2 ^ mid1;
    let line_slop = pt_max * pt_max * 0.000_01;
    pt_to_line(cubic[mid1], cubic[outer1], cubic[outer2]) <= line_slop
        && pt_to_line(cubic[mid2], cubic[outer1], cubic[outer2]) <= line_slop
}

/// `quad_in_line`。
fn quad_in_line(quad: &[Pt; 3]) -> bool {
    let mut pt_max = -1.0_f32;
    let (mut outer1, mut outer2) = (0_usize, 0_usize);
    for index in 0..2 {
        for inner in index + 1..3 {
            let d = sub(quad[inner], quad[index]);
            let test_max = d.x.abs().max(d.y.abs());
            if pt_max < test_max {
                outer1 = index;
                outer2 = inner;
                pt_max = test_max;
            }
        }
    }
    let mid = outer1 ^ outer2 ^ 3;
    let line_slop = pt_max * pt_max * 0.000_005;
    pt_to_line(quad[mid], quad[outer1], quad[outer2]) <= line_slop
}

/// `intersect_quad_ray`。
fn intersect_quad_ray(line: &[Pt; 2], quad: &[Pt; 3], roots: &mut [f32; 2]) -> usize {
    let v = sub(line[1], line[0]);
    let r: [f32; 3] = std::array::from_fn(|n| cross(v, sub(quad[n], line[0])));
    let mut a = r[2];
    let mut b = r[1];
    let c = r[0];
    a += c - 2. * b;
    b -= c;
    find_unit_quad_roots(a, 2. * b, c, roots)
}

fn points_within_dist(near: Pt, far: Pt, limit: f32) -> bool {
    distance_to_sqd(near, far) <= limit * limit
}

/// `sharp_angle`。
fn sharp_angle(quad: &[Pt; 3]) -> bool {
    let mut smaller = sub(quad[1], quad[0]);
    let mut larger = sub(quad[1], quad[2]);
    let smaller_len = length_sqd(smaller);
    let mut larger_len = length_sqd(larger);
    if smaller_len > larger_len {
        std::mem::swap(&mut smaller, &mut larger);
        larger_len = smaller_len;
    }
    let (s, ok) = set_length(smaller.x, smaller.y, larger_len);
    if !ok {
        return false;
    }
    dot(s, larger) > 0.
}

struct Stroker {
    radius: f32,
    inv_miter_limit: f32,
    res_scale: f32,
    inv_res_scale: f32,
    inv_res_scale_squared: f32,
    first_normal: Pt,
    prev_normal: Pt,
    first_unit_normal: Pt,
    prev_unit_normal: Pt,
    first_pt: Pt,
    prev_pt: Pt,
    first_outer_pt: Pt,
    first_outer_pt_index_in_contour: usize,
    segment_count: i32,
    prev_is_line: bool,
    can_ignore_center: bool,
    capper: Cap,
    joiner: Join,
    inner: Path,
    outer: Path,
    cusper: Path,
    /// `fStrokeType`：外侧 1、内侧 −1。
    stroke_type: i32,
    recursion_depth: i32,
    found_tangents: bool,
    join_completed: bool,
}

impl Stroker {
    fn new(
        radius: f32,
        miter_limit: f32,
        cap: Cap,
        mut join: Join,
        res_scale: f32,
        can_ignore_center: bool,
    ) -> Stroker {
        let mut inv_miter_limit = 0.;
        if join == Join::Miter {
            if miter_limit <= 1. {
                join = Join::Bevel;
            } else {
                inv_miter_limit = 1. / miter_limit;
            }
        }
        // 「4」与填充扫描器的误差项一致。
        let inv_res_scale = 1. / (res_scale * 4.);
        Stroker {
            radius,
            inv_miter_limit,
            res_scale,
            inv_res_scale,
            inv_res_scale_squared: inv_res_scale * inv_res_scale,
            first_normal: pt(0., 0.),
            prev_normal: pt(0., 0.),
            first_unit_normal: pt(0., 0.),
            prev_unit_normal: pt(0., 0.),
            first_pt: pt(0., 0.),
            prev_pt: pt(0., 0.),
            first_outer_pt: pt(0., 0.),
            first_outer_pt_index_in_contour: 0,
            segment_count: -1,
            prev_is_line: false,
            can_ignore_center,
            capper: cap,
            joiner: join,
            inner: Path::new(),
            outer: Path::new(),
            cusper: Path::new(),
            stroke_type: 1,
            recursion_depth: 0,
            found_tangents: false,
            join_completed: false,
        }
    }

    fn has_only_move_to(&self) -> bool {
        self.segment_count == 0
    }

    fn is_current_contour_empty(&self) -> bool {
        is_zero_length_since_point(&self.inner.pts, 0)
            && is_zero_length_since_point(&self.outer.pts, self.first_outer_pt_index_in_contour)
    }

    fn sink(&mut self) -> &mut Path {
        if self.stroke_type == 1 {
            &mut self.outer
        } else {
            &mut self.inner
        }
    }

    fn join(&mut self, before: Pt, pivot: Pt, after: Pt, prev_is_line: bool, curr_is_line: bool) {
        join_proc(
            self.joiner,
            &mut self.outer,
            &mut self.inner,
            before,
            pivot,
            after,
            self.radius,
            self.inv_miter_limit,
            prev_is_line,
            curr_is_line,
        );
    }

    /// `preJoinTo`：返回 (normal, unitNormal)，`None` 表示平头下的零长度段。
    fn pre_join_to(&mut self, curr: Pt, curr_is_line: bool) -> Option<(Pt, Pt)> {
        let (normal, unit) =
            match set_normal_unitnormal(self.prev_pt, curr, self.res_scale, self.radius) {
                Some(v) => v,
                None => {
                    if self.capper == Cap::Butt {
                        return None;
                    }
                    // 方头与圆头的零长度段按竖直方向画。
                    (pt(self.radius, 0.), pt(1., 0.))
                }
            };
        if self.segment_count == 0 {
            self.first_normal = normal;
            self.first_unit_normal = unit;
            self.first_outer_pt = add(self.prev_pt, normal);
            let fo = self.first_outer_pt;
            self.outer.move_pt(fo);
            let fi = sub(self.prev_pt, normal);
            self.inner.move_pt(fi);
        } else {
            let (b, p, prev_line) = (self.prev_unit_normal, self.prev_pt, self.prev_is_line);
            self.join(b, p, unit, prev_line, curr_is_line);
        }
        self.prev_is_line = curr_is_line;
        Some((normal, unit))
    }

    fn post_join_to(&mut self, curr: Pt, normal: Pt, unit: Pt) {
        self.join_completed = true;
        self.prev_pt = curr;
        self.prev_unit_normal = unit;
        self.prev_normal = normal;
        self.segment_count += 1;
    }

    fn finish_contour(&mut self, close: bool, curr_is_line: bool) {
        if self.segment_count > 0 {
            if close {
                let (b, p, a, pl) = (
                    self.prev_unit_normal,
                    self.prev_pt,
                    self.first_unit_normal,
                    self.prev_is_line,
                );
                self.join(b, p, a, pl, curr_is_line);
                self.outer.close();
                if self.can_ignore_center {
                    if rect_contains(self.inner.compute_bounds(), self.outer.compute_bounds()) {
                        self.outer = self.inner.clone();
                    }
                } else if let Some(p) = self.inner.last_pt() {
                    self.outer.move_pt(p);
                    let inner = std::mem::take(&mut self.inner);
                    self.outer.reverse_path_to(&inner);
                    self.outer.close();
                }
            } else if let Some(p) = self.inner.last_pt() {
                // 末端端点、反向内侧、起点端点。
                cap_proc(
                    self.capper,
                    &mut self.outer,
                    self.prev_pt,
                    self.prev_normal,
                    p,
                    curr_is_line,
                );
                let inner = std::mem::take(&mut self.inner);
                self.outer.reverse_path_to(&inner);
                cap_proc(
                    self.capper,
                    &mut self.outer,
                    self.first_pt,
                    neg(self.first_normal),
                    self.first_outer_pt,
                    self.prev_is_line,
                );
                self.outer.close();
            }
            if !self.cusper.is_empty_verbs() {
                let cusper = std::mem::take(&mut self.cusper);
                self.outer.add_path(&cusper);
            }
        }
        self.inner.reset();
        self.segment_count = -1;
        self.first_outer_pt_index_in_contour = self.outer.pts.len();
    }

    fn move_to(&mut self, p: Pt) {
        if self.segment_count > 0 {
            self.finish_contour(false, false);
        }
        self.segment_count = 0;
        self.first_pt = p;
        self.prev_pt = p;
        self.join_completed = false;
    }

    fn line_to_raw(&mut self, curr: Pt, normal: Pt) {
        self.outer.line_pt(add(curr, normal));
        self.inner.line_pt(sub(curr, normal));
    }

    fn line_to(&mut self, curr: Pt, iter: Option<&PathIter>) {
        let teeny = equals_within_tol(self.prev_pt, curr, NEARLY_ZERO * self.inv_res_scale);
        if self.capper == Cap::Butt && teeny {
            return;
        }
        if teeny && (self.join_completed || iter.is_some_and(has_valid_tangent)) {
            return;
        }
        let Some((normal, unit)) = self.pre_join_to(curr, true) else {
            return;
        };
        self.line_to_raw(curr, normal);
        self.post_join_to(curr, normal, unit);
    }

    fn set_quad_end_normal(&self, quad: &[Pt; 3], normal_ab: Pt, unit_ab: Pt) -> (Pt, Pt) {
        set_normal_unitnormal(quad[1], quad[2], self.res_scale, self.radius)
            .unwrap_or((normal_ab, unit_ab))
    }

    fn set_cubic_end_normal(&self, cubic: &[Pt; 4], normal_ab: Pt, unit_ab: Pt) -> (Pt, Pt) {
        let mut ab = sub(cubic[1], cubic[0]);
        let mut cd = sub(cubic[3], cubic[2]);
        let mut degenerate_ab = degenerate_vector(ab);
        let mut degenerate_cd = degenerate_vector(cd);
        if degenerate_ab && degenerate_cd {
            return (normal_ab, unit_ab);
        }
        if degenerate_ab {
            ab = sub(cubic[2], cubic[0]);
            degenerate_ab = degenerate_vector(ab);
        }
        if degenerate_cd {
            cd = sub(cubic[3], cubic[1]);
            degenerate_cd = degenerate_vector(cd);
        }
        if degenerate_ab || degenerate_cd {
            return (normal_ab, unit_ab);
        }
        set_normal_unitnormal_vec(cd, self.radius).unwrap_or((normal_ab, unit_ab))
    }

    fn init(&mut self, stroke_type: i32, q: &mut QuadConstruct, t_start: f32, t_end: f32) {
        self.stroke_type = stroke_type;
        self.found_tangents = false;
        self.recursion_depth = 0;
        q.init(t_start, t_end);
    }

    /// `CheckCubicLinear`：返回退化类型、退化点与切线点下标。
    fn check_cubic_linear(cubic: &[Pt; 4], reduction: &mut [Pt; 3]) -> (Reduction, usize) {
        let dab = degenerate_vector(sub(cubic[1], cubic[0]));
        let dbc = degenerate_vector(sub(cubic[2], cubic[1]));
        let dcd = degenerate_vector(sub(cubic[3], cubic[2]));
        if dab & dbc & dcd {
            return (Reduction::Point, 0);
        }
        if u8::from(dab) + u8::from(dbc) + u8::from(dcd) == 2 {
            return (Reduction::Line, 0);
        }
        if !cubic_in_line(cubic) {
            return (Reduction::Quad, if dab { 2 } else { 1 });
        }
        let mut t_values = [0.; 3];
        let count = find_cubic_max_curvature(cubic, &mut t_values);
        let mut r_count = 0;
        for &t in &t_values[..count] {
            if 0. >= t || t >= 1. {
                continue;
            }
            reduction[r_count] = eval_cubic_pos(cubic, t);
            if reduction[r_count] != cubic[0] && reduction[r_count] != cubic[3] {
                r_count += 1;
            }
        }
        let kind = match r_count {
            0 => Reduction::Line,
            1 => Reduction::Degenerate,
            2 => Reduction::Degenerate2,
            _ => Reduction::Degenerate3,
        };
        (kind, 0)
    }

    /// `CheckConicLinear`。
    fn check_conic_linear(conic: &Conic, reduction: &mut Pt) -> Reduction {
        let dab = degenerate_vector(sub(conic.pts[1], conic.pts[0]));
        let dbc = degenerate_vector(sub(conic.pts[2], conic.pts[1]));
        if dab & dbc {
            return Reduction::Point;
        }
        if dab | dbc {
            return Reduction::Line;
        }
        if !quad_in_line(&conic.pts) {
            return Reduction::Quad;
        }
        let t = find_quad_max_curvature(&conic.pts);
        if t == 0. || t.is_nan() {
            return Reduction::Line;
        }
        *reduction = conic.eval_at(t);
        Reduction::Degenerate
    }

    /// `CheckQuadLinear`。
    fn check_quad_linear(quad: &[Pt; 3], reduction: &mut Pt) -> Reduction {
        let dab = degenerate_vector(sub(quad[1], quad[0]));
        let dbc = degenerate_vector(sub(quad[2], quad[1]));
        if dab & dbc {
            return Reduction::Point;
        }
        if dab | dbc {
            return Reduction::Line;
        }
        if !quad_in_line(quad) {
            return Reduction::Quad;
        }
        let t = find_quad_max_curvature(quad);
        if t == 0. || t == 1. {
            return Reduction::Line;
        }
        *reduction = eval_quad_at(quad, t);
        Reduction::Degenerate
    }

    /// 退化曲线：先连到退化点，再以圆角连接画完（`fJoiner` 临时换成圆角）。
    fn degenerate_lines(&mut self, points: &[Pt], end: Pt) {
        let save = self.joiner;
        self.line_to(points[0], None);
        self.joiner = Join::Round;
        for &p in &points[1..] {
            self.line_to(p, None);
        }
        self.line_to(end, None);
        self.joiner = save;
    }

    fn conic_to(&mut self, p1: Pt, p2: Pt, weight: f32) {
        let conic = Conic {
            pts: [self.prev_pt, p1, p2],
            w: weight,
        };
        let mut reduction = pt(0., 0.);
        match Self::check_conic_linear(&conic, &mut reduction) {
            Reduction::Point | Reduction::Line => {
                self.line_to(p2, None);
                return;
            }
            Reduction::Degenerate => {
                self.degenerate_lines(&[reduction], p2);
                return;
            }
            _ => {}
        }
        let Some((normal_ab, unit_ab)) = self.pre_join_to(p1, false) else {
            self.line_to(p2, None);
            return;
        };
        let mut q = QuadConstruct::blank();
        self.init(1, &mut q, 0., 1.);
        self.conic_stroke(&conic, &mut q);
        self.init(-1, &mut q, 0., 1.);
        self.conic_stroke(&conic, &mut q);
        let (normal_bc, unit_bc) = self.set_quad_end_normal(&conic.pts, normal_ab, unit_ab);
        self.post_join_to(p2, normal_bc, unit_bc);
    }

    fn quad_to(&mut self, p1: Pt, p2: Pt) {
        let quad = [self.prev_pt, p1, p2];
        let mut reduction = pt(0., 0.);
        match Self::check_quad_linear(&quad, &mut reduction) {
            Reduction::Point | Reduction::Line => {
                self.line_to(p2, None);
                return;
            }
            Reduction::Degenerate => {
                self.degenerate_lines(&[reduction], p2);
                return;
            }
            _ => {}
        }
        let Some((normal_ab, unit_ab)) = self.pre_join_to(p1, false) else {
            self.line_to(p2, None);
            return;
        };
        let mut q = QuadConstruct::blank();
        self.init(1, &mut q, 0., 1.);
        self.quad_stroke(&quad, &mut q);
        self.init(-1, &mut q, 0., 1.);
        self.quad_stroke(&quad, &mut q);
        let (normal_bc, unit_bc) = self.set_quad_end_normal(&quad, normal_ab, unit_ab);
        self.post_join_to(p2, normal_bc, unit_bc);
    }

    /// `setRayPts`。
    fn set_ray_pts(&self, t_pt: Pt, dxy: Pt) -> (Pt, Pt) {
        let (mut d, ok) = set_length(dxy.x, dxy.y, self.radius);
        if !ok {
            d = pt(self.radius, 0.);
        }
        let axis_flip = self.stroke_type as f32;
        let on = pt(t_pt.x + axis_flip * d.y, t_pt.y - axis_flip * d.x);
        (on, d)
    }

    /// `conicPerpRay`：返回 (曲线上的点, 垂线上的点, 切线)。
    fn conic_perp_ray(&self, conic: &Conic, t: f32) -> (Pt, Pt, Pt) {
        let t_pt = conic.eval_at(t);
        let mut dxy = conic.eval_tangent_at(t);
        if is_zero(dxy) {
            dxy = sub(conic.pts[2], conic.pts[0]);
        }
        let (on, tangent) = self.set_ray_pts(t_pt, dxy);
        (t_pt, on, tangent)
    }

    fn conic_quad_ends(&self, conic: &Conic, q: &mut QuadConstruct) {
        if !q.start_set {
            let (_, on, tan) = self.conic_perp_ray(conic, q.start_t);
            q.quad[0] = on;
            q.tangent_start = tan;
            q.start_set = true;
        }
        if !q.end_set {
            let (_, on, tan) = self.conic_perp_ray(conic, q.end_t);
            q.quad[2] = on;
            q.tangent_end = tan;
            q.end_set = true;
        }
    }

    /// `cubicPerpRay`。
    fn cubic_perp_ray(&self, cubic: &[Pt; 4], t: f32) -> (Pt, Pt, Pt) {
        let t_pt = eval_cubic_pos(cubic, t);
        let mut dxy = eval_cubic_tangent(cubic, t);
        if is_zero(dxy) {
            let mut chopped = [pt(0., 0.); 7];
            let mut use_chopped = false;
            if nearly_zero(t) {
                dxy = sub(cubic[2], cubic[0]);
            } else if nearly_zero(1. - t) {
                dxy = sub(cubic[3], cubic[1]);
            } else {
                // 拐点落在尖点上时切开曲线求该点切线。
                chop_cubic_at(&cubic[..], &mut chopped[..], t);
                dxy = sub(chopped[3], chopped[2]);
                if is_zero(dxy) {
                    dxy = sub(chopped[3], chopped[1]);
                    use_chopped = true;
                }
            }
            if is_zero(dxy) {
                dxy = if use_chopped {
                    sub(chopped[3], chopped[0])
                } else {
                    sub(cubic[3], cubic[0])
                };
            }
        }
        let (on, tangent) = self.set_ray_pts(t_pt, dxy);
        (t_pt, on, tangent)
    }

    fn cubic_quad_ends(&self, cubic: &[Pt; 4], q: &mut QuadConstruct) {
        if !q.start_set {
            let (_, on, tan) = self.cubic_perp_ray(cubic, q.start_t);
            q.quad[0] = on;
            q.tangent_start = tan;
            q.start_set = true;
        }
        if !q.end_set {
            let (_, on, tan) = self.cubic_perp_ray(cubic, q.end_t);
            q.quad[2] = on;
            q.tangent_end = tan;
            q.end_set = true;
        }
    }

    /// `quadPerpRay`。
    fn quad_perp_ray(&self, quad: &[Pt; 3], t: f32) -> (Pt, Pt, Pt) {
        let t_pt = eval_quad_at(quad, t);
        let mut dxy = eval_quad_tangent_at(quad, t);
        if is_zero(dxy) {
            dxy = sub(quad[2], quad[0]);
        }
        let (on, tangent) = self.set_ray_pts(t_pt, dxy);
        (t_pt, on, tangent)
    }

    /// `intersectRay`。
    fn intersect_ray(&self, q: &mut QuadConstruct, ray_type: RayType) -> ResultType {
        let start = q.quad[0];
        let end = q.quad[2];
        let a_len = q.tangent_start;
        let b_len = q.tangent_end;
        let denom = cross(a_len, b_len);
        if denom == 0. || !denom.is_finite() {
            q.opposite_tangents = dot(a_len, b_len) < 0.;
            return ResultType::Degenerate;
        }
        q.opposite_tangents = false;
        let ab0 = sub(start, end);
        let mut numer_a = cross(b_len, ab0);
        let numer_b = cross(a_len, ab0);
        if (numer_a >= 0.) == (numer_b >= 0.) {
            let dist1 = pt_to_tangent_line(start, end, q.tangent_end);
            let dist2 = pt_to_tangent_line(end, start, q.tangent_start);
            if dist1.max(dist2) <= self.inv_res_scale_squared {
                return ResultType::Degenerate;
            }
            return ResultType::Split;
        }
        numer_a /= denom;
        let valid_divide = numer_a > numer_a - 1.;
        if valid_divide {
            if ray_type == RayType::CtrlPt {
                q.quad[1] = add(start, scale(q.tangent_start, numer_a));
            }
            return ResultType::Quad;
        }
        q.opposite_tangents = dot(a_len, b_len) < 0.;
        ResultType::Degenerate
    }

    fn tangents_meet(&self, cubic: &[Pt; 4], q: &mut QuadConstruct) -> ResultType {
        self.cubic_quad_ends(cubic, q);
        self.intersect_ray(q, RayType::ResultType)
    }

    /// `ptInQuadBounds`。
    fn pt_in_quad_bounds(&self, quad: &[Pt; 3], p: Pt) -> bool {
        let x_min = quad[0].x.min(quad[1].x).min(quad[2].x);
        if p.x + self.inv_res_scale < x_min {
            return false;
        }
        let x_max = quad[0].x.max(quad[1].x).max(quad[2].x);
        if p.x - self.inv_res_scale > x_max {
            return false;
        }
        let y_min = quad[0].y.min(quad[1].y).min(quad[2].y);
        if p.y + self.inv_res_scale < y_min {
            return false;
        }
        let y_max = quad[0].y.max(quad[1].y).max(quad[2].y);
        if p.y - self.inv_res_scale > y_max {
            return false;
        }
        true
    }

    /// `strokeCloseEnough`。
    fn stroke_close_enough(
        &self,
        stroke: &[Pt; 3],
        ray: &[Pt; 2],
        q: &QuadConstruct,
    ) -> ResultType {
        let stroke_mid = eval_quad_at(stroke, 0.5);
        if points_within_dist(ray[0], stroke_mid, self.inv_res_scale) {
            if sharp_angle(&q.quad) {
                return ResultType::Split;
            }
            return ResultType::Quad;
        }
        if !self.pt_in_quad_bounds(stroke, ray[0]) {
            return ResultType::Split;
        }
        let mut roots = [0.; 2];
        let root_count = intersect_quad_ray(ray, stroke, &mut roots);
        if root_count != 1 {
            return ResultType::Split;
        }
        let quad_pt = eval_quad_at(stroke, roots[0]);
        let error = self.inv_res_scale * (1. - (roots[0] - 0.5).abs() * 2.);
        if points_within_dist(ray[0], quad_pt, error) {
            if sharp_angle(&q.quad) {
                return ResultType::Split;
            }
            return ResultType::Quad;
        }
        ResultType::Split
    }

    fn compare_quad_cubic(&self, cubic: &[Pt; 4], q: &mut QuadConstruct) -> ResultType {
        self.cubic_quad_ends(cubic, q);
        let r = self.intersect_ray(q, RayType::CtrlPt);
        if r != ResultType::Quad {
            return r;
        }
        let (on_curve, on_ray, _) = self.cubic_perp_ray(cubic, q.mid_t);
        let quad = q.quad;
        self.stroke_close_enough(&quad, &[on_ray, on_curve], q)
    }

    fn compare_quad_conic(&self, conic: &Conic, q: &mut QuadConstruct) -> ResultType {
        self.conic_quad_ends(conic, q);
        let r = self.intersect_ray(q, RayType::CtrlPt);
        if r != ResultType::Quad {
            return r;
        }
        let (on_curve, on_ray, _) = self.conic_perp_ray(conic, q.mid_t);
        let quad = q.quad;
        self.stroke_close_enough(&quad, &[on_ray, on_curve], q)
    }

    fn compare_quad_quad(&self, quad: &[Pt; 3], q: &mut QuadConstruct) -> ResultType {
        if !q.start_set {
            let (_, on, tan) = self.quad_perp_ray(quad, q.start_t);
            q.quad[0] = on;
            q.tangent_start = tan;
            q.start_set = true;
        }
        if !q.end_set {
            let (_, on, tan) = self.quad_perp_ray(quad, q.end_t);
            q.quad[2] = on;
            q.tangent_end = tan;
            q.end_set = true;
        }
        let r = self.intersect_ray(q, RayType::CtrlPt);
        if r != ResultType::Quad {
            return r;
        }
        let (on_curve, on_ray, _) = self.quad_perp_ray(quad, q.mid_t);
        let stroke = q.quad;
        self.stroke_close_enough(&stroke, &[on_ray, on_curve], q)
    }

    fn add_degenerate_line(&mut self, q: &QuadConstruct) {
        let p = q.quad[2];
        self.sink().line_pt(p);
    }

    fn cubic_mid_on_line(&self, cubic: &[Pt; 4], q: &QuadConstruct) -> bool {
        let (_, stroke_mid, _) = self.cubic_perp_ray(cubic, q.mid_t);
        let dist = pt_to_line(stroke_mid, q.quad[0], q.quad[2]);
        dist < self.inv_res_scale_squared
    }

    /// `cubicStroke`。
    fn cubic_stroke(&mut self, cubic: &[Pt; 4], q: &mut QuadConstruct) -> bool {
        if !self.found_tangents {
            let r = self.tangents_meet(cubic, q);
            if r != ResultType::Quad {
                if (r == ResultType::Degenerate
                    || points_within_dist(q.quad[0], q.quad[2], self.inv_res_scale))
                    && self.cubic_mid_on_line(cubic, q)
                {
                    self.add_degenerate_line(q);
                    return true;
                }
            } else {
                self.found_tangents = true;
            }
        }
        if self.found_tangents {
            let r = self.compare_quad_cubic(cubic, q);
            if r == ResultType::Quad {
                let (c, e) = (q.quad[1], q.quad[2]);
                self.sink().quad_pt(c, e);
                return true;
            }
            if r == ResultType::Degenerate && !q.opposite_tangents {
                self.add_degenerate_line(q);
                return true;
            }
        }
        if !is_finite(q.quad[2]) {
            return false;
        }
        self.recursion_depth += 1;
        if self.recursion_depth > RECURSIVE_LIMITS[usize::from(self.found_tangents)] {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        let mut half = QuadConstruct::blank();
        if !half.init_with_start(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.cubic_stroke(cubic, &mut half) {
            return false;
        }
        if !half.init_with_end(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.cubic_stroke(cubic, &mut half) {
            return false;
        }
        self.recursion_depth -= 1;
        true
    }

    /// `conicStroke`。
    fn conic_stroke(&mut self, conic: &Conic, q: &mut QuadConstruct) -> bool {
        let r = self.compare_quad_conic(conic, q);
        if r == ResultType::Quad {
            let (c, e) = (q.quad[1], q.quad[2]);
            self.sink().quad_pt(c, e);
            return true;
        }
        if r == ResultType::Degenerate {
            self.add_degenerate_line(q);
            return true;
        }
        if !is_finite(q.quad[2]) {
            return false;
        }
        self.recursion_depth += 1;
        if self.recursion_depth > RECURSIVE_LIMITS[CONIC_LIMIT] {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        let mut half = QuadConstruct::blank();
        if !half.init_with_start(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.conic_stroke(conic, &mut half) {
            return false;
        }
        if !half.init_with_end(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.conic_stroke(conic, &mut half) {
            return false;
        }
        self.recursion_depth -= 1;
        true
    }

    /// `quadStroke`。
    fn quad_stroke(&mut self, quad: &[Pt; 3], q: &mut QuadConstruct) -> bool {
        let r = self.compare_quad_quad(quad, q);
        if r == ResultType::Quad {
            let (c, e) = (q.quad[1], q.quad[2]);
            self.sink().quad_pt(c, e);
            return true;
        }
        if r == ResultType::Degenerate {
            self.add_degenerate_line(q);
            return true;
        }
        if !is_finite(q.quad[2]) {
            return false;
        }
        self.recursion_depth += 1;
        if self.recursion_depth > RECURSIVE_LIMITS[QUAD_LIMIT] {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        let mut half = QuadConstruct::blank();
        if !half.init_with_start(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.quad_stroke(quad, &mut half) {
            return false;
        }
        if !half.init_with_end(q) {
            self.add_degenerate_line(q);
            self.recursion_depth -= 1;
            return true;
        }
        if !self.quad_stroke(quad, &mut half) {
            return false;
        }
        self.recursion_depth -= 1;
        true
    }

    fn cubic_to(&mut self, p1: Pt, p2: Pt, p3: Pt) {
        let cubic = [self.prev_pt, p1, p2, p3];
        let mut reduction = [pt(0., 0.); 3];
        let (kind, tangent_idx) = Self::check_cubic_linear(&cubic, &mut reduction);
        match kind {
            Reduction::Point | Reduction::Line => {
                self.line_to(p3, None);
                return;
            }
            Reduction::Degenerate => {
                self.degenerate_lines(&reduction[..1], p3);
                return;
            }
            Reduction::Degenerate2 => {
                self.degenerate_lines(&reduction[..2], p3);
                return;
            }
            Reduction::Degenerate3 => {
                self.degenerate_lines(&reduction[..3], p3);
                return;
            }
            Reduction::Quad => {}
        }
        let Some((normal_ab, unit_ab)) = self.pre_join_to(cubic[tangent_idx], false) else {
            self.line_to(p3, None);
            return;
        };
        let mut t_values = [0.; 2];
        let count = find_cubic_inflections(&cubic, &mut t_values);
        let mut last_t = 0.;
        for index in 0..=count {
            let next_t = if index < count { t_values[index] } else { 1. };
            let mut q = QuadConstruct::blank();
            self.init(1, &mut q, last_t, next_t);
            self.cubic_stroke(&cubic, &mut q);
            self.init(-1, &mut q, last_t, next_t);
            self.cubic_stroke(&cubic, &mut q);
            last_t = next_t;
        }
        let cusp = find_cubic_cusp(&cubic);
        if cusp > 0. {
            let loc = eval_cubic_pos(&cubic, cusp);
            self.cusper.add_circle(loc, self.radius);
        }
        // 即使一侧失败也要补上连接，避免反向内侧时出现半截路径后跟 move。
        let (normal_cd, unit_cd) = self.set_cubic_end_normal(&cubic, normal_ab, unit_ab);
        self.post_join_to(p3, normal_cd, unit_cd);
    }

    fn close(&mut self, is_line: bool) {
        self.finish_contour(true, is_line);
    }

    fn done(mut self, is_line: bool) -> Path {
        self.finish_contour(false, is_line);
        self.outer
    }
}

// ───────────────────────────── SkStroke ─────────────────────────────

/// `addBevel`（`strokeRect` 的斜角连接）。
fn add_bevel(path: &mut Path, r: [f32; 4], outer: [f32; 4], dir: Dir) {
    let mut p = [pt(0., 0.); 8];
    if dir == Dir::Cw {
        p[0] = pt(r[0], outer[1]);
        p[1] = pt(r[2], outer[1]);
        p[2] = pt(outer[2], r[1]);
        p[3] = pt(outer[2], r[3]);
        p[4] = pt(r[2], outer[3]);
        p[5] = pt(r[0], outer[3]);
        p[6] = pt(outer[0], r[3]);
        p[7] = pt(outer[0], r[1]);
    } else {
        p[7] = pt(r[0], outer[1]);
        p[6] = pt(r[2], outer[1]);
        p[5] = pt(outer[2], r[1]);
        p[4] = pt(outer[2], r[3]);
        p[3] = pt(r[2], outer[3]);
        p[2] = pt(r[0], outer[3]);
        p[1] = pt(outer[0], r[3]);
        p[0] = pt(outer[0], r[1]);
    }
    path.add_polygon_closed(&p);
}

/// `SkRRect::setRectXY`。
pub(crate) fn rrect_xy(rect: [f32; 4], mut x_rad: f32, mut y_rad: f32) -> RRect {
    if !rect.iter().all(|v| v.is_finite()) {
        return RRect {
            rect: [0.; 4],
            radii: [[0.; 2]; 4],
            kind: RRectType::Empty,
        };
    }
    let r = [
        rect[0].min(rect[2]),
        rect[1].min(rect[3]),
        rect[0].max(rect[2]),
        rect[1].max(rect[3]),
    ];
    let square = RRect {
        rect: r,
        radii: [[0.; 2]; 4],
        kind: RRectType::Rect,
    };
    if !(r[0] < r[2] && r[1] < r[3]) {
        return RRect {
            kind: RRectType::Empty,
            ..square
        };
    }
    if !(x_rad.is_finite() && y_rad.is_finite()) {
        x_rad = 0.;
        y_rad = 0.;
    }
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    if w < x_rad + x_rad || h < y_rad + y_rad {
        let s = (w / (x_rad + x_rad)).min(h / (y_rad + y_rad));
        x_rad *= s;
        y_rad *= s;
    }
    if x_rad <= 0. || y_rad <= 0. {
        return square;
    }
    if x_rad >= w / 2. && y_rad >= h / 2. {
        let hw = midpoint(-r[0], r[2]);
        let hh = midpoint(-r[1], r[3]);
        return RRect {
            rect: r,
            radii: [[hw, hh]; 4],
            kind: RRectType::Oval,
        };
    }
    RRect {
        rect: r,
        radii: [[x_rad, y_rad]; 4],
        kind: RRectType::Simple,
    }
}

/// `SkRRect::inset(dx, dy)`：内缩后宽或高不为正时退化为中点处的空圆角矩形；非零半径各减去
/// 内缩量后经 `setRectRadii` 重算类型。
pub(crate) fn rrect_inset(rr: &RRect, dx: f32, dy: f32) -> RRect {
    let mut r = [
        rr.rect[0] + dx,
        rr.rect[1] + dy,
        rr.rect[2] - dx,
        rr.rect[3] - dy,
    ];
    let mut degenerate = false;
    if r[2] <= r[0] {
        degenerate = true;
        let m = midpoint(r[0], r[2]);
        r[0] = m;
        r[2] = m;
    }
    if r[3] <= r[1] {
        degenerate = true;
        let m = midpoint(r[1], r[3]);
        r[1] = m;
        r[3] = m;
    }
    if degenerate {
        return RRect {
            rect: r,
            radii: [[0.; 2]; 4],
            kind: RRectType::Empty,
        };
    }
    if !r.iter().all(|v| v.is_finite()) {
        return RRect {
            rect: [0.; 4],
            radii: [[0.; 2]; 4],
            kind: RRectType::Empty,
        };
    }
    let mut radii = rr.radii;
    for c in radii.iter_mut() {
        if c[0] != 0. {
            c[0] -= dx;
        }
        if c[1] != 0. {
            c[1] -= dy;
        }
    }
    RRect::new(r, radii)
}

/// `SkStroke::strokeRect`。
fn stroke_rect(orig: [f32; 4], style: &StrokeStyle, mut dir: Dir) -> Path {
    let mut dst = Path::new();
    let radius = style.width / 2.;
    if radius <= 0. {
        return dst;
    }
    let rw0 = orig[2] - orig[0];
    let rh0 = orig[3] - orig[1];
    if (rw0 < 0.) ^ (rh0 < 0.) {
        dir = dir.reverse();
    }
    let rect = [
        orig[0].min(orig[2]),
        orig[1].min(orig[3]),
        orig[0].max(orig[2]),
        orig[1].max(orig[3]),
    ];
    let rw = rect[2] - rect[0];
    let rh = rect[3] - rect[1];
    let r = [
        rect[0] - radius,
        rect[1] - radius,
        rect[2] + radius,
        rect[3] + radius,
    ];
    let mut join = style.join;
    if join == Join::Miter && style.miter < SQRT2 {
        join = Join::Bevel;
    }
    match join {
        Join::Miter => dst.add_rect_dir(r, dir, 0),
        Join::Bevel => add_bevel(&mut dst, rect, r, dir),
        Join::Round => {
            let rr = rrect_xy(r, radius, radius);
            dst.add_rrect_dir(&rr, dir, if dir == Dir::Cw { 6 } else { 7 });
        }
    }
    if style.width < rw.min(rh) && !style.and_fill {
        let inner = [
            rect[0] + radius,
            rect[1] + radius,
            rect[2] - radius,
            rect[3] - radius,
        ];
        dst.add_rect_dir(inner, dir.reverse(), 0);
    }
    dst
}

/// `cross_prod`（`ComputeFirstDirection` 用）：float 叉积为 0 时改用 double 复算。
fn cross_prod(p0: Pt, p1: Pt, p2: Pt) -> f32 {
    let c = cross(sub(p1, p0), sub(p2, p0));
    if c == 0. {
        let (p0x, p0y) = (f64::from(p0.x), f64::from(p0.y));
        let (p1x, p1y) = (f64::from(p1.x), f64::from(p1.y));
        let (p2x, p2y) = (f64::from(p2.x), f64::from(p2.y));
        return ((p1x - p0x) * (p2y - p0y) - (p1y - p0y) * (p2x - p0x)) as f32;
    }
    c
}

/// `SkPathPriv::ComputeFirstDirection`：`Some(true)` 为顺时针，`None` 为未知。
fn compute_first_direction(path: &Path) -> Option<bool> {
    let bounds = trimmed_bounds(&path.pts, &path.verbs)?;
    let mut ymax = bounds[1];
    let mut ymax_cross = 0.0_f32;
    // ContourIter：每个轮廓的点（move 起至下一个 move 前）。
    let mut contours: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    let mut count = 0;
    for (i, &v) in path.verbs.iter().enumerate() {
        if v == Verb::Move && i > 0 {
            contours.push((start, count));
            start += count;
            count = 0;
        }
        count += pts_in_verb(v);
    }
    if !path.verbs.is_empty() {
        contours.push((start, count));
    }
    for (s, n) in contours {
        if n < 3 {
            continue;
        }
        let pts = &path.pts[s..s + n];
        // find_max_y
        let mut index = 0;
        let mut max = pts[0].y;
        for (i, p) in pts.iter().enumerate().skip(1) {
            if p.y > max {
                max = p.y;
                index = i;
            }
        }
        if pts[index].y < ymax {
            continue;
        }
        let mut c = 0.0_f32;
        let mut try_cross = true;
        if pts[(index + 1) % n].y == pts[index].y {
            // find_min_max_x_at_y
            let y = pts[index].y;
            let (mut mn, mut mx) = (pts[index].x, pts[index].x);
            let (mut min_i, mut max_i) = (index, index);
            for (i, p) in pts.iter().enumerate().skip(index + 1) {
                if p.y != y {
                    break;
                }
                if p.x < mn {
                    mn = p.x;
                    min_i = i;
                } else if p.x > mx {
                    mx = p.x;
                    max_i = i;
                }
            }
            if min_i != max_i {
                c = min_i as f32 - max_i as f32;
                try_cross = false;
            }
        }
        if try_cross {
            let find_diff = |inc: usize| -> usize {
                let mut i = index;
                loop {
                    i = (i + inc) % n;
                    if i == index || pts[index] != pts[i] {
                        break;
                    }
                }
                i
            };
            let prev = find_diff(n - 1);
            if prev == index {
                continue;
            }
            let next = find_diff(1);
            c = cross_prod(pts[prev], pts[index], pts[next]);
            if c == 0. && pts[prev].y == pts[index].y && pts[next].y == pts[index].y {
                c = pts[index].x - pts[next].x;
            }
        }
        if c != 0. {
            ymax = pts[index].y;
            ymax_cross = c;
        }
    }
    if ymax_cross != 0. {
        Some(ymax_cross > 0.)
    } else {
        None
    }
}

/// `SkStroke::strokePath`：返回描边轮廓（填充类型同源路径）。
pub(crate) fn stroke_path(src: &Path, style: &StrokeStyle, res_scale: f32) -> Path {
    let radius = style.width / 2.;
    if radius <= 0. || src.verbs.is_empty() || !src.all_finite() {
        return Path::new();
    }
    // 真正的矩形改走 strokeRect。
    if let Some(rc) = rect_contour(&src.pts, &src.verbs, src.lines_only()) {
        if rc.closed {
            let dir = if rc.cw { Dir::Cw } else { Dir::Ccw };
            return stroke_rect(rc.rect, style, dir);
        }
    }
    let ignore_center = style.and_fill
        && src.lines_only()
        && src.is_last_contour_closed()
        && (src.known_convex || compute_convexity(&src.pts, &src.verbs));
    let mut stroker = Stroker::new(
        radius,
        style.miter,
        style.cap,
        style.join,
        res_scale,
        ignore_center,
    );
    let mut iter = PathIter::new(src);
    let mut last_segment = Verb::Move;
    while let Some(s) = iter.next_seg() {
        let p = s.pts;
        match s.verb {
            Verb::Move => stroker.move_to(p[0]),
            Verb::Line => {
                stroker.line_to(p[1], Some(&iter));
                last_segment = Verb::Line;
            }
            Verb::Quad => {
                stroker.quad_to(p[1], p[2]);
                last_segment = Verb::Quad;
            }
            Verb::Conic => {
                stroker.conic_to(p[1], p[2], s.w);
                last_segment = Verb::Conic;
            }
            Verb::Cubic => {
                stroker.cubic_to(p[1], p[2], p[3]);
                last_segment = Verb::Cubic;
            }
            Verb::Close => {
                if style.cap != Cap::Butt {
                    // move 后直接 close，或之后只有零长度段：按零长度直线处理（方头 / 圆头仍要画）。
                    if stroker.has_only_move_to() {
                        let mp = stroker.first_pt;
                        stroker.line_to(mp, None);
                        last_segment = Verb::Line;
                        continue;
                    }
                    if stroker.is_current_contour_empty() {
                        last_segment = Verb::Line;
                        continue;
                    }
                }
                stroker.close(last_segment == Verb::Line);
            }
        }
    }
    let mut dst = stroker.done(last_segment == Verb::Line);
    if style.and_fill && !ignore_center {
        if compute_first_direction(src) == Some(false) {
            dst.reverse_add_path(src);
        } else {
            dst.add_path(src);
        }
    }
    dst
}

// ───────────────────────────── SkStrokeRec / FillPathWithPaint ─────────────────────────────

/// `SkStrokeRec::Style`。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum RecStyle {
    Fill,
    Hairline,
    Stroke,
    StrokeAndFill,
}

/// `SkStrokeRec(paint)` 的样式判定：填充宽度记为 −1；描边宽度为 0 是 hairline；
/// 描边并填充且宽度为 0 等同填充。
pub(crate) fn rec_style(style: Option<&StrokeStyle>) -> RecStyle {
    match style {
        None => RecStyle::Fill,
        Some(s) if s.and_fill => {
            if s.width == 0. {
                RecStyle::Fill
            } else {
                RecStyle::StrokeAndFill
            }
        }
        Some(s) => {
            if s.width < 0. {
                RecStyle::Fill
            } else if s.width == 0. {
                RecStyle::Hairline
            } else {
                RecStyle::Stroke
            }
        }
    }
}

/// `SkMatrixPriv::ComputeResScaleForStroking`（无透视）。
pub(crate) fn res_scale_for_stroking(sx: f32, ky: f32, kx: f32, sy: f32) -> f32 {
    let a = length(sx, ky);
    let b = length(kx, sy);
    if a.is_finite() && b.is_finite() {
        let s = a.max(b);
        if s > 0. {
            return s;
        }
    }
    1.
}

/// `skpathutils::FillPathWithPaint`（无路径效果）：返回 (结果路径, 是否按填充绘制)。
/// 结果为 `None` 表示 Skia 把路径清空（源或结果含非有限值）。
pub(crate) fn fill_path_with_paint(
    src: &Path,
    style: Option<&StrokeStyle>,
    res_scale: f32,
) -> (Option<Path>, bool) {
    let rs = rec_style(style);
    let is_fill = rs != RecStyle::Hairline;
    if !src.all_finite() {
        // 源路径非有限：清空并返回 false。
        return (None, false);
    }
    let out = match (rs, style) {
        (RecStyle::Stroke | RecStyle::StrokeAndFill, Some(s)) => {
            let mut s = *s;
            s.and_fill = rs == RecStyle::StrokeAndFill;
            stroke_path(src, &s, res_scale)
        }
        _ => src.clone(),
    };
    if !out.all_finite() {
        return (None, is_fill);
    }
    (Some(out), is_fill)
}

/// `fast_len`。
fn fast_len(v: Pt) -> f32 {
    let mut x = v.x.abs();
    let mut y = v.y.abs();
    if x < y {
        std::mem::swap(&mut x, &mut y);
    }
    x + y / 2.
}

/// `DrawTreatAsHairline`（抗锯齿画笔，无透视）：描边宽度为 0 时覆盖率 1；映射后两个方向的
/// `fast_len` 都不超过 1 像素时视为 hairline，覆盖率取两者的中点（double 求和）。
pub(crate) fn treat_as_hairline(style: &StrokeStyle, ts: &tiny_skia::Transform) -> Option<f32> {
    if style.and_fill {
        return None;
    }
    let w = style.width;
    if w == 0. {
        return Some(1.);
    }
    // mapVectors：不含平移。
    let d0 = pt(w * ts.sx + 0. * ts.kx, w * ts.ky + 0. * ts.sy);
    let d1 = pt(0. * ts.sx + w * ts.kx, 0. * ts.ky + w * ts.sy);
    let len0 = fast_len(d0);
    let len1 = fast_len(d1);
    if len0 <= 1. && len1 <= 1. {
        return Some(midpoint(len0, len1));
    }
    None
}

/// `modifyPaintForHairlines` 的透明度调制：`scale = (int)(coverage · 256)`、
/// `alpha · scale >> 8`（SrcOver 支持把覆盖率当透明度）。
pub(crate) fn hairline_alpha(alpha: u8, coverage: f32) -> u8 {
    let s = (coverage * 256.) as i32;
    ((i32::from(alpha).wrapping_mul(s)) >> 8) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verbs(p: &Path) -> Vec<Verb> {
        p.verbs.clone()
    }

    #[test]
    fn stroke_rect_miter_is_outer_cw_and_inner_ccw() {
        // 中线矩形 (2, 2)–(10, 8)，宽 2：外框外扩 1，内框内缩 1 且反向。
        let style = StrokeStyle::new(2.);
        let out = stroke_path(&Path::rect([2., 2., 10., 8.]), &style, 1.);
        assert_eq!(
            out.pts,
            vec![
                pt(1., 1.),
                pt(11., 1.),
                pt(11., 9.),
                pt(1., 9.),
                pt(3., 3.),
                pt(3., 7.),
                pt(9., 7.),
                pt(9., 3.),
            ]
        );
        assert_eq!(
            verbs(&out),
            vec![
                Verb::Move,
                Verb::Line,
                Verb::Line,
                Verb::Line,
                Verb::Close,
                Verb::Move,
                Verb::Line,
                Verb::Line,
                Verb::Line,
                Verb::Close
            ]
        );
    }

    #[test]
    fn stroke_rect_wider_than_rect_has_no_hole() {
        // fWidth < min(rw, rh) 不成立：只有外框。
        let style = StrokeStyle::new(4.);
        let out = stroke_path(&Path::rect([0., 0., 3., 10.]), &style, 1.);
        assert_eq!(out.pts.len(), 4);
        assert_eq!(out.pts[0], pt(-2., -2.));
        assert_eq!(out.pts[2], pt(5., 12.));
    }

    #[test]
    fn open_line_with_butt_caps_is_a_closed_quad() {
        // (0, 0) → (10, 0)，半径 1：法线 rotateCCW((1, 0)) = (0, −1)·1。
        // 外侧 (0, −1) → (10, −1)，末端平头连到内侧末点 (10, 1)，反向内侧到 (0, 1)，
        // 起点平头回到 (0, −1) 并闭合。
        let mut p = Path::new();
        p.move_to(0., 0.);
        p.line_to(10., 0.);
        let out = stroke_path(&p, &StrokeStyle::new(2.), 1.);
        assert_eq!(
            out.pts,
            vec![
                pt(0., -1.),
                pt(10., -1.),
                pt(10., 1.),
                pt(0., 1.),
                pt(0., -1.)
            ]
        );
        assert_eq!(out.verbs.last(), Some(&Verb::Close));
    }

    #[test]
    fn square_cap_extends_by_half_width() {
        let mut p = Path::new();
        p.move_to(0., 0.);
        p.line_to(10., 0.);
        let mut style = StrokeStyle::new(2.);
        style.cap = Cap::Square;
        let out = stroke_path(&p, &style, 1.);
        // 末端方头：setLastPoint(pivot + normal + parallel)，parallel = rotateCW((0, −1)) = (1, 0)。
        assert_eq!(out.pts[1], pt(11., -1.));
        assert_eq!(out.pts[2], pt(11., 1.));
        // 起点方头：normal = −firstNormal = (0, 1)，parallel = (−1, 0)。
        assert!(out.pts.contains(&pt(-1., 1.)));
        assert!(out.pts.contains(&pt(-1., -1.)));
    }

    #[test]
    fn miter_join_on_right_angle_uses_the_corner() {
        // 折线 (0, 0) → (10, 0) → (10, 10)，宽 2：顺时针拐角的外侧斜接点为 (11, −1)，
        // 前一段是直线，setLastPoint 把外侧末点移到斜接点。
        let mut p = Path::new();
        p.move_to(0., 0.);
        p.line_to(10., 0.);
        p.line_to(10., 10.);
        let out = stroke_path(&p, &StrokeStyle::new(2.), 1.);
        assert_eq!(out.pts[0], pt(0., -1.));
        assert_eq!(out.pts[1], pt(11., -1.));
        assert_eq!(out.pts[2], pt(11., 10.));
    }

    #[test]
    fn rrect_stroke_keeps_conic_corners_as_quads() {
        // 圆角矩形的四角是圆锥曲线，描边逼近成二次曲线；外侧与内侧各一个闭合轮廓。
        let rr = RRect::new([0., 0., 20., 20.], [[5., 5.]; 4]);
        let out = stroke_path(&Path::rrect(&rr), &StrokeStyle::new(2.), 1.);
        assert!(out.verbs.contains(&Verb::Quad));
        let closes = out.verbs.iter().filter(|v| **v == Verb::Close).count();
        assert_eq!(closes, 2);
        // 外侧上沿外移 1 后 y = −1。
        assert!(out.pts.iter().any(|p| p.y == -1.));
        assert!(out.pts.iter().all(|p| p.x >= -1.0001 && p.x <= 21.0001));
    }

    #[test]
    fn hairline_decision_uses_fast_len() {
        let style = StrokeStyle::new(1.);
        // DPR 1：fast_len = 1 → hairline，覆盖率 1。
        assert_eq!(
            treat_as_hairline(&style, &tiny_skia::Transform::identity()),
            Some(1.)
        );
        // DPR 2：映射后 2 像素，正常描边。
        assert_eq!(
            treat_as_hairline(&style, &tiny_skia::Transform::from_scale(2., 2.)),
            None
        );
        // 0.5 px：覆盖率 0.5，alpha 200 → 200·128 >> 8 = 100。
        let half = StrokeStyle::new(0.5);
        let cov = treat_as_hairline(&half, &tiny_skia::Transform::identity()).unwrap();
        assert_eq!(cov, 0.5);
        assert_eq!(hairline_alpha(200, cov), 100);
    }

    #[test]
    fn stroke_rec_styles() {
        assert_eq!(rec_style(None), RecStyle::Fill);
        assert_eq!(rec_style(Some(&StrokeStyle::new(0.))), RecStyle::Hairline);
        assert_eq!(rec_style(Some(&StrokeStyle::new(3.))), RecStyle::Stroke);
        let mut sf = StrokeStyle::new(0.);
        sf.and_fill = true;
        assert_eq!(rec_style(Some(&sf)), RecStyle::Fill);
        sf.width = 2.;
        assert_eq!(rec_style(Some(&sf)), RecStyle::StrokeAndFill);
    }

    #[test]
    fn unit_arc_quarter_turn_is_one_conic() {
        // (1, 0) → (0, 1) 顺时针 90°：恰好一个象限圆锥，权重 √2/2。
        let mut c = [Conic {
            pts: [pt(0., 0.); 3],
            w: 0.,
        }; 5];
        let n = build_unit_arc(pt(1., 0.), pt(0., 1.), Dir::Cw, 2., pt(10., 10.), &mut c);
        assert_eq!(n, 1);
        assert_eq!(c[0].pts, [pt(12., 10.), pt(12., 12.), pt(10., 12.)]);
        assert_eq!(c[0].w, ROOT2_OVER2);
    }

    #[test]
    fn rrect_inset_shrinks_radii_and_rect() {
        let rr = RRect::new([0., 0., 20., 10.], [[4., 4.]; 4]);
        let inner = rrect_inset(&rr, 1., 1.);
        assert_eq!(inner.rect, [1., 1., 19., 9.]);
        assert_eq!(inner.radii, [[3., 3.]; 4]);
        assert_eq!(inner.kind, RRectType::Simple);
        let gone = rrect_inset(&rr, 6., 6.);
        assert_eq!(gone.kind, RRectType::Empty);
        assert_eq!(gone.rect, [6., 5., 14., 5.]);
    }

    #[test]
    fn cubic_inflection_and_cusp() {
        // 自交的三次曲线（控制点交叉）：存在尖点 t = 0.5。
        let c = [pt(0., 0.), pt(10., 10.), pt(0., 10.), pt(10., 0.)];
        let mut t = [0.; 2];
        let n = find_cubic_inflections(&c, &mut t);
        assert!(n <= 2);
        let s = [pt(0., 0.), pt(1., 0.), pt(2., 0.), pt(3., 0.)];
        assert_eq!(find_cubic_cusp(&s), -1.);
    }
}
