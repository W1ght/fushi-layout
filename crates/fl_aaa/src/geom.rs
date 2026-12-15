//! Skia `src/core/SkGeometry.cpp` 与 `SkPoint.cpp` 中被多个移植模块共用的部分，只保留这一份：
//! 描边（`stroke.rs`）、hairline（`hair.rs`）、路径测量（`measure.rs`）与虚线
//! （`dash.rs`）都从这里取。
//!
//! 对照源码同 `lib.rs`（Chrome 158 钉的 Skia `3279352f`）：
//! - `SkTPin`、`SkPoint::Length`、`SkScalarInterp`；
//! - `solve_cubic_poly`（`bubble_sort`、`collaps_duplicates`）、`formulate_F1DotF2`、
//!   `SkFindCubicMaxCurvature`、多 t 的 `SkChopCubicAt`、`SkChopCubicAtMaxCurvature`；
//! - `SkConic`：`SkConicCoeff` 求值、`evalTangentAt`、`chopAt(t)`（三维齐次坐标插值后投影）、
//!   `chopAt(t1, t2)`。
//!
//! 浮点按 C++ 的求值顺序逐步写出，不做乘加融合；`skvx::float2` 的运算逐通道等价于标量运算。
//! 超越函数用 `libm`，全平台逐字节一致。

use super::{chop_cubic_at, chop_cubic_at2, find_unit_quad_roots, sub, Pt};

/// `SK_ScalarNearlyZero`（1 / 4096）。
const SCALAR_NEARLY_ZERO: f32 = 1.0 / 4096.0;
/// `SK_ScalarPI`。
const SCALAR_PI: f32 = std::f32::consts::PI;

fn pt(x: f32, y: f32) -> Pt {
    Pt { x, y }
}

fn add(a: Pt, b: Pt) -> Pt {
    pt(a.x + b.x, a.y + b.y)
}

fn scale(a: Pt, s: f32) -> Pt {
    pt(a.x * s, a.y * s)
}

/// `times_2`：`x + x`。
fn times_2(a: Pt) -> Pt {
    add(a, a)
}

/// `SkTPin(x, lo, hi)` = `std::max(lo, std::min(x, hi))`（NaN 落到 `lo`）。
pub(super) fn tpin(x: f32, lo: f32, hi: f32) -> f32 {
    let m = if hi < x { hi } else { x };
    if lo < m {
        m
    } else {
        lo
    }
}

/// `SkPoint::Length`：float 平方和有限时取 float 开方，否则改用 double。
pub(super) fn length(dx: f32, dy: f32) -> f32 {
    let mag2 = dx * dx + dy * dy;
    if mag2.is_finite() {
        mag2.sqrt()
    } else {
        let (xx, yy) = (f64::from(dx), f64::from(dy));
        (xx * xx + yy * yy).sqrt() as f32
    }
}

/// `SkPoint::Distance(a, b)` = `Length(a.x − b.x, a.y − b.y)`。
pub(super) fn distance(a: Pt, b: Pt) -> f32 {
    length(a.x - b.x, a.y - b.y)
}

/// `SkScalarInterp(a, b, t)` = `a + (b − a) · t`。
pub(super) fn scalar_interp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// ───────────────────────────── solve_cubic_poly 与最大曲率 ─────────────────────────────

/// `bubble_sort`。
pub(super) fn bubble_sort(a: &mut [f32]) {
    let n = a.len();
    for i in (1..n).rev() {
        for j in (1..=i).rev() {
            if a[j] < a[j - 1] {
                a.swap(j, j - 1);
            }
        }
    }
}

