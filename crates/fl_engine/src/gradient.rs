//! 线性渐变在最终定位后按设备像素采样，沿用 fl-display/1 的内嵌图片资源。
//! 颜色停止点规则见 CSS Images 3 §3.4，透明通道按预乘 sRGB 插值。
use super::{
    parse_length_percentage, split_top_level, split_top_level_ws, CascadedColor, ComputedStyle,
    LengthContext, LengthPercentage,
};
use crate::{
    fragments::Rect,
    frame::{Radii, Scene},
    images::MAX_PIXELS,
};
use tiny_skia::Pixmap;
#[cfg(all(windows, feature = "windows-skia"))]
#[path = "gradient_native.rs"]
mod native;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gradient {
    direction: Direction,
    stops: Vec<(CascadedColor, Option<LengthPercentage>)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Direction {
    Angle(f64),
    Corner(f64, f64),
}

fn direction(s: &str) -> Option<Direction> {
    let s = s.trim().to_ascii_lowercase();
    if s == "0" {
        return Some(Direction::Angle(0.));
    }
    if let Some(tail) = s.strip_prefix("to ") {
        let (mut x, mut y) = (0., 0.);
        for side in tail.split_ascii_whitespace() {
            match side {
                "left" if x == 0. => x = -1.,
                "right" if x == 0. => x = 1.,
                "top" if y == 0. => y = -1.,
                "bottom" if y == 0. => y = 1.,
                _ => return None,
            }
        }
        return Some(match (x, y) {
            (0., 1.) => Direction::Angle(180.),
            (0., -1.) => Direction::Angle(0.),
            (1., 0.) => Direction::Angle(90.),
            (-1., 0.) => Direction::Angle(270.),
            _ => Direction::Corner(x, y),
        });
    }
    for (unit, scale) in [
        ("deg", 1.),
        ("grad", 0.9),
        ("turn", 360.),
        ("rad", 180. / std::f64::consts::PI),
    ] {
        if let Some(n) = s.strip_suffix(unit) {
            let v = n.parse::<f64>().ok()? * scale;
            return v
                .is_finite()
                .then_some(Direction::Angle(v.rem_euclid(360.)));
        }
    }
    None
}

impl Gradient {
    /// 作为 `<image>` 用在背景以外的属性（如 `shape-outside`）时的解析入口。
    pub(crate) fn parse_image(raw: &str, ctx: LengthContext) -> Option<Self> {
        Self::parse(raw, ctx)
    }

    /// 在 `width × height` 的 CSS px 图像上按像素中心求各像素的 alpha（0–255，行优先）。
    /// 几何与绘制路径相同：渐变线过图像中心，长度为方向向量在图像上的投影。
    /// 供 `shape-outside: <gradient>` 按 alpha 阈值取形状（Blink 先把生成图片绘制成位图再扫描）。
    pub(crate) fn alpha_raster(&self, current: [u8; 4], width: u32, height: u32) -> Vec<u8> {
        let (w, h) = (f64::from(width), f64::from(height));
        let mut out = Vec::with_capacity(width as usize * height as usize);
        if width == 0 || height == 0 {
            return out;
        }
        let (dx, dy) = match self.direction {
            Direction::Angle(degrees) => {
                let (sin, cos) = libm::sincos(degrees.to_radians());
                (sin, -cos)
            }
            Direction::Corner(a, b) => {
                let n = libm::hypot(a * h, b * w);
                (a * h / n, b * w / n)
            }
        };
        let length = dx.abs() * w + dy.abs() * h;
        let ramp = self.ramp(current, length);
        for y in 0..height {
            let v = f64::from(y) + 0.5;
            for x in 0..width {
                let u = f64::from(x) + 0.5;
                let t = length * 0.5 + (u - w * 0.5) * dx + (v - h * 0.5) * dy;
                out.push(sample(&ramp, t)[3].round().clamp(0., 255.) as u8);
            }
        }
        out
    }

