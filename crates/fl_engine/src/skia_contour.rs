//! 圆角的 AA 裁剪在设备坐标中细分。Windows Chrome 158 的 Skia 使用旧版圆锥投影，
//! 在切点先加权再缩放。交换这两步会在整数边缘产生一个浮点末位的误差，
//! 转换到扫描线的定点坐标时会改变像素覆盖率。
//! https://skia.googlesource.com/skia/+/refs/heads/chrome/m158/src/core/SkGeometry.cpp
use super::{Bounds, Radii};
use skia_safe::{Canvas, Path, PathBuilder, Point};

fn subdivide(
    points: &mut Vec<Point>,
    start: Point,
    control: Point,
    end: Point,
    weight: f32,
    depth: u32,
) {
    if depth == 0 {
        points.extend([control, end]);
        return;
    }
    // 在 t=1/2 分割有理二次贝塞尔，两个半弧共用中点和新的权重。
    let inv = 1. / (1. + weight);
    let split = |a: f32, b: f32, c: f32| {
        let wb = b * weight;
        [
            (a + wb) * inv,
            (a + 2. * wb + c) * inv * 0.5,
            (wb + c) * inv,
        ]
    };
    let xs = split(start.x, control.x, end.x);
    let ys = split(start.y, control.y, end.y);
    let at = |i| Point::new(xs[i], ys[i]);
    let half_weight = (0.5 + weight * 0.5).sqrt();
    subdivide(points, start, at(0), at(1), half_weight, depth - 1);
    subdivide(points, at(1), at(2), end, half_weight, depth - 1);
}

// Skia 在创建扫描边时截断到 26.6 定点数。旧投影在左侧切点偶尔略小于
// 矩形左边界。把它钳回左缘会跨越一个定点单位，直接把展开后的控制点写进
// 路径又可能破坏凸性。用原生圆锥表达这一小段，但只接受所有细分点在
// 扫描网格上和旧投影完全相同的表示；找不到时沿用显式二次曲线。
fn scan_point(p: Point) -> (i64, i64) {
    ((p.x * 64.) as i64, (p.y * 64.) as i64)
}

// 新版圆锥先归一化权重，再求投影。逐级按 y 单调性修正扫描线控制点。
fn native_projection(out: &mut Vec<Point>, a: Point, b: Point, c: Point, w: f32, depth: u32) {
    if depth == 0 {
        out.extend([b, c]);
        return;
    }
    let factor = 1. / (1. + w);
    let coordinate = |start: f32, control: f32, end: f32| {
        let start = start * factor;
        let control = control * (w * factor);
        let end = end * factor;
        [
            start + control,
            0.5 * start + control + 0.5 * end,
            control + end,
        ]
    };
    let [x0, x1, x2] = coordinate(a.x, b.x, c.x);
    let [y0, y1, y2] = coordinate(a.y, b.y, c.y);
    let mid = Point::new(x1, y1.clamp(a.y.min(c.y), a.y.max(c.y)));
    let before = Point::new(x0, y0.clamp(a.y.min(mid.y), a.y.max(mid.y)));
    let after = Point::new(x2, y2.clamp(c.y.min(mid.y), c.y.max(mid.y)));
    let next = ((1. + w) * 0.5).sqrt();
    native_projection(out, a, before, mid, next, depth - 1);
    native_projection(out, mid, after, c, next, depth - 1);
}

