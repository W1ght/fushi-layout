//! CPU 绘制端的 `push_transform` 分组：先在分组的局部坐标里把整组栅格化到透明画布，
//! 再按 3×3 射影矩阵逐像素逆映射、双线性采样预乘颜色，source-over 合成到当前画布。
//! 仿射与透视走同一条路径；超越函数不参与，结果全平台一致。
use fl_engine::{
    fonts::LoadedFont,
    fragments::Rect as Bounds,
    frame::{Clip, Command, PathVerb},
    transform3d::{projective_inverse, projective_mul, Projective},
};
use tiny_skia::Pixmap;

/// 一次绘制共享的资源与画布参数。
pub(crate) struct Target<'a> {
    pub images: &'a [String],
    pub faces: &'a [&'a LoadedFont],
    /// CSS px 的画布尺寸。
    pub viewport: [f64; 2],
    /// 每 CSS px 的画布像素数。
    pub dpr: f64,
}

/// 与 `index` 处的 `push_transform` 配对的 `pop` 下标。
pub(crate) fn group_end(commands: &[Command], index: usize) -> Result<usize, String> {
    let mut depth = 0usize;
    for (i, cmd) in commands.iter().enumerate().skip(index) {
        match cmd {
            Command::Push { .. }
            | Command::PushShadow { .. }
            | Command::PushPath { .. }
            | Command::PushOutside { .. }
            | Command::PushTransform { .. } => depth += 1,
            Command::Pop => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
    }
    Err("图层栈不平衡".into())
}

/// 单分组局部画布的像素上限。超过时降低栅格比例，不报错。
const MAX_GROUP_PIXELS: f64 = 16. * 1024. * 1024.;

fn union(acc: &mut Option<[f64; 4]>, [x0, y0, x1, y1]: [f64; 4]) {
    if ![x0, y0, x1, y1].iter().all(|v| v.is_finite()) {
        return;
    }
    *acc = Some(match *acc {
        None => [x0, y0, x1, y1],
        Some([a, b, c, d]) => [a.min(x0), b.min(y0), c.max(x1), d.max(y1)],
    });
}

fn rect_box(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.x + r.width, r.y + r.height]
}

fn map(m: &Projective, x: f64, y: f64) -> Option<[f64; 2]> {
    let w = m[6] * x + m[7] * y + m[8];
    (w > 0.).then(|| {
        [
            (m[0] * x + m[1] * y + m[2]) / w,
            (m[3] * x + m[4] * y + m[5]) / w,
        ]
    })
}

/// 分组内容在局部坐标中的范围。字形按字号的两倍外扩，覆盖上伸与下伸部分。
fn content_bounds(commands: &[Command]) -> Option<[f64; 4]> {
    let mut acc = None;
    let mut skip_to = 0;
    for (i, cmd) in commands.iter().enumerate() {
        if i < skip_to {
            continue;
        }
        match cmd {
            Command::Box { rect, .. } | Command::Image { rect, .. } => {
                union(&mut acc, rect_box(rect))
            }
            Command::GlyphRun {
                font_size, glyphs, ..
            } => {
                let pad = font_size.abs() * 2.;
                for g in glyphs {
                    union(&mut acc, [g.x - pad, g.y - pad, g.x + pad, g.y + pad]);
                }
            }
            Command::PushTransform { matrix } => {
                // 嵌套分组的范围经它自己的矩阵映射回本层。
                let end = group_end(commands, i).unwrap_or(commands.len() - 1);
                if let Some([x0, y0, x1, y1]) = content_bounds(&commands[i + 1..end]) {
                    let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
                    let mapped: Option<Vec<[f64; 2]>> =
                        corners.iter().map(|&[x, y]| map(matrix, x, y)).collect();
                    if let Some(points) = mapped {
                        for [x, y] in points {
                            union(&mut acc, [x, y, x, y]);
                        }
                    }
                }
                skip_to = end + 1;
            }
            Command::Stroke { rect, width, .. } => {
                let [x0, y0, x1, y1] = rect_box(rect);
                let pad = width.abs() / 2.;
                union(&mut acc, [x0 - pad, y0 - pad, x1 + pad, y1 + pad]);
            }
            Command::PushShadow { shadows } => {
                // 投影把层内内容按偏移平移并模糊外扩（σ = blur / 2，取 3σ）。
                let end = group_end(commands, i).unwrap_or(commands.len() - 1);
                if let Some([x0, y0, x1, y1]) = content_bounds(&commands[i + 1..end]) {
                    union(&mut acc, [x0, y0, x1, y1]);
                    for s in shadows {
                        let spread = s.blur.abs() * 1.5;
                        let [dx, dy] = s.offset;
                        union(
                            &mut acc,
                            [
                                x0 + dx - spread,
                                y0 + dy - spread,
                                x1 + dx + spread,
                                y1 + dy + spread,
                            ],
                        );
                    }
                }
                skip_to = end + 1;
            }
            Command::Push { .. }
            | Command::PushPath { .. }
            | Command::PushOutside { .. }
            | Command::Pop => {}
        }
    }
    acc
}

