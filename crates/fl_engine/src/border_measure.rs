//! 圆角矩形路径的长度，与 Blink `Path::length()`（SkPathMeasure，resScale = 1）相同。
//! Blink 用它为沿圆角中线的点线、虚线挑段长与间隔（`DashEffectFromStrokeStyle`），所以必须按
//! Skia `SkContourMeasure` 的算法逐段累加，而不是用椭圆周长公式。
//! - 路径是 `SkPath::addRRect(rrect, kCW, 0)`：直线与权重 √2/2 的圆锥交替，首尾闭合。
//! - 直线段长取两端点距离；圆锥按 `compute_conic_segs` 在参数域二分，直到弦中点与曲线中点的
//!   切比雪夫距离不超过容差 0.5（CHEAP_DIST_LIMIT）或参数跨度不足 2^10 / 2^30，再累加弦长。
//! - 全部用 f32 计算，与 Skia 的标量路径一致；平方根用 libm。
//!
//! https://skia.googlesource.com/skia/+/refs/heads/chrome/m158/src/core/SkContourMeasure.cpp

type Point = [f32; 2];

/// Skia `kMaxTValue`：参数 t 用 30 位整数表示。
const MAX_T: i32 = 0x3FFF_FFFF;
/// Skia `CHEAP_DIST_LIMIT`，resScale 为 1 时即容差。
const TOLERANCE: f32 = 0.5;

/// Skia `tValue2Scalar`。
fn t_scalar(t: i32) -> f32 {
    let reciprocal = 1.0_f32 / MAX_T as f32;
    t as f32 * reciprocal
}

/// Skia `tspan_big_enough`。
fn span_big_enough(span: i32) -> bool {
    (span >> 10) != 0
}

/// Skia `SkPoint::Distance`。
fn distance(a: Point, b: Point) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    libm::sqrtf(dx * dx + dy * dy)
}

/// 有理二次曲线。
#[derive(Clone, Copy)]
struct Conic {
    p: [Point; 3],
    w: f32,
}

impl Conic {
    /// Skia `SkConicCoeff::eval`：分子、分母各按二次多项式 `(A·t + B)·t + C` 求值后相除。
    fn eval(&self, t: f32) -> Point {
        let w = self.w;
        let axis = |k: usize| {
            let (p0, p1, p2) = (self.p[0][k], self.p[1][k], self.p[2][k]);
            let p1w = p1 * w;
            let a = p2 - (p1w + p1w) + p0;
            let b = (p1w - p0) + (p1w - p0);
            (a * t + b) * t + p0
        };
        let db = (w - 1.) + (w - 1.);
        let da = 0. - db;
        let denom = (da * t + db) * t + 1.;
        [axis(0) / denom, axis(1) / denom]
    }
}

/// Skia `conic_too_curvy`。
fn too_curvy(first: Point, mid: Point, last: Point) -> bool {
    let ends = [(first[0] + last[0]) * 0.5, (first[1] + last[1]) * 0.5];
    let (dx, dy) = (mid[0] - ends[0], mid[1] - ends[1]);
    dx.abs().max(dy.abs()) > TOLERANCE
}

/// Skia `SkContourMeasureIter::Impl::compute_conic_segs`。
fn conic_segments(
    conic: &Conic,
    mut length: f32,
    (min_t, min_point): (i32, Point),
    (max_t, max_point): (i32, Point),
) -> f32 {
    let half_t = (min_t + max_t) >> 1;
    let half_point = conic.eval(t_scalar(half_t));
    if !half_point.iter().all(|v| v.is_finite()) {
        return length;
    }
    if span_big_enough(max_t - min_t) && too_curvy(min_point, half_point, max_point) {
        length = conic_segments(conic, length, (min_t, min_point), (half_t, half_point));
        return conic_segments(conic, length, (half_t, half_point), (max_t, max_point));
    }
    length + distance(min_point, max_point)
}