    fn parse(raw: &str, ctx: LengthContext) -> Option<Self> {
        let (name, args) = raw.split_once('(')?;
        if !name.eq_ignore_ascii_case("linear-gradient") {
            return None;
        }
        let parts = split_top_level(args.strip_suffix(')')?, b',');
        let dir = direction(parts.first()?);
        let mut stops = Vec::new();
        let colors = &parts[usize::from(dir.is_some())..];
        if colors.len() < 2 {
            return None;
        }
        for part in colors {
            let fields = split_top_level_ws(part);
            let color = CascadedColor::parse(fields.first()?)?;
            match fields.len() {
                1 => stops.push((color, None)),
                2 | 3 => {
                    for field in &fields[1..] {
                        stops.push((color, Some(parse_length_percentage(field, ctx)?)));
                    }
                }
                _ => return None,
            }
        }
        Some(Self {
            direction: dir.unwrap_or(Direction::Angle(180.)),
            stops,
        })
    }

    fn ramp(&self, current: [u8; 4], size: f64) -> Vec<(f64, [f64; 4])> {
        let mut out = Vec::with_capacity(self.stops.len());
        let mut anchor = 0;
        for (i, (color, pos)) in self.stops.iter().enumerate() {
            let [r, g, b, a] = color.resolve(current).map(f64::from);
            let alpha = a / 255.;
            out.push((0., [r * alpha, g * alpha, b * alpha, a]));
            let offset = match pos {
                Some(p) => p.resolve(Some(size)),
                None if i == 0 => 0.,
                None if i + 1 == self.stops.len() => size,
                None => continue,
            };
            if i == 0 {
                out[0].0 = offset;
                continue;
            }
            let start = out[anchor].0;
            let step = (offset - start).max(0.) / (i - anchor) as f64;
            for (k, stop) in out[anchor + 1..=i].iter_mut().enumerate() {
                stop.0 = start + step * (k + 1) as f64;
            }
            anchor = i;
        }
        out
    }
}

pub(super) fn apply(
    style: &mut ComputedStyle,
    parent: &ComputedStyle,
    key: &str,
    val: &str,
    ctx: LengthContext,
) -> bool {
    if !matches!(key, "background-image" | "background") {
        return false;
    }
    let mut fill = None;
    let image = match val.to_ascii_lowercase().as_str() {
        "inherit" => parent.gradient.clone(),
        "initial" | "none" | "unset" => None,
        _ => {
            let mut gradient = None;
            for part in split_top_level_ws(val) {
                if let Some(g) = Gradient::parse(part, ctx) {
                    if gradient.is_some() {
                        return true;
                    }
                    gradient = Some(g);
                } else if key == "background" && fill.is_none() {
                    let Some(c) = CascadedColor::parse(part) else {
                        return false;
                    };
                    fill = Some(c);
                } else {
                    return false;
                }
            }
            gradient
        }
    };
    style.gradient = image;
    if key == "background" {
        style.background_paint = if val.eq_ignore_ascii_case("inherit") {
            parent.background_paint
        } else {
            fill.unwrap_or(CascadedColor::Absolute([0; 4]))
        };
    }
    true
}

#[path = "gradient_noise.rs"]
mod noise;
use noise::dither;

// Chromium CPU 合成器按 256 像素的光栅块绘制，块的两边各保留 1 像素采样边缘。
// 抖动以光栅块为原点。独立重复的背景图先栅格化，抖动以图像自身为原点。
// https://github.com/chromium/chromium/blob/main/cc/base/tiling_data.cc
fn raster_coordinate(p: u32) -> u32 {
    const EDGE: u32 = 1;
    const STRIDE: u32 = 256 - 2 * EDGE;
    p - p.saturating_sub(EDGE) / STRIDE * STRIDE
}
/// 可重复的背景先光栅化为独立图像，再按像素中心双线性取样。
/// Skia 的图片着色器按面积限制中间缓冲区，保留宽高比。
/// https://github.com/google/skia/blob/main/src/shaders/SkPictureShader.cpp
struct Tile {
    width: usize,
    height: usize,
    texels: Vec<[u8; 4]>,
}

impl Tile {
    fn new(size: [f64; 2], dpr: f64, draw: impl Fn(f64, f64) -> [f64; 4]) -> Result<Self, String> {
        let [w, h] = size;
        let [pw, ph] = size.map(|s| (s * dpr) as f32);
        let scale = (2048. / (pw * ph).sqrt()).min(1.);
        let width = (pw * scale).ceil() as usize;
        let height = (ph * scale).ceil() as usize;
        let area = width
            .checked_mul(height)
            .filter(|&s| s > 0 && s as u64 <= MAX_PIXELS)
            .ok_or("渐变图块大小无效")?;
        let mut texels = Vec::with_capacity(area);
        for y in 0..height {
            let v = (y as f64 + 0.5) * h / height as f64;
            for x in 0..width {
                let u = (x as f64 + 0.5) * w / width as f64;
                let rgba = draw(u, v);
                let noise = dither(x as u32, y as u32);
                let a = rgba[3].round_ties_even() as u8;
                let rgb = |c: f64| ((c + noise).round_ties_even() as u8).min(a);
                texels.push([rgb(rgba[0]), rgb(rgba[1]), rgb(rgba[2]), a]);
            }
        }
        Ok(Self {
            width,
            height,
            texels,
        })
    }