fn translation(dx: f64, dy: f64) -> Projective {
    [1., 0., dx, 0., 1., dy, 0., 0., 1.]
}

fn scaling(k: f64) -> Projective {
    [k, 0., 0., 0., k, 0., 0., 0., 1.]
}

/// 裁剪平移：带仿射的裁剪把平移并进仿射的常数项，局部圆角矩形不动。
fn shift_clip(c: &Clip, dx: f64, dy: f64) -> Clip {
    match c.transform {
        Some([a, b, cc, d, e, f]) => Clip {
            rect: c.rect,
            radii: c.radii,
            transform: Some([a, b, cc, d, e + dx, f + dy]),
        },
        None => Clip {
            rect: Bounds {
                x: c.rect.x + dx,
                y: c.rect.y + dy,
                ..c.rect
            },
            radii: c.radii,
            transform: None,
        },
    }
}

fn shift_verb(v: &PathVerb, dx: f64, dy: f64) -> PathVerb {
    let p = |[x, y]: [f64; 2]| [x + dx, y + dy];
    match *v {
        PathVerb::Move { to } => PathVerb::Move { to: p(to) },
        PathVerb::Line { to } => PathVerb::Line { to: p(to) },
        PathVerb::Quad { ctrl, to } => PathVerb::Quad {
            ctrl: p(ctrl),
            to: p(to),
        },
        PathVerb::Cubic { ctrl, to } => PathVerb::Cubic {
            ctrl: ctrl.map(p),
            to: p(to),
        },
        PathVerb::Close => PathVerb::Close,
    }
}

/// 把一条命令平移到以 `(dx, dy)` 为偏移的坐标系。
fn offset(cmd: &Command, dx: f64, dy: f64) -> Command {
    let shift = |r: &Bounds| Bounds {
        x: r.x + dx,
        y: r.y + dy,
        ..*r
    };
    match cmd {
        Command::Box {
            rect,
            radii,
            widths,
            color,
        } => Command::Box {
            rect: shift(rect),
            radii: *radii,
            widths: *widths,
            color: *color,
        },
        Command::Image { resource, rect } => Command::Image {
            resource: *resource,
            rect: shift(rect),
        },
        Command::GlyphRun {
            font,
            font_size,
            font_weight,
            color,
            linear,
            glyphs,
        } => Command::GlyphRun {
            font: *font,
            font_size: *font_size,
            font_weight: *font_weight,
            color: *color,
            linear: *linear,
            glyphs: glyphs
                .iter()
                .map(|g| {
                    let mut g = g.clone();
                    g.x += dx;
                    g.y += dy;
                    g
                })
                .collect(),
        },
        Command::Push { opacity, clip } => Command::Push {
            opacity: *opacity,
            clip: clip.as_ref().map(|c| shift_clip(c, dx, dy)),
        },
        Command::PushShadow { shadows } => Command::PushShadow {
            shadows: shadows.clone(),
        },
        Command::PushPath {
            fill_rule,
            path,
            antialias,
        } => Command::PushPath {
            fill_rule: *fill_rule,
            path: path.iter().map(|v| shift_verb(v, dx, dy)).collect(),
            antialias: *antialias,
        },
        Command::PushOutside { clip } => Command::PushOutside {
            clip: shift_clip(clip, dx, dy),
        },
        Command::Stroke {
            rect,
            radii,
            width,
            color,
            dash,
            round_cap,
        } => Command::Stroke {
            rect: shift(rect),
            radii: *radii,
            width: *width,
            color: *color,
            dash: *dash,
            round_cap: *round_cap,
        },
        // 嵌套分组的矩阵作用在外层局部坐标上：T(d)·M·T(-d)。
        Command::PushTransform { matrix } => Command::PushTransform {
            matrix: projective_mul(
                &projective_mul(&translation(dx, dy), matrix),
                &translation(-dx, -dy),
            ),
        },
        Command::Pop => Command::Pop,
    }
}