/// 设备像素圆角矩形 `[l, t, r, b]` 的路径长度。半径按左上、右上、右下、左下排列，每角为水平、
/// 垂直半径；任一分量为零的角按直角处理（与 SkRRect 一致）。
pub(super) fn round_rect_length([l, t, r, b]: [f32; 4], radii: [[f32; 2]; 4]) -> f32 {
    let radii = radii.map(|[x, y]| if x > 0. && y > 0. { [x, y] } else { [0., 0.] });
    let [tl, tr, br, bl] = radii;
    // SkPath_RRectPointIterator 的八个点。
    let points: [Point; 8] = [
        [l + tl[0], t],
        [r - tr[0], t],
        [r, t + tr[1]],
        [r, b - br[1]],
        [r - br[0], b],
        [l + bl[0], b],
        [l, b - bl[1]],
        [l, t + tl[1]],
    ];
    let corners: [Point; 4] = [[r, t], [r, b], [l, b], [l, t]];
    let mut length = 0_f32;
    // 起点 0、顺时针：直线 0→1、圆锥 1→2、直线 2→3……最后一个圆锥回到起点，闭合段长为零。
    for i in 0..4 {
        let start = points[2 * i];
        let end = points[2 * i + 1];
        length += distance(start, end);
        let conic = Conic {
            p: [end, corners[i], points[(2 * i + 2) % 8]],
            w: std::f32::consts::FRAC_1_SQRT_2,
        };
        length = conic_segments(&conic, length, (0, conic.p[0]), (MAX_T, conic.p[2]));
    }
    length
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn square_corners_measure_the_perimeter() {
        assert_eq!(round_rect_length([0., 0., 30., 20.], [[0.; 2]; 4]), 100.);
    }

    #[test]
    fn circle_is_close_to_its_circumference() {
        let length = round_rect_length([0., 0., 40., 40.], [[20.; 2]; 4]);
        let exact = std::f32::consts::PI * 40.;
        // 弦长逼近略短于真实周长。0.5 像素容差约束的是每段弦中点与曲线的偏离，不是总长误差：
        // 半径 20 时每个四分之一圆二分到四段弦才满足容差，16 段弦合计比周长短约 0.8 像素。
        // 期望值是真实 Skia `SkContourMeasure` 的结果（见 `matches_skia_contour_measure`）。
        assert!(length < exact, "{length}");
        assert_eq!(length, 124.85394);
    }

    /// 与真实 Skia 的 `SkContourMeasure`（resScale = 1）逐位对照。
    #[cfg(all(windows, feature = "windows-skia"))]
    #[test]
    fn matches_skia_contour_measure() {
        use skia_safe::{ContourMeasureIter, PathDirection, RRect, Rect, Vector};
        let cases: [([f32; 4], [[f32; 2]; 4]); 5] = [
            ([0., 0., 40., 40.], [[20.; 2]; 4]),
            ([0., 0., 30., 20.], [[0.; 2]; 4]),
            (
                [1.5, 2.25, 101.75, 41.],
                [[10., 5.], [0., 0.], [30., 12.], [3., 3.]],
            ),
            ([0., 0., 200., 80.], [[40.; 2]; 4]),
            ([0., 0., 7., 9.], [[2., 3.], [1., 1.], [3., 2.], [0.5, 4.]]),
        ];
        for (rect, radii) in cases {
            let rr = RRect::new_rect_radii(
                Rect::new(rect[0], rect[1], rect[2], rect[3]),
                &radii.map(|[x, y]| Vector::new(x, y)),
            );
            let path = skia_safe::Path::rrect_with_start_index(rr, PathDirection::CW, 0);
            let skia: f32 = ContourMeasureIter::new(&path, false, 1.)
                .map(|m| m.length())
                .sum();
            assert_eq!(round_rect_length(rect, radii), skia, "{rect:?} {radii:?}");
        }
    }
}