    fn axis(t: f64, n: usize) -> (usize, usize, f64) {
        let p = t.rem_euclid(1.) * n as f64 - 0.5;
        let i = (p.floor() as isize).rem_euclid(n as isize) as usize;
        (i, (i + 1) % n, p - p.floor())
    }

    fn at(&self, u: f64, v: f64) -> [f64; 4] {
        let (x0, x1, wx) = Self::axis(u, self.width);
        let (y0, y1, wy) = Self::axis(v, self.height);
        let mix = |x: f64, y: f64, t: f64| x + (y - x) * t;
        std::array::from_fn(|ch| {
            let point = |x: usize, y: usize| f64::from(self.texels[y * self.width + x][ch]);
            let top = mix(point(x0, y0), point(x1, y0), wx);
            let bottom = mix(point(x0, y1), point(x1, y1), wx);
            mix(top, bottom, wy).round_ties_even()
        })
    }
}

fn sample(ramp: &[(f64, [f64; 4])], t: f64) -> [f64; 4] {
    let end = ramp.partition_point(|s| s.0 <= t);
    if end == 0 {
        return ramp[0].1;
    }
    let (start, a) = ramp[end - 1];
    if end == ramp.len() {
        return a;
    }
    let (stop, b) = ramp[end];
    let k = (t - start) / (stop - start);
    std::array::from_fn(|i| a[i] + k * (b[i] - a[i]))
}

/// 单一圆角背景不经过中间透明位图，用已有 SVG 图片格式携带色标和曲线。
/// 这里只生成纯数字与固定标签，保留原有帧协议与跨端解码方式。
fn vector_gradient(
    grad: &Gradient,
    rect: Rect,
    radii: Radii,
    current: [u8; 4],
    inset: f64,
    repeat: bool,
) -> Option<String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use std::fmt::Write;
    if rect.width <= 0.
        || rect.height <= 0.
        || radii != [radii[0]; 4]
        || grad.stops.len() > 256
        || grad.direction != Direction::Angle(180.)
    {
        return None;
    }
    let [rx, ry] = radii[0];
    let (w, h) = (rect.width, rect.height);
    let h1 = h - inset * 2.;
    let w1 = w - inset * 2.;
    if h1 <= 0. || w1 <= 0. {
        return None;
    }
    let ramp = grad.ramp(current, h1);
    if ramp
        .iter()
        .any(|(t, c)| !(0. ..=h1).contains(t) || c[3] != 255.)
        || ramp.windows(2).any(|p| p[0].0 >= p[1].0)
    {
        return None;
    }
    let spread = if repeat { "repeat" } else { "pad" };
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w1}" height="{h1}"><defs><linearGradient id="g" gradientUnits="userSpaceOnUse" spreadMethod="{spread}" x1="0" y1="0" x2="0" y2="{h1}">"#
    );
    for (t, [r, g, b, _]) in ramp {
        write!(
            &mut svg,
            r#"<stop offset="{}" stop-color="rgb({r},{g},{b})"/>"#,
            t / h1
        )
        .ok()?;
    }
    let corners = if rx <= 0. || ry <= 0. {
        String::new()
    } else {
        format!(r#" rx="{rx}" ry="{ry}""#)
    };
    write!(&mut svg,r#"</linearGradient></defs><rect id="r" x="-{inset}" y="-{inset}" width="{w}" height="{h}"{corners} fill="url(#g)"/></svg>"#).ok()?;
    Some(format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(svg)
    ))
}