/// 线性部分的最大列长，用作局部栅格的放大倍数，避免放大后的内容发糊。
fn linear_scale(m: &Projective) -> f64 {
    let w = m[8].abs().max(1e-12);
    let col0 = (m[0] * m[0] + m[3] * m[3]).sqrt() / w;
    let col1 = (m[1] * m[1] + m[4] * m[4]).sqrt() / w;
    col0.max(col1).clamp(1., 4.)
}

/// 预乘 RGBA8 的双线性采样；画布外为透明。
fn sample(src: &Pixmap, u: f64, v: f64) -> [f64; 4] {
    let (w, h) = (i64::from(src.width()), i64::from(src.height()));
    let (u, v) = (u - 0.5, v - 0.5);
    let (x0, y0) = (u.floor(), v.floor());
    let (fx, fy) = (u - x0, v - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let data = src.data();
    let texel = |x: i64, y: i64| -> [f64; 4] {
        if x < 0 || y < 0 || x >= w || y >= h {
            return [0.; 4];
        }
        let i = ((y * w + x) * 4) as usize;
        [0, 1, 2, 3].map(|c| f64::from(data[i + c]))
    };
    let (a, b, c, d) = (
        texel(x0, y0),
        texel(x0 + 1, y0),
        texel(x0, y0 + 1),
        texel(x0 + 1, y0 + 1),
    );
    [0, 1, 2, 3]
        .map(|k| (a[k] * (1. - fx) + b[k] * fx) * (1. - fy) + (c[k] * (1. - fx) + d[k] * fx) * fy)
}

pub(crate) fn composite_group(
    surface: &mut Pixmap,
    commands: &[Command],
    matrix: &Projective,
    target: &Target<'_>,
) -> Result<(), String> {
    let Some([x0, y0, x1, y1]) = content_bounds(commands) else {
        return Ok(());
    };
    // 不可逆的矩阵不产生可见内容（CSS Transforms 1 §6）。
    let Some(inverse) = projective_inverse(matrix) else {
        return Ok(());
    };
    // 局部画布从内容范围外扩一个 CSS px，让双线性采样在边缘有透明过渡。
    let (ox, oy) = ((x0 - 1.).floor(), (y0 - 1.).floor());
    let (lw, lh) = ((x1 + 1.).ceil() - ox, (y1 + 1.).ceil() - oy);
    let mut k = target.dpr * linear_scale(matrix);
    let area = lw * lh * k * k;
    if area > MAX_GROUP_PIXELS {
        k *= (MAX_GROUP_PIXELS / area).sqrt();
    }
    if lw <= 0. || lh <= 0. || (lw * k).round() < 1. || (lh * k).round() < 1. {
        return Ok(());
    }
    let local: Vec<Command> = commands.iter().map(|c| offset(c, -ox, -oy)).collect();
    let layer = crate::painter::render(
        &local,
        &Target {
            images: target.images,
            faces: target.faces,
            viewport: [lw, lh],
            dpr: k,
        },
        None,
    )?;
    // 画布像素 → CSS px → 局部 CSS px → 局部画布像素。
    let to_layer = projective_mul(
        &projective_mul(&scaling(k), &translation(-ox, -oy)),
        &projective_mul(&inverse, &scaling(1. / target.dpr)),
    );
    // 目标范围：局部画布四角正向映射的包围盒；有角落在投影中心后方时扫描整张画布。
    let dpr = target.dpr;
    let corners = [[ox, oy], [ox + lw, oy], [ox + lw, oy + lh], [ox, oy + lh]];
    let (sw, sh) = (f64::from(surface.width()), f64::from(surface.height()));
    let mut range = [0., 0., sw, sh];
    if let Some(points) = corners
        .iter()
        .map(|&[x, y]| map(matrix, x, y))
        .collect::<Option<Vec<_>>>()
    {
        let xs = points.iter().map(|p| p[0] * dpr);
        let ys = points.iter().map(|p| p[1] * dpr);
        range = [
            xs.clone().fold(f64::INFINITY, f64::min).floor().max(0.),
            ys.clone().fold(f64::INFINITY, f64::min).floor().max(0.),
            xs.fold(f64::NEG_INFINITY, f64::max).ceil().min(sw),
            ys.fold(f64::NEG_INFINITY, f64::max).ceil().min(sh),
        ];
    }
    let width = surface.width() as usize;
    let data = surface.data_mut();
    let (px0, py0, px1, py1) = (
        range[0] as usize,
        range[1] as usize,
        range[2].max(0.) as usize,
        range[3].max(0.) as usize,
    );
    for py in py0..py1 {
        for px in px0..px1 {
            let Some([u, v]) = map(&to_layer, px as f64 + 0.5, py as f64 + 0.5) else {
                continue;
            };
            let s = sample(&layer, u, v);
            let alpha = s[3];
            if alpha <= 0. {
                continue;
            }
            let i = (py * width + px) * 4;
            let inverse_alpha = 1. - alpha / 255.;
            for c in 0..4 {
                let value = s[c] + f64::from(data[i + c]) * inverse_alpha;
                data[i + c] = value.round().clamp(0., 255.) as u8;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_engine::frame::{Frame, SCHEMA};

    fn frame(commands: Vec<Command>) -> Frame {
        Frame {
            schema: SCHEMA.into(),
            viewport: [20., 20.],
            dpr: 1.,
            fonts: Vec::new(),
            images: Vec::new(),
            commands,
        }
    }

    fn square(x: f64, y: f64, size: f64) -> Command {
        Command::Box {
            rect: Bounds {
                x,
                y,
                width: size,
                height: size,
            },
            radii: [[0.; 2]; 4],
            widths: None,
            color: [0, 0, 0, 255],
        }
    }

    #[test]
    fn translation_group_matches_direct_drawing() {
        let fonts = fl_engine::fonts::FontRegistry::new();
        let direct = crate::painter::draw(&frame(vec![square(6., 4., 8.)]), &fonts).unwrap();
        let grouped = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [1., 0., 4., 0., 1., 2., 0., 0., 1.],
                },
                square(2., 2., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(direct.data(), grouped.data());
    }

    #[test]
    fn singular_group_draws_nothing_and_unbalanced_group_errors() {
        let fonts = fl_engine::fonts::FontRegistry::new();
        let blank = crate::painter::draw(&frame(vec![]), &fonts).unwrap();
        let singular = crate::painter::draw(
            &frame(vec![
                Command::PushTransform {
                    matrix: [0., 0., 0., 0., 1., 0., 0., 0., 1.],
                },
                square(2., 2., 8.),
                Command::Pop,
            ]),
            &fonts,
        )
        .unwrap();
        assert_eq!(blank.data(), singular.data());
        assert!(crate::painter::draw(
            &frame(vec![Command::PushTransform {
                matrix: [1., 0., 0., 0., 1., 0., 0., 0., 1.],
            }]),
            &fonts,
        )
        .is_err());
    }
}