/// `collaps_duplicates`：去掉相邻重复值，保持顺序，返回新个数。
pub(super) fn collaps_duplicates(a: &mut [f32]) -> usize {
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

/// `solve_cubic_poly`：求 `coeff[0]t³ + coeff[1]t² + coeff[2]t + coeff[3] = 0` 的根，钳到 [0, 1]，
/// 排序去重。首项近零时退化为 `SkFindUnitQuadRoots`。
pub(super) fn solve_cubic_poly(coeff: &[f32; 4], t: &mut [f32; 3]) -> usize {
    if coeff[0].abs() <= SCALAR_NEARLY_ZERO {
        let mut two = [0.; 2];
        let n = find_unit_quad_roots(coeff[1], coeff[2], coeff[3], &mut two);
        t[..2].copy_from_slice(&two);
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
        let theta = fl_blur::glibc_mathf::acosf(tpin(r / q3.sqrt(), -1., 1.));
        let neg2_root_q = -2. * q.sqrt();
        t[0] = tpin(
            neg2_root_q * fl_blur::glibc_mathf::cosf(theta / 3.) - adiv3,
            0.,
            1.,
        );
        t[1] = tpin(
            neg2_root_q * fl_blur::glibc_mathf::cosf((theta + 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        t[2] = tpin(
            neg2_root_q * fl_blur::glibc_mathf::cosf((theta - 2. * SCALAR_PI) / 3.) - adiv3,
            0.,
            1.,
        );
        bubble_sort(&mut t[..]);
        collaps_duplicates(&mut t[..])
    } else {
        // 一个实根
        let mut big_a = r.abs() + r2_minus_q3.sqrt();
        // SkScalarCubeRoot：SkScalarPow(x, 0.3333333f)。
        big_a = fl_blur::glibc_mathf::powf(big_a, 0.333_333_3);
        if r > 0. {
            big_a = -big_a;
        }
        if big_a != 0. {
            big_a += q / big_a;
        }
        t[0] = tpin(big_a - adiv3, 0., 1.);
        1
    }
}

/// `formulate_F1DotF2`：F'·F'' 的三次系数（单个坐标分量）。
fn f1_dot_f2(s0: f32, s1: f32, s2: f32, s3: f32) -> [f32; 4] {
    let a = s1 - s0;
    let b = s2 - 2. * s1 + s0;
    let c = s3 + 3. * (s1 - s2) - s0;
    [c * c, 3. * b * c, 2. * b * b + c * a, a * b]
}

/// `SkFindCubicMaxCurvature`。
pub(super) fn find_cubic_max_curvature(src: &[Pt; 4], t: &mut [f32; 3]) -> usize {
    let cx = f1_dot_f2(src[0].x, src[1].x, src[2].x, src[3].x);
    let cy = f1_dot_f2(src[0].y, src[1].y, src[2].y, src[3].y);
    let coeff = [cx[0] + cy[0], cx[1] + cy[1], cx[2] + cy[2], cx[3] + cy[3]];
    solve_cubic_poly(&coeff, t)
}

/// 多 t 的 `SkChopCubicAt(src, dst, tValues, tCount)`（tCount ≤ 3）：先成对切（四通道版本），
/// 剩下一个 t 时按 `(t − lastT) / (1 − lastT)` 重映射到剩余段上再切。
pub(super) fn chop_cubic_at_ts(src: &[Pt; 4], dst: &mut [Pt; 13], t_values: &[f32]) {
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
pub(super) fn chop_cubic_at_max_curvature(src: &[Pt; 4], dst: &mut [Pt; 13]) -> usize {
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

// ───────────────────────────── SkConic ─────────────────────────────

/// `SkConic`：三个控制点与权重。
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Conic {
    pub(super) pts: [Pt; 3],
    pub(super) w: f32,
}

/// `SkConicCoeff`：分子是二次系数（`fNumer`），分母是标量二次系数（`fDenom`）。
struct ConicCoeff {
    na: Pt,
    nb: Pt,
    nc: Pt,
    da: f32,
    db: f32,
    dc: f32,
}

impl ConicCoeff {
    fn new(c: &Conic) -> ConicCoeff {
        let [p0, p1, p2] = c.pts;
        let ww = c.w;
        let p1w = scale(p1, ww);
        // fNumer.fA = P2 − times_2(P1w) + P0；fNumer.fB = times_2(P1w − P0)；fNumer.fC = P0。
        let na = add(sub(p2, times_2(p1w)), p0);
        let nb = times_2(sub(p1w, p0));
        let dc = 1.0_f32;
        // fDenom.fB = times_2(ww − fDenom.fC)；fDenom.fA = 0 − fDenom.fB。
        let db = (ww - dc) + (ww - dc);
        let da = 0. - db;
        ConicCoeff {
            na,
            nb,
            nc: p0,
            da,
            db,
            dc,
        }
    }

    /// `fNumer.eval(t)`：`(A·t + B)·t + C`。
    fn numer(&self, t: f32) -> Pt {
        pt(
            (self.na.x * t + self.nb.x) * t + self.nc.x,
            (self.na.y * t + self.nb.y) * t + self.nc.y,
        )
    }

    /// `fDenom.eval(t)`。
    fn denom(&self, t: f32) -> f32 {
        (self.da * t + self.db) * t + self.dc
    }
}

/// `SkPoint3`（齐次坐标）。
#[derive(Clone, Copy)]
struct P3 {
    x: f32,
    y: f32,
    z: f32,
}

/// `p3d_interp` 的单分量：`ab = interp(s0, s1)`、`bc = interp(s1, s2)`、中点 `interp(ab, bc)`。
fn p3d_interp(s: [f32; 3], t: f32) -> [f32; 3] {
    let ab = scalar_interp(s[0], s[1], t);
    let bc = scalar_interp(s[1], s[2], t);
    [ab, scalar_interp(ab, bc, t), bc]
}

/// `project_down`。
fn project_down(p: P3) -> Pt {
    pt(p.x / p.z, p.y / p.z)
}

impl Conic {
    /// `SkConic::evalAt(t)`：`SkConicCoeff(*this).eval(t)`（分子除以分母）。
    pub(super) fn eval_at(&self, t: f32) -> Pt {
        let c = ConicCoeff::new(self);
        let numer = c.numer(t);
        let denom = c.denom(t);
        pt(numer.x / denom, numer.y / denom)
    }

    /// `SkConic::evalTangentAt`。
    pub(super) fn eval_tangent_at(&self, t: f32) -> Pt {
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

    /// `SkConic::chopAt(t, dst[2])`：映射到齐次坐标（`ratquad_mapTo3D`）逐分量插值，再投影回平面；
    /// 两段的中间权重为 `z / sqrt(中点 z)`。结果含非有限值时返回 `None`（Skia 返回 false，
    /// 调用方不使用 `dst`）。
    pub(super) fn chop_at(&self, t: f32) -> Option<[Conic; 2]> {
        let [p0, p1, p2] = self.pts;
        let w = self.w;
        let src = [
            P3 {
                x: p0.x * 1.,
                y: p0.y * 1.,
                z: 1.,
            },
            P3 {
                x: p1.x * w,
                y: p1.y * w,
                z: w,
            },
            P3 {
                x: p2.x * 1.,
                y: p2.y * 1.,
                z: 1.,
            },
        ];
        let xs = p3d_interp([src[0].x, src[1].x, src[2].x], t);
        let ys = p3d_interp([src[0].y, src[1].y, src[2].y], t);
        let zs = p3d_interp([src[0].z, src[1].z, src[2].z], t);
        let tmp2 = [
            P3 {
                x: xs[0],
                y: ys[0],
                z: zs[0],
            },
            P3 {
                x: xs[1],
                y: ys[1],
                z: zs[1],
            },
            P3 {
                x: xs[2],
                y: ys[2],
                z: zs[2],
            },
        ];
        let mid = project_down(tmp2[1]);
        let root = tmp2[1].z.sqrt();
        let first = Conic {
            pts: [p0, project_down(tmp2[0]), mid],
            w: tmp2[0].z / root,
        };
        let second = Conic {
            pts: [mid, project_down(tmp2[2]), p2],
            w: tmp2[2].z / root,
        };
        // SkIsFinite(&dst[0].fPts[0].fX, 7 * 2)：两段的点与权重（共 14 个 float）。
        let finite = first
            .pts
            .iter()
            .chain(second.pts.iter())
            .all(|p| p.x.is_finite() && p.y.is_finite())
            && first.w.is_finite()
            && second.w.is_finite();
        finite.then_some([first, second])
    }

    /// `SkConic::chopAt(t1, t2, dst)`：取 [t1, t2] 这一段。端点为 0 或 1 时改用单点切分；
    /// 否则在 t1、中点、t2 三处求分子 / 分母，再反推中间控制点与权重。
    pub(super) fn chop_at_range(&self, t1: f32, t2: f32) -> Conic {
        if t1 == 0. || t2 == 1. {
            if t1 == 0. && t2 == 1. {
                return *self;
            }
            if let Some(pair) = self.chop_at(if t1 != 0. { t1 } else { t2 }) {
                return pair[usize::from(t1 != 0.)];
            }
        }
        let coeff = ConicCoeff::new(self);
        let a_xy = coeff.numer(t1);
        let a_zz = coeff.denom(t1);
        let mid_tt = (t1 + t2) / 2.;
        let d_xy = coeff.numer(mid_tt);
        let d_zz = coeff.denom(mid_tt);
        let c_xy = coeff.numer(t2);
        let c_zz = coeff.denom(t2);
        // bXY = times_2(dXY) − (aXY + cXY) · 0.5f；bZZ 同理。
        let half = scale(add(a_xy, c_xy), 0.5);
        let b_xy = sub(times_2(d_xy), half);
        let b_zz = (d_zz + d_zz) - (a_zz + c_zz) * 0.5;
        Conic {
            pts: [
                pt(a_xy.x / a_zz, a_xy.y / a_zz),
                pt(b_xy.x / b_zz, b_xy.y / b_zz),
                pt(c_xy.x / c_zz, c_xy.y / c_zz),
            ],
            w: b_zz / (a_zz * c_zz).sqrt(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicates_collapse_after_sort() {
        let mut v = [0.5_f32, 0.25, 0.5];
        bubble_sort(&mut v);
        assert_eq!(v, [0.25, 0.5, 0.5]);
        assert_eq!(collaps_duplicates(&mut v), 2);
        assert_eq!(&v[..2], &[0.25, 0.5]);
    }

    #[test]
    fn quarter_circle_conic_chops_at_its_midpoint() {
        // 单位圆第一象限的圆锥（权重 √2/2）：t = 1/2 处在 45° 方向上。
        let c = Conic {
            pts: [pt(1., 0.), pt(1., 1.), pt(0., 1.)],
            w: std::f32::consts::FRAC_1_SQRT_2,
        };
        let mid = c.eval_at(0.5);
        assert!((mid.x - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6);
        assert!((mid.y - mid.x).abs() < 1e-6);
        let [a, b] = c.chop_at(0.5).unwrap();
        assert_eq!(a.pts[2], b.pts[0]);
        assert!((a.pts[2].x - mid.x).abs() < 1e-6);
        // 两半对称，权重相同。
        assert!((a.w - b.w).abs() < 1e-6);
        // 端点为 0 或 1 的区间切分退回单点切分。
        assert_eq!(c.chop_at_range(0., 0.5), a);
        assert_eq!(c.chop_at_range(0.5, 1.), b);
        assert_eq!(c.chop_at_range(0., 1.), c);
    }

    #[test]
    fn cubic_max_curvature_of_a_symmetric_arch_is_its_middle() {
        let src = [pt(0., 0.), pt(0., 10.), pt(10., 10.), pt(10., 0.)];
        let mut t = [0.; 3];
        let n = find_cubic_max_curvature(&src, &mut t);
        assert!(t[..n].iter().any(|&v| (v - 0.5).abs() < 1e-4));
    }
}