pub(crate) fn enqueue(
    scene: &mut Scene,
    style: &ComputedStyle,
    rect: Rect,
    radii: Radii,
    transformed: bool,
) {
    let Some(g) = style.gradient.clone() else {
        return;
    };
    let current = style.color;
    let [top, right, bottom, left] = style.border_width;
    // 由不透明边框遮盖的圆角在中线处结束，外缘不重复合成半透明像素。
    let trim = if style.border_width.iter().all(|v| *v > 0.)
        && style.border_colors().iter().all(|c| c[3] == 255)
    {
        style.border_width.map(|v| v * 0.5)
    } else {
        [0.; 4]
    };
    let radii = super::inset_radii(radii, trim);
    let outer = if transformed {
        rect
    } else {
        crate::frame::snapped(rect, 1.)
    };
    let needs_pattern = (rect.width > outer.width && left + right > 0.)
        || (rect.height > outer.height && top + bottom > 0.);
    // 仅在后端支持直接绘制渐变图元时走矢量路径；跨端帧使用与位置一致的有序抖动。
    let vector = match scene.mode {
        crate::frame::RasterMode::Portable => false,
        #[cfg(all(windows, feature = "windows-skia"))]
        crate::frame::RasterMode::Windows => true,
    };
    if vector && style.border_width == [top; 4] && trim == [top / 2.; 4] {
        let middle = Rect {
            x: outer.x + trim[3],
            y: outer.y + trim[0],
            width: outer.width - top,
            height: outer.height - top,
        };
        if let Some(uri) = vector_gradient(&g, middle, radii, current, top / 2., needs_pattern) {
            scene.image(
                &uri,
                Rect {
                    x: outer.x + left,
                    y: outer.y + top,
                    width: outer.width - left - right,
                    height: outer.height - top - bottom,
                },
            );
            return;
        }
    }
    scene.raster_with_mode(move |dpr, viewport, _mode| {
        // 背景定位区默认为 padding-box，裁剪区为 border-box。裁掉视口外区域时保留原渐变相位。
        let snap = |p: f64| if transformed { p } else { (p + 0.5).floor() };
        let x0 = snap(rect.x + left);
        let y0 = snap(rect.y + top);
        let w = snap(rect.x + rect.width - right) - x0;
        let h = snap(rect.y + rect.height - bottom) - y0;
        if !(w > 0. && h > 0.) {
            return Ok(None);
        }
        // 背景平铺的覆盖判定用未对齐的目标尺寸。当单张图不足以覆盖时，
        // 边框内的渐变使用独立图块，避免把屏幕坐标相位延伸到重复图像中。
        // https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/core/paint/box_painter_base.cc
        let tiled = (rect.width - left - right > w && left + right > 0.)
            || (rect.height - top - bottom > h && top + bottom > 0.);
        let [x, y] = [snap(rect.x), snap(rect.y)].map(|v| (v * dpr).floor().max(0.) as u32);
        let right = (snap(rect.x + rect.width).min(viewport[0]) * dpr).ceil() as u32;
        let bottom = (snap(rect.y + rect.height).min(viewport[1]) * dpr).ceil() as u32;
        if x >= right || y >= bottom {
            return Ok(None);
        }
        let [t0, r0, b0, l0] = trim;
        let [l, t, r, b] = [
            snap(rect.x) + l0,
            snap(rect.y) + t0,
            snap(rect.x + rect.width) - r0,
            snap(rect.y + rect.height) - b0,
        ];
        if r <= l || b <= t {
            return Ok(None);
        }
        let (iw, ih) = (right - x, bottom - y);
        if u64::from(iw) * u64::from(ih) > MAX_PIXELS {
            return Err("渐变超出像素预算".into());
        }
        let mut image = Pixmap::new(iw, ih).ok_or("渐变图片分配失败")?;
        let (dx, dy) = match g.direction {
            Direction::Angle(degrees) => {
                let (sin, cos) = libm::sincos(degrees.to_radians());
                (sin, -cos)
            }
            Direction::Corner(a, b) => {
                let n = libm::hypot(a * h, b * w);
                (a * h / n, b * w / n)
            }
        };
        let length = dx.abs() * w + dy.abs() * h;
        let ramp = g.ramp(current, length);
        #[cfg(all(windows, feature = "windows-skia"))]
        let native = matches!(_mode, crate::frame::RasterMode::Windows)
            && ramp.windows(2).all(|pair| pair[0].0 < pair[1].0)
            && w * dpr <= 16384.
            && h * dpr <= 16384.;
        #[cfg(all(windows, feature = "windows-skia"))]
        if native {
            native::paint(
                &mut image,
                native::Layer {
                    start: [x, y],
                    bounds: Rect {
                        x: l,
                        y: t,
                        width: r - l,
                        height: b - t,
                    },
                    radii,
                    tiled,
                },
                [x0 * dpr, y0 * dpr],
                [w, h],
                dpr,
                [dx, dy],
                &ramp,
            )?;
            return Ok(Some((
                Rect {
                    x: f64::from(x) / dpr,
                    y: f64::from(y) / dpr,
                    width: f64::from(iw) / dpr,
                    height: f64::from(ih) / dpr,
                },
                image,
            )));
        }
        let tile = if tiled {
            Some(Tile::new([w, h], dpr, |u, v| {
                sample(
                    &ramp,
                    length * 0.5 + (u - w * 0.5) * dx + (v - h * 0.5) * dy,
                )
            })?)
        } else {
            None
        };

        let phase_x: Vec<_> = (x..right).map(raster_coordinate).collect();
        let rounded = radii.iter().any(|&[u, v]| u > 0. && v > 0.);
        for (row, bytes) in image
            .data_mut()
            .chunks_exact_mut(iw as usize * 4)
            .enumerate()
        {
            let py = y + row as u32;
            let phase_y = raster_coordinate(py);
            let v = (f64::from(py) + 0.5) / dpr;
            let base = length * 0.5 + ((v - y0).rem_euclid(h) - h * 0.5) * dy;
            let flat = (dx.abs() < 1e-10).then(|| sample(&ramp, base));
            for (col, dst) in bytes.chunks_exact_mut(4).enumerate() {
                let px = x + col as u32;
                let u = (f64::from(px) + 0.5) / dpr;
                let mut coverage =
                    (0.5 + dpr * (u - l).min(r - u).min(v - t).min(b - v)).clamp(0., 1.);
                if rounded {
                    let (cx, cy, corner) = match (u < (l + r) * 0.5, v < (t + b) * 0.5) {
                        (true, true) => (u - l, v - t, 0),
                        (false, true) => (r - u, v - t, 1),
                        (false, false) => (r - u, b - v, 2),
                        (true, false) => (u - l, b - v, 3),
                    };
                    let [rx, ry] = radii[corner];
                    if rx > 0. && ry > 0. && cx < rx && cy < ry {
                        let distance = (libm::hypot(1. - cx / rx, 1. - cy / ry) - 1.) * rx.min(ry);
                        coverage = (0.5 - distance * dpr).clamp(0., 1.);
                    }
                }
                if let Some(pattern) = &tile {
                    let c = pattern.at((u - x0) / w, (v - y0) / h);
                    for (byte, value) in dst.iter_mut().zip(c) {
                        *byte = (value * coverage).round() as u8;
                    }
                    continue;
                }
                let c = flat.unwrap_or_else(|| {
                    sample(&ramp, base + ((u - x0).rem_euclid(w) - w * 0.5) * dx)
                });
                let noise = dither(phase_x[col], phase_y);
                dst[3] = (c[3] * coverage).round() as u8;
                for channel in 0..3 {
                    dst[channel] = (((c[channel] + noise) * coverage).round() as u8).min(dst[3]);
                }
            }
        }
        Ok(Some((
            Rect {
                x: f64::from(x) / dpr,
                y: f64::from(y) / dpr,
                width: f64::from(iw) / dpr,
                height: f64::from(ih) / dpr,
            },
            image,
        )))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn gradient(css: &str) -> Option<Gradient> {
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
    }
    #[test]
    fn cardinal_directions_match_their_angles() {
        for (side, angle) in [
            ("top", 0.),
            ("right", 90.),
            ("bottom", 180.),
            ("left", 270.),
        ] {
            assert_eq!(
                direction(&format!("to {side}")),
                Some(Direction::Angle(angle))
            );
        }
    }
    #[test]
    fn raster_edges_and_repeating_image_have_distinct_origins() {
        assert_eq!(
            [0, 254, 255, 508, 509].map(raster_coordinate),
            [0, 254, 1, 254, 1]
        );
        let tile = Tile::new([2., 1.], 1., |x, _| {
            if x < 1. {
                [0., 0., 0., 255.]
            } else {
                [255.; 4]
            }
        })
        .unwrap();
        assert_eq!(tile.at(0.25, 0.5), tile.at(1.25, 0.5));
        assert_eq!(tile.at(0., 0.5), [128., 128., 128., 255.]);
        assert_eq!(tile.at(-0.25, 0.5), [255.; 4]);
    }
    #[test]
    fn stops_use_positioning_area_and_share_missing_offsets() {
        let g =
            gradient("linear-gradient(to right, red 10px, green, blue 70%, currentColor)").unwrap();
        let r = g.ramp([5, 10, 15, 255], 100.);
        assert_eq!(
            r.iter().map(|(t, _)| *t).collect::<Vec<_>>(),
            [10., 40., 70., 100.]
        );
        assert_eq!(sample(&r, 120.), [5., 10., 15., 255.]);
        let flat = gradient("linear-gradient(white 0% 50%, black 25% 100%)")
            .unwrap()
            .ramp([0; 4], 32.);
        assert_eq!(sample(&flat, 15.)[0], 255.);
        assert_eq!(sample(&flat, 16.)[0], 0.);
    }
    #[test]
    fn interpolation_is_premultiplied_and_dither_has_no_bias() {
        let g = gradient("linear-gradient(0.5turn, rgba(255,0,0,0), blue)").unwrap();
        assert_eq!(sample(&g.ramp([0; 4], 16.), 8.), [0., 0., 127.5, 127.5]);
        let bias: f64 = (0..8).flat_map(|y| (0..8).map(move |x| dither(x, y))).sum();
        assert_eq!(bias, 0.);
        for bad in [
            "linear-gradient(red)",
            "linear-gradient(to top bottom, red,blue)",
            "linear-gradient(2px,red,black)",
            "linear-gradient(blue foo,red)",
        ] {
            assert!(gradient(bad).is_none(), "{bad}");
        }
    }
}