fn equivalent_weight(original: &[Point], control: Point, weight: f32, depth: u32) -> Option<f32> {
    let start = original[0];
    let end = original[original.len() - 1];
    let mut target: Vec<_> = original.iter().copied().map(scan_point).collect();
    let penultimate = target.len() - 2;
    for i in [1, penultimate] {
        let y = original[i].y.clamp(start.y.min(end.y), start.y.max(end.y));
        target[i].1 = (y * 64.) as i64;
    }
    let mut projected = Vec::with_capacity(original.len());
    // 只在极小的有限浮点邻域中寻找等价编码，按与标准权重的距离从近到远检查。
    for distance in 0..=64 {
        for bits in [weight.to_bits() + distance, weight.to_bits() - distance] {
            let w = f32::from_bits(bits);
            projected.clear();
            projected.push(start);
            native_projection(&mut projected, start, control, end, w, depth);
            if projected
                .iter()
                .copied()
                .map(scan_point)
                .eq(target.iter().copied())
            {
                return Some(w);
            }
        }
    }
    None
}
// SkEdgeClipper 和 SkEdgeBuilder 都以 1/4 设备像素为细分判据，最多分成 32 段。
fn arc(
    path: &mut PathBuilder,
    points: &mut Vec<Point>,
    start: Point,
    control: Point,
    end: Point,
    clip: bool,
) {
    let weight = std::f32::consts::FRAC_1_SQRT_2;
    // 左侧切点的控制点若向外舍入会令显式二次样条失去凸性，保留原始圆锥，
    // 交由 Skia 在构造单调扫描边时细分。
    if clip && control.x == start.x.min(end.x) {
        path.conic_to(control, end, weight);
        return;
    }
    let dx = start.x - 2. * control.x + end.x;
    let dy = start.y - 2. * control.y + end.y;
    let mut deviation = (dx * dx + dy * dy).sqrt() * (1. - weight) / (4. * (1. + weight));
    let mut depth = 0;
    while deviation > 0.25 && depth < 5 {
        depth += 1;
        deviation *= 0.25;
    }
    points.clear();
    points.push(start);
    subdivide(points, start, control, end, weight, depth);
    if !clip && depth != 0 && control.x == start.x.min(end.x) {
        if let Some(native) = equivalent_weight(points, control, weight, depth) {
            path.conic_to(control, end, native);
            return;
        }
    }
    // 保持圆锥的 y 单调性，竖直切点不能超出圆角框。
    let last = points.len() - 1;
    let clamp = |p: &mut Point, anchor: Point| {
        if anchor.y == control.y {
            // 只在投影破坏单调性时限制 y。保留仍在区间内的浮点余数，
            // 把小数无条件拉回切点会改变设备分块下沿的扫描覆盖率。
            p.y = p.y.clamp(start.y.min(end.y), start.y.max(end.y));
        } else {
            p.x = p.x.clamp(start.x.min(end.x), start.x.max(end.x));
        }
    };
    clamp(&mut points[1], start);
    clamp(&mut points[last - 1], end);
    // 相邻控制多边形在接点相切，浮点投影可能把接点舍入到弦的内侧。
    // 恢复凸性，避免同一轮廓在 Skia 中改走非凸扫描线算法。
    for j in (2..last).step_by(2) {
        let (a, b, c) = (points[j - 1], points[j], points[j + 1]);
        let dx = c.x - a.x;
        let dy = c.y - a.y;
        let cross = (b.x - a.x) * dy - (b.y - a.y) * dx;
        // 两个坐标轴的数量级可能相差很大，舍入误差由二者中较大的量级决定。
        let rounding = [a.x, a.y, b.x, b.y, c.x, c.y]
            .into_iter()
            .map(f32::abs)
            .fold(1., f32::max)
            * f32::EPSILON;
        if cross <= 0. {
            if dy.abs() > dx.abs() {
                let x = a.x + (b.y - a.y) * dx / dy;
                points[j].x = x + dy.signum() * rounding;
            } else if dx != 0. {
                let y = a.y + (b.x - a.x) * dy / dx;
                points[j].y = y - dx.signum() * rounding;
            }
        }
    }
    for j in (1..last).step_by(2) {
        path.quad_to(points[j], points[j + 1]);
    }
}

pub(crate) fn contour(canvas: &Canvas, r: Bounds, radii: Radii, clip: bool) -> Option<Path> {
    let matrix = canvas.local_to_device_as_3x3();
    let point = |x: f64, y: f64| matrix.map_point((x as f32, y as f32));
    let mut path = PathBuilder::new();
    let Bounds {
        x,
        y,
        width: w,
        height: h,
    } = r;
    let corners = [
        (x + w, y, 1., -1.),
        (x + w, y + h, 1., 1.),
        (x, y + h, -1., 1.),
        (x, y, -1., -1.),
    ];
    path.move_to(point(x + radii[0][0], y));
    let mut points = Vec::with_capacity(9);
    for (i, (x, y, sx, sy)) in corners.into_iter().enumerate() {
        let [rx, ry] = radii[(i + 1) % 4];
        let control = point(x, y);
        if rx <= 0. || ry <= 0. {
            path.line_to(control);
            continue;
        }
        let h = point(x - rx * sx, y);
        let v = point(x, y - ry * sy);
        let (start, end) = if i % 2 == 0 { (h, v) } else { (v, h) };
        path.line_to(start);
        arc(&mut path, &mut points, start, control, end, clip);
    }
    path.close();
    let path = path.detach();
    path.is_convex().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_conic_keeps_fractional_tangent_on_the_same_scan_grid() {
        // 纯几何探针，移到不同的设备坐标时仍应逐点匹配，不用颜色误差作判据。
        for x in [12., 24., 96.] {
            let (a, b, c) = (
                Point::new(x, 26.),
                Point::new(x, 20.),
                Point::new(x + 6., 20.),
            );
            let weight = std::f32::consts::FRAC_1_SQRT_2;
            let mut old = vec![a];
            subdivide(&mut old, a, b, c, weight, 1);
            let native = equivalent_weight(&old, b, weight, 1).unwrap();
            let mut actual = vec![a];
            native_projection(&mut actual, a, b, c, native, 1);
            old[3].y = old[3].y.max(c.y);
            assert!(actual
                .into_iter()
                .map(scan_point)
                .eq(old.into_iter().map(scan_point)));
        }
    }
}
