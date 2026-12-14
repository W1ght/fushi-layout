//! 多色圆角实线边框。共用同一对内外轮廓，在两条边的交点斜接。
//! 参考 Blink BoxBorderPainter::PaintOneBorderSide / ClipBorderSidePolygon。
//! https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/box_border_painter.cc
use super::{ink, inset_radii, shape, skia_controls, Bounds, Canvas, Command, Radii, Rect};
use skia_safe::{ClipOp, PathBuilder};
#[path = "skia_arcs.rs"]
mod skia_arcs;
pub(super) use skia_arcs::{clip_contour, fill};

type Color = [u8; 4];
struct Ring {
    rect: Bounds,
    widths: [f64; 4],
    radii: Radii,
    colors: [Color; 4],
}

/// 等色缺边的圆角框仍有斜接，不能把没有画笔的一侧当作等宽描边。
pub(super) fn partial(
    canvas: &Canvas,
    dpr: f64,
    rect: Bounds,
    radii: Radii,
    widths: [f64; 4],
    color: Color,
) -> Result<(), String> {
    Ring {
        rect,
        radii,
        widths,
        colors: [color; 4],
    }
    .draw(canvas, dpr)
}

impl Ring {
    // fl-display/1 用依次裁剪的同形边框表示多色边。只在完整的四条边及裁剪带均匹配时合并。
    fn from_commands(commands: &[Command]) -> Option<Self> {
        let Command::Box {
            rect,
            radii,
            widths: Some(widths),
            ..
        } = commands.get(1)?
        else {
            return None;
        };
        let [t, r, b, l] = *widths;
        let Bounds {
            x,
            y,
            width: w,
            height: h,
        } = *rect;
        if w <= l + r
            || h <= t + b
            || widths.iter().any(|&v| v <= 0.)
            || radii.iter().flatten().any(|&v| v <= 0.)
        {
            return None;
        }
        let mut colors = [[0; 4]; 4];
        let bands = [
            [x, y, w, t],
            [x + w - r, y + t, r, h - t - b],
            [x, y + h - b, w, b],
            [x, y + t, l, h - t - b],
        ];
        for (i, [x, y, width, height]) in bands.into_iter().enumerate() {
            let [Command::Push {
                opacity,
                clip: Some(clip),
            }, Command::Box {
                rect: bounds,
                radii: corners,
                widths: Some(sides),
                color,
            }, Command::Pop] = commands.get(i * 3..i * 3 + 3)?
            else {
                return None;
            };
            if *opacity != 1.
                || clip.radii != [[0.; 2]; 4]
                || clip.rect
                    != (Bounds {
                        x,
                        y,
                        width,
                        height,
                    })
                || rect != bounds
                || radii != corners
                || widths != sides
                || color[3] != 255
            {
                return None;
            }
            colors[i] = *color;
        }
        Some(Self {
            rect: *rect,
            widths: *widths,
            radii: *radii,
            colors,
        })
    }

    fn draw(&self, canvas: &Canvas, dpr: f64) -> Result<(), String> {
        let [t, r, b, l] = self.widths;
        let Bounds {
            x,
            y,
            width: w,
            height: h,
        } = self.rect;
        let inner = Bounds {
            x: x + l,
            y: y + t,
            width: w - l - r,
            height: h - t - b,
        };
        let radii = inset_radii(self.radii, self.widths);
        let bounds = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32);
        let device = Rect::new(
            (x * dpr) as f32,
            (y * dpr) as f32,
            ((x + w) * dpr) as f32,
            ((y + h) * dpr) as f32,
        );
        skia_controls::paint(canvas, device, |canvas| {
            let save = canvas.save();
            canvas.scale((dpr as f32, dpr as f32));
            skia_arcs::clip(canvas, self.rect, self.radii, ClipOp::Intersect);
            skia_arcs::clip(canvas, inner, radii, ClipOp::Difference);
            for side in [0, 2, 1, 3] {
                if self.widths[side] <= 0. {
                    continue;
                }
                let local = canvas.save();
                self.clip_side(canvas, side, radii);
                let mut brush = ink(self.colors[side]);
                brush.set_anti_alias(true);
                canvas.draw_rect(bounds, &brush);
                canvas.restore_to_count(local);
            }
            canvas.restore_to_count(save);
        })
    }

    fn clip_side(&self, canvas: &Canvas, side: usize, inner: Radii) {
        let Bounds {
            x,
            y,
            width: w,
            height: h,
        } = self.rect;
        // 顺时针局部坐标，u 沿当前边，v 指向框内。
        let point = |[u, v]: [f64; 2]| {
            let (x, y) = match side {
                0 => (x + u, y + v),
                1 => (x + w - v, y + u),
                2 => (x + w - u, y + h - v),
                _ => (x + v, y + h - u),
            };
            (x as f32, y as f32)
        };
        let polygon = |points: [[f64; 2]; 4], aa: bool| {
            let mut path = PathBuilder::new();
            path.move_to(point(points[0]));
            for p in &points[1..] {
                path.line_to(point(*p));
            }
            canvas.clip_path(&path.detach(), None, aa);
        };
        let horizontal = side % 2 == 0;
        let length = if horizontal { w } else { h };
        let depth = if horizontal { h } else { w };
        let previous = (side + 3) % 4;
        let next = (side + 1) % 4;
        let t = self.widths[side];
        let (a, b) = (self.widths[previous], self.widths[next]);
        // 斜接线穿过内外矩形的对应顶点，延长到内弧两个端点间的连线。
        let extent = |corner: usize, m: f64| {
            let [rx, ry] = inner[corner];
            let (u, v) = if horizontal { (rx, ry) } else { (ry, rx) };
            if u <= 0. || v <= 0. {
                return t;
            }
            (t + t / (m / u + t / v)).min(depth - self.widths[(side + 2) % 4])
        };
        let v0 = extent(side, a);
        let v1 = extent(next, b);
        // 缺少相邻边时没有可共享的颜色，斜接线和异色交点一样需要抗锯齿。
        let soft0 = a == 0. || self.colors[previous] != self.colors[side];
        let soft1 = b == 0. || self.colors[next] != self.colors[side];
        if soft0 == soft1 {
            polygon(
                [
                    [0., 0.],
                    [a * v0 / t, v0],
                    [length - b * v1 / t, v1],
                    [length, 0.],
                ],
                soft0,
            );
        } else {
            // 同色角使用无缝硬裁剪，异色角使用抗锯齿裁剪。分别延伸半平面避免切除交界像素。
            let bleed = 0.1;
            let v = v0.max(v1);
            polygon(
                [
                    [-bleed, 0.],
                    [a * v / t - bleed, v],
                    [length, v],
                    [length, 0.],
                ],
                soft0,
            );
            polygon(
                [
                    [0., 0.],
                    [0., v],
                    [length - b * v / t + bleed, v],
                    [length + bleed, 0.],
                ],
                soft1,
            );
        }
    }
}

pub(super) fn draw(canvas: &Canvas, dpr: f64, commands: &[Command]) -> Result<bool, String> {
    let Some(ring) = Ring::from_commands(commands) else {
        return Ok(false);
    };
    ring.draw(canvas, dpr)?;
    Ok(true)
}
