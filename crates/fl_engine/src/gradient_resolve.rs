//! 把渐变语法在给定图块尺寸下求值为着色器参数，按 Blink 的
//! `CSSGradientValue::AddStops` 与各子类 `CreateGradient` 实现：
//! - 渐变线 / 结束形状 / 圆锥中心（单精度，与 Blink 的 float 一致）；
//! - 色标定位修正（首尾补 0% / 100%、单调化、未定位的等距分布）；
//! - 颜色提示换成 9 个普通色标（Blink `ReplaceColorHintsWithColorStops`）；
//! - repeating 与越界色标的归一化，径向 pad 模式下截断负偏移；
//! - 退化情形（零半径、零跨度）按 Skia 的规则取末色或平均色。
//!
//! https://chromium.googlesource.com/chromium/src/+/refs/branch-heads/8127/third_party/blink/renderer/core/css/css_gradient_value.cc
use super::color::{
    css_interpolation, fill_skia_stops, shader_interpolation, Color, HueMethod, Space,
};
use super::ramp::{SkSpace, Stops};
use super::syntax::{Extent, Gradient, Item, Kind, LinearDir, RadialSize, StopPos};

/// 图块局部坐标（CSS px）中的几何。
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Geometry {
    Linear {
        p0: [f32; 2],
        p1: [f32; 2],
    },
    /// 同心的两圆（r0 可为 0）；`aspect` 为横纵半径比，纵向先乘以它再量距离。
    Radial {
        center: [f32; 2],
        r0: f32,
        r1: f32,
        aspect: f32,
    },
    /// Skia 扫描渐变：`rotation` 为局部矩阵的旋转角（度），起止角以度计。
    Conic {
        center: [f32; 2],
        rotation: f32,
        start: f32,
        end: f32,
    },
    /// 退化为单色，`Stops` 只有一个颜色。
    Solid,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Resolved {
    pub(crate) geometry: Geometry,
    pub(crate) stops: Stops,
}

#[derive(Clone, Copy, Debug)]
struct Entry {
    color: Option<Color>,
    offset: f32,
}

/// Blink `EndPointsFromAngle`。
fn end_points(angle: f32, w: f32, h: f32) -> ([f32; 2], [f32; 2]) {
    let mut a = angle % 360.;
    if a < 0. {
        a += 360.;
    }
    if a == 0. {
        return ([0., h], [0., 0.]);
    }
    if a == 90. {
        return ([0., 0.], [w, 0.]);
    }
    if a == 180. {
        return ([0., 0.], [0., h]);
    }
    if a == 270. {
        return ([w, 0.], [0., 0.]);
    }
    let slope = libm::tanf((90. - a).to_radians());
    let perpendicular = -1. / slope;
    let (hw, hh) = (w / 2., h / 2.);
    let corner = if a < 90. {
        [hw, hh]
    } else if a < 180. {
        [hw, -hh]
    } else if a < 270. {
        [-hw, -hh]
    } else {
        [-hw, hh]
    };
    let c = corner[1] - perpendicular * corner[0];
    let end_x = c / (slope - perpendicular);
    let end_y = perpendicular * end_x + c;
    ([hw - end_x, hh + end_y], [hw + end_x, hh - end_y])
}

fn hypot32(x: f32, y: f32) -> f32 {
    libm::hypotf(x, y)
}

/// 径向渐变的横纵半径（Blink `CSSRadialGradientValue::CreateGradient`）。
fn radii(circle: bool, size: &RadialSize, c: [f32; 2], w: f32, h: f32) -> [f32; 2] {
    let dx = [c[0].abs(), (w - c[0]).abs()];
    let dy = [c[1].abs(), (h - c[1]).abs()];
    let corners = [[0., 0.], [w, 0.], [0., h], [w, h]];
    let corner_dist = |p: [f32; 2]| hypot32(p[0] - c[0], p[1] - c[1]);
    let pick_corner = |closest: bool| {
        let mut best = corners[0];
        for p in corners {
            let (d, b) = (corner_dist(p), corner_dist(best));
            if (closest && d < b) || (!closest && d > b) {
                best = p;
            }
        }
        best
    };
    // 椭圆穿过点 p，宽高比 ratio（Blink `EllipseRadius`）。
    let ellipse = |p: [f32; 2], ratio: f32| -> [f32; 2] {
        if ratio == 0. || ratio.is_nan() {
            return [0., 0.];
        }
        if ratio.is_infinite() {
            return [1., 0.];
        }
        let (x, y) = (p[0] - c[0], p[1] - c[1]);
        let a = libm::sqrtf(x * x + y * y * ratio * ratio);
        [a, a / ratio]
    };
    match size {
        RadialSize::Circle(r) => [*r as f32; 2],
        RadialSize::Ellipse(x, y) => [
            x.resolve(Some(f64::from(w))) as f32,
            y.resolve(Some(f64::from(h))) as f32,
        ],
        RadialSize::Extent(e) => {
            let closest = matches!(e, Extent::ClosestSide | Extent::ClosestCorner);
            let side = |v: [f32; 2]| {
                if closest {
                    v[0].min(v[1])
                } else {
                    v[0].max(v[1])
                }
            };
            let sides = [side(dx), side(dy)];
            match e {
                Extent::ClosestSide | Extent::FarthestSide if circle => {
                    let r = if closest {
                        sides[0].min(sides[1])
                    } else {
                        sides[0].max(sides[1])
                    };
                    [r; 2]
                }
                Extent::ClosestSide | Extent::FarthestSide => sides,
                _ if circle => [corner_dist(pick_corner(closest)); 2],
                _ => ellipse(pick_corner(closest), sides[0] / sides[1]),
            }
        }
    }
}

/// Skia `average_gradient_color`：未预乘颜色按区间面积加权。
fn average(stops: &[(f32, [f32; 4])]) -> [f32; 4] {
    let n = stops.len();
    if n == 1 {
        return stops[0].1;
    }
    let mut blend = [0f32; 4];
    for i in 0..n - 1 {
        let (c0, c1) = (stops[i].1, stops[i + 1].1);
        let p0 = stops[i].0.clamp(0., 1.);
        let p1 = stops[i + 1].0.clamp(p0, 1.);
        let w = p1 - p0;
        for ch in 0..4 {
            if i == 0 && p0 > 0. {
                blend[ch] += p0 * c0[ch];
            }
            if i == n - 2 && p1 < 1. {
                blend[ch] += (1. - p1) * c1[ch];
            }
            blend[ch] += 0.5 * w * (c1[ch] + c0[ch]);
        }
    }
    blend
}

fn near(a: f32, b: f32) -> bool {
    // WebCoreFloatNearlyEqual：相对 float epsilon。
    let eps = f32::EPSILON;
    if a == b {
        return true;
    }
    (a - b).abs() <= eps * a.abs().max(b.abs())
}

/// Blink `ReplaceColorHintsWithColorStops`：每个提示换成 9 个色标，颜色按
/// `powf(相对位置, logf(0.5) / logf(提示相对位置))` 在插值空间中混合（`Color::InterpolateColors`）。
/// 权重非有限时 Blink 跳过该色标的混色，保留 `GradientStop` 默认的透明黑。
fn replace_hints(entries: &mut Vec<Entry>, space: Space, hue: HueMethod) {
    let mut x = 1;
    while x + 1 < entries.len() {
        if entries[x].color.is_some() {
            x += 1;
            continue;
        }
        let offset_left = entries[x - 1].offset;
        let offset_right = entries[x + 1].offset;
        let offset = entries[x].offset;
        let left_dist = offset - offset_left;
        let right_dist = offset_right - offset;
        let total_dist = offset_right - offset_left;
        let (Some(left), Some(right)) = (entries[x - 1].color, entries[x + 1].color) else {
            x += 1;
            continue;
        };
        if near(left_dist, right_dist) {
            entries.remove(x);
            continue;
        }
        if near(left_dist, 0.) {
            entries[x].color = Some(right);
            x += 1;
            continue;
        }
        if near(right_dist, 0.) {
            entries[x].color = Some(left);
            x += 1;
            continue;
        }
        let mut offsets = [0f32; 9];
        if left_dist > right_dist {
            for (y, o) in offsets.iter_mut().take(7).enumerate() {
                *o = offset_left + left_dist * ((7. + y as f32) / 13.);
            }
            offsets[7] = offset + right_dist * (1. / 3.);
            offsets[8] = offset + right_dist * (2. / 3.);
        } else {
            offsets[0] = offset_left + left_dist * (1. / 3.);
            offsets[1] = offset_left + left_dist * (2. / 3.);
            for y in 0..7 {
                offsets[y + 2] = offset + right_dist * (y as f32 / 13.);
            }
        }
        let hint_relative = left_dist / total_dist;
        let new: Vec<Entry> = offsets
            .iter()
            .map(|&o| {
                let relative = (o - offset_left) / total_dist;
                // C 库调用：powf 走 glibc 移植；logf 不在移植范围内，走 libm。
                let weighting = super::super::glibc_mathf::powf(
                    relative,
                    libm::logf(0.5) / libm::logf(hint_relative),
                );
                let color = if weighting.is_finite() {
                    Color::interpolate(space, Some(hue), left, right, weighting)
                } else {
                    Color::from_rgba8([0; 4])
                };
                Entry {
                    color: Some(color),
                    offset: o,
                }
            })
            .collect();
        entries.splice(x..=x, new);
        x += 9;
    }
}

/// Blink `ClampNegativeOffsets`：径向 pad 模式下负偏移截到 0，并在 0 处插值。
fn clamp_negative(entries: &mut [Entry], space: Space, hue: HueMethod) {
    let mut last_negative = 0f32;
    for i in 0..entries.len() {
        let current = entries[i].offset;
        if current >= 0. {
            if i > 0 {
                let ratio = -last_negative / (current - last_negative);
                if let (Some(a), Some(b)) = (entries[i - 1].color, entries[i].color) {
                    entries[i - 1].color = Some(Color::interpolate(space, Some(hue), a, b, ratio));
                }
            }
            break;
        }
        last_negative = current;
        entries[i].offset = 0.;
    }
}

impl Gradient {
    /// 在 `size`（图块尺寸，CSS px）中求值。`current` 为元素 color 的全精度值（currentColor）。
    pub(crate) fn resolve(&self, size: [f64; 2], current: Color) -> Resolved {
        let [w, h] = size.map(|v| v as f32);
        // 提示与负偏移截断用 CSS 层的空间（未写 `in` 时 srgb-legacy）；着色器的空间在色标
        // 定下来之后按 Blink `Gradient::ResolveSkInterpolation` 另求。
        let (space, hue) = css_interpolation(self.interpolation);
        let repeat = self.repeating;
        // 渐变线长度（线性）、横向半径（径向）；圆锥以整圈为 1。
        let mut geometry;
        let length: f32;
        match &self.kind {
            Kind::Linear(dir) => {
                let angle = match *dir {
                    LinearDir::Angle(a) => a as f32,
                    LinearDir::Corner(x, y) => {
                        let rise = if y > 0. { -w } else { w };
                        let run = if x < 0. { -h } else { h };
                        90. - libm::atan2f(rise, run).to_degrees()
                    }
                };
                let (p0, p1) = end_points(angle, w, h);
                length = hypot32(p1[0] - p0[0], p1[1] - p0[1]);
                geometry = Geometry::Linear { p0, p1 };
            }
            Kind::Radial { circle, size, at } => {
                let center = [
                    at.x.resolve(f64::from(w)) as f32,
                    at.y.resolve(f64::from(h)) as f32,
                ];
                let [rx, ry] = radii(*circle, size, center, w, h);
                // `!(r > 0)`：NaN 也算退化。
                let positive = |r: f32| r.partial_cmp(&0.) == Some(std::cmp::Ordering::Greater);
                let degenerate = !positive(rx) || !positive(ry);
                length = if degenerate { 0. } else { rx };
                geometry = Geometry::Radial {
                    center,
                    r0: 0.,
                    r1: length,
                    aspect: if degenerate { 1. } else { rx / ry },
                };
            }
            Kind::Conic { from, at } => {
                let center = [
                    at.x.resolve(f64::from(w)) as f32,
                    at.y.resolve(f64::from(h)) as f32,
                ];
                length = 1.;
                geometry = Geometry::Conic {
                    center,
                    rotation: *from as f32 - 90.,
                    start: 0.,
                    end: 360.,
                };
            }
        }

        // 色标定位。
        let color_count = self
            .items
            .iter()
            .filter(|i| matches!(i, Item::Stop(..)))
            .count();
        let mut entries: Vec<Entry> = Vec::with_capacity(self.items.len());
        let mut specified: Vec<bool> = Vec::with_capacity(self.items.len());
        let mut seen_colors = 0;
        for item in &self.items {
            let (color, pos) = match item {
                Item::Stop(c, p) => {
                    seen_colors += 1;
                    (Some(c.resolve_exact(current)), p.as_ref())
                }
                Item::Hint(p) => (None, Some(p)),
            };
            let offset = pos.map(|p| match p {
                StopPos::Angle(deg) => (*deg / 360.) as f32,
                StopPos::Length(super::super::LengthPercentage::Percent(v)) => (*v / 100.) as f32,
                StopPos::Length(l) => {
                    let px = l.resolve(Some(f64::from(length))) as f32;
                    if length > 0. {
                        px / length
                    } else {
                        0.
                    }
                }
            });
            let (offset, is_specified) = match offset {
                Some(o) => (o, true),
                None if seen_colors == 1 && color.is_some() => (0., true),
                None if seen_colors == color_count && color.is_some() => (1., true),
                None => (0., false),
            };
            entries.push(Entry { color, offset });
            specified.push(is_specified);
        }
        // 单调化：不得小于此前任何已定位色标。
        let mut max = f32::NEG_INFINITY;
        for (e, s) in entries.iter_mut().zip(&specified) {
            if *s {
                e.offset = e.offset.max(max);
                max = e.offset;
            }
        }
        // 未定位的连续色标在前后已定位色标之间等距分布。
        let mut i = 0;
        while i < entries.len() {
            if specified[i] {
                i += 1;
                continue;
            }
            let start = i - 1;
            let mut end = i;
            while !specified[end] {
                end += 1;
            }
            // Blink：`delta = (next - last) / (run 长度 + 1)`，第 m 个为 `last + m * delta`。
            let (a, b) = (entries[start].offset, entries[end].offset);
            let delta = (b - a) / (end - start) as f32;
            for (k, e) in entries.iter_mut().enumerate().take(end).skip(i) {
                e.offset = a + (k - start) as f32 * delta;
            }
            i = end;
        }
        replace_hints(&mut entries, space, hue);
        let mut entries: Vec<Entry> = entries.into_iter().filter(|e| e.color.is_some()).collect();

        let interpolation = |list: &[Entry]| {
            shader_interpolation(
                self.interpolation,
                list.iter().filter_map(|e| e.color.as_ref()),
            )
        };
        // Blink `Gradient::FillSkiaStops`：换到着色器的插值空间并补齐 `none` 分量。
        let skia_stops = |list: &[Entry], repeat: bool| -> Stops {
            let (space, hue) = interpolation(list);
            let stops: Vec<(f32, Color)> = list
                .iter()
                .filter_map(|e| e.color.map(|c| (e.offset, c)))
                .collect();
            let (pos, colors) = fill_skia_stops(&stops, space);
            Stops {
                pos,
                colors,
                space: SkSpace::from_css(space),
                hue,
                repeat,
            }
        };
        let finish = |geometry: Geometry, list: &[Entry]| Resolved {
            geometry,
            stops: skia_stops(list, repeat),
        };
        // 单色：`use_average` 为真取 Skia 的平均色（repeat），否则取末色。
        let solid = |list: &[Entry], use_average: bool| {
            let stops = skia_stops(list, false);
            let pairs: Vec<(f32, [f32; 4])> = stops
                .pos
                .iter()
                .copied()
                .zip(stops.colors.iter().copied())
                .collect();
            Resolved {
                geometry: Geometry::Solid,
                stops: Stops {
                    pos: vec![0.],
                    colors: vec![if use_average {
                        average(&pairs)
                    } else {
                        pairs.last().map_or([0.; 4], |p| p.1)
                    }],
                    ..stops
                },
            }
        };

        if matches!(geometry, Geometry::Radial { .. }) && !repeat {
            clamp_negative(&mut entries, space, hue);
        }
        let first = entries.first().map_or(0., |e| e.offset);
        let last = entries.last().map_or(0., |e| e.offset);
        let needs_normalization = entries.len() > 1 && (repeat || first < 0. || last > 1.);
        if needs_normalization {
            let span = (last - first).clamp(0., f32::MAX);
            if span.abs() < f32::EPSILON {
                // 色标全部重合：repeating 取末色（Blink），否则保留首尾两色的硬切换。
                let clamped = first.clamp(0., 1.);
                let mut list = Vec::new();
                if !repeat {
                    list.push(Entry {
                        offset: clamped,
                        ..entries[0]
                    });
                }
                list.push(Entry {
                    offset: clamped,
                    ..*entries.last().unwrap()
                });
                if repeat {
                    return solid(&list, false);
                }
                return finish(geometry, &list);
            }
            for e in &mut entries {
                e.offset = (e.offset - first) / span;
            }
            match &mut geometry {
                Geometry::Linear { p0, p1 } => {
                    let d = [p1[0] - p0[0], p1[1] - p0[1]];
                    let start = *p0;
                    *p0 = [start[0] + first * d[0], start[1] + first * d[1]];
                    *p1 = [start[0] + last * d[0], start[1] + last * d[1]];
                }
                Geometry::Radial { r0, r1, .. } => {
                    let range = *r1 - *r0;
                    let mut a = *r0 + first * range;
                    let mut b = *r0 + last * range;
                    if a < 0. {
                        let span = b - a;
                        let shift = span * libm::ceilf(-a / span);
                        a += shift;
                        b += shift;
                    }
                    *r0 = a;
                    *r1 = b;
                }
                Geometry::Conic { start, end, .. } => {
                    *start = first * 360.;
                    *end = last * 360.;
                }
                Geometry::Solid => {}
            }
        }

        // Skia 的退化渐变：clamp 取末色，repeat 取平均色。
        let degenerate = match &geometry {
            Geometry::Linear { p0, p1 } => p0 == p1,
            Geometry::Radial { r0, r1, .. } => {
                (*r1 - *r0).partial_cmp(&0.) != Some(std::cmp::Ordering::Greater)
            }
            Geometry::Conic { start, end, .. } => (end - start).abs() <= 1. / 4096.,
            Geometry::Solid => true,
        };
        if degenerate {
            if let (
                Geometry::Conic {
                    end,
                    center,
                    rotation,
                    ..
                },
                false,
            ) = (&geometry, repeat)
            {
                // 起止角重合且为正：0 到该角取首色，之后硬切换为末色。
                if *end > 1. / 4096. {
                    let Stops {
                        colors, space, hue, ..
                    } = skia_stops(&entries, false);
                    let s = (*end / 360.).clamp(0., 1.);
                    let (c0, c1) = (colors[0], colors[colors.len() - 1]);
                    return Resolved {
                        geometry: Geometry::Conic {
                            center: *center,
                            rotation: *rotation,
                            start: 0.,
                            end: 360.,
                        },
                        stops: Stops {
                            pos: vec![0., s, s, 1.],
                            colors: vec![c0, c0, c1, c1],
                            space,
                            hue,
                            repeat: false,
                        },
                    };
                }
            }
            return solid(&entries, repeat);
        }
        finish(geometry, &entries)
    }
}

/// Skia `xy_to_unit_angle`：七次多项式近似 atan，结果为 [0, 1) 圈。
fn unit_angle(x: f32, y: f32) -> f32 {
    let (xa, ya) = (x.abs(), y.abs());
    let slope = xa.min(ya) / xa.max(ya);
    let s = slope * slope;
    let mut phi =
        slope * (0.159_121_17 + s * (-5.185_397e-2 + s * (2.476_102e-2 + s * (-7.054_738_2e-3))));
    if xa < ya {
        phi = 0.25 - phi;
    }
    if x < 0. {
        phi = 0.5 - phi;
    }
    if y < 0. {
        phi = 1. - phi;
    }
    if phi.is_nan() {
        0.
    } else {
        phi
    }
}

impl Geometry {
    /// 图块局部坐标（CSS px，相对图块原点）处的 t。
    pub(crate) fn t(&self, x: f64, y: f64) -> f32 {
        match *self {
            Self::Linear { p0, p1 } => {
                let d = [f64::from(p1[0] - p0[0]), f64::from(p1[1] - p0[1])];
                let len2 = d[0] * d[0] + d[1] * d[1];
                (((x - f64::from(p0[0])) * d[0] + (y - f64::from(p0[1])) * d[1]) / len2) as f32
            }
            Self::Radial {
                center,
                r0,
                r1,
                aspect,
            } => {
                let dx = (x - f64::from(center[0])) as f32;
                let dy = (y - f64::from(center[1])) as f32 * aspect;
                if r0 == 0. {
                    let inv = 1. / r1;
                    let (ux, uy) = (dx * inv, dy * inv);
                    libm::sqrtf(ux * ux + uy * uy)
                } else {
                    let scale = 1. / (r1 - r0);
                    let (ux, uy) = (dx * scale, dy * scale);
                    libm::sqrtf(ux * ux + uy * uy) - r0 * scale
                }
            }
            Self::Conic {
                center,
                rotation,
                start,
                end,
            } => {
                let (sin, cos) = libm::sincosf(-rotation.to_radians());
                let (dx, dy) = (
                    (x - f64::from(center[0])) as f32,
                    (y - f64::from(center[1])) as f32,
                );
                let phi = unit_angle(dx * cos - dy * sin, dx * sin + dy * cos);
                let scale = 360. / (end - start);
                let bias = -start / 360.;
                phi * scale + bias * scale
            }
            Self::Solid => 0.,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::syntax::Gradient;
    use super::*;
    use crate::style::LengthContext;

    fn transparent() -> Color {
        Color::from_rgba8([0; 4])
    }

    fn g(css: &str) -> Gradient {
        Gradient::parse(
            css,
            LengthContext {
                em: 16.,
                root_fs: 16.,
                viewport_w: 200.,
                viewport_h: 100.,
                percent_base: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn missing_positions_are_spread_and_clamped() {
        let r = g("linear-gradient(to right, red 10px, green, blue 70%, black 50%)")
            .resolve([100., 50.], transparent());
        let expected = [0.1, 0.4, 0.7, 0.7];
        assert_eq!(r.stops.pos.len(), 4);
        for (a, b) in r.stops.pos.iter().zip(expected) {
            assert!((a - b).abs() < 1e-6, "{:?}", r.stops.pos);
        }
        assert_eq!(r.stops.pos[2], r.stops.pos[3]);
    }

    #[test]
    fn current_color_decides_the_default_space_with_its_full_value() {
        let grad = g("linear-gradient(currentColor, red)");
        let blue = Color::from_rgba8([0, 0, 255, 255]);
        assert_eq!(grad.resolve([10., 100.], blue).stops.space, SkSpace::Srgb);
        let oklch = Color::from_space(Space::Oklch, [Some(0.5), Some(0.1), Some(20.)], Some(1.));
        assert_eq!(grad.resolve([10., 100.], oklch).stops.space, SkSpace::Oklab);
    }

    #[test]
    fn hints_without_in_mix_in_srgb_legacy() {
        // Blink：提示的混色在 `kNone` 时用 srgb-legacy；色标仍有现代颜色，着色器用 oklab。
        let r =
            g("linear-gradient(oklab(0.5 0.1 0), 25%, red)").resolve([10., 100.], transparent());
        assert_eq!(r.stops.pos.len(), 11);
        assert_eq!(r.stops.space, SkSpace::Oklab);
        let a = Color::from_space(Space::Oklab, [Some(0.5), Some(0.1), Some(0.)], Some(1.));
        let b = Color::from_rgba8([255, 0, 0, 255]);
        let hint = |space| {
            let o = r.stops.pos[1];
            let w = crate::style::glibc_mathf::powf(o, libm::logf(0.5) / libm::logf(0.25));
            Color::interpolate(space, Some(HueMethod::Shorter), a, b, w)
        };
        let mut expected = hint(Space::SrgbLegacy);
        expected.convert_for_interpolation(Space::Oklab);
        assert_eq!(r.stops.colors[1], expected.to_gradient_stop());
        assert_ne!(hint(Space::Oklab).to_gradient_stop(), r.stops.colors[1]);
    }

    #[test]
    fn hint_becomes_nine_stops() {
        let r = g("linear-gradient(red, 25%, blue)").resolve([10., 100.], transparent());
        assert_eq!(r.stops.pos.len(), 11);
    }

    #[test]
    fn repeating_linear_normalizes_the_gradient_line() {
        let r =
            g("repeating-linear-gradient(red 10px, blue 30px)").resolve([10., 100.], transparent());
        assert_eq!(r.stops.pos, vec![0., 1.]);
        let Geometry::Linear { p0, p1 } = r.geometry else {
            panic!()
        };
        assert!((p0[1] - 10.).abs() < 1e-4 && (p1[1] - 30.).abs() < 1e-4);
        assert!((r.geometry.t(0., 40.) - 1.5).abs() < 1e-4);
    }

    #[test]
    fn corner_angle_meets_the_other_corners() {
        let (p0, p1) = end_points(45., 100., 100.);
        assert!((p0[0] - 0.).abs() < 1e-3 && (p0[1] - 100.).abs() < 1e-3);
        assert!((p1[0] - 100.).abs() < 1e-3 && (p1[1] - 0.).abs() < 1e-3);
    }

    #[test]
    fn conic_starts_upwards_and_turns_clockwise() {
        let r = g("conic-gradient(red, blue)").resolve([100., 100.], transparent());
        assert!(r.geometry.t(50., 0.).abs() < 1e-3);
        assert!((r.geometry.t(100., 50.) - 0.25).abs() < 1e-3);
        assert!((r.geometry.t(50., 100.) - 0.5).abs() < 1e-3);
    }

    #[test]
    fn radial_farthest_corner_reaches_the_corner() {
        let r = g("radial-gradient(circle, red, blue)").resolve([60., 80.], transparent());
        assert!((r.geometry.t(0., 0.) - 1.).abs() < 1e-5);
        let zero = g("radial-gradient(circle 0px, red, blue)").resolve([60., 80.], transparent());
        assert_eq!(zero.geometry, Geometry::Solid);
        assert_eq!(zero.stops.colors[0], [0., 0., 1., 1.]);
    }
}
