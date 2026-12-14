//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::{
    layers,
    transform_raster::{self, Mode, Space},
};
use fl_engine::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{Clip, Command, Frame, SCHEMA},
    images::Image,
    transform3d::projective_mul,
};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use tiny_skia::{
    Color, FillRule, FilterQuality, Paint, PathBuilder, Pattern, Pixmap, Rect, SpreadMode,
    Transform,
};

#[derive(Default)]
struct Outline(PathBuilder);
impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        self.0.move_to(x, y)
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.0.line_to(x, y)
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.0.quad_to(x1, y1, x, y)
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.0.cubic_to(x1, y1, x2, y2, x, y)
    }
    fn close(&mut self) {
        self.0.close()
    }
}

fn paint([r, g, b, a]: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color_rgba8(r, g, b, a);
    paint
}

fn rect(surface: &mut Pixmap, dpr: f64, [x, y, w, h]: [f64; 4], color: [u8; 4], xf: Transform) {
    if xf.is_identity() && layers::fractional_rect(surface, dpr, [x, y, w, h], None, color, None) {
        return;
    }
    let px = |v: f64| (v * dpr) as f32;
    if let Some(r) = Rect::from_ltrb(px(x), px(y), px(x + w), px(y + h)) {
        surface.fill_rect(r, &paint(color), xf, None);
    }
}

/// 线性部分两列长度的较大者。只用平方根，保持逐字节一致。
fn column_scale(xf: Transform) -> f64 {
    let (a, b, c, d) = (
        f64::from(xf.sx),
        f64::from(xf.ky),
        f64::from(xf.kx),
        f64::from(xf.sy),
    );
    (a * a + b * b).sqrt().max((c * c + d * d).sqrt())
}

/// 变换分组里的图片：Blink `GraphicsContext::DrawImage` 在带矩阵的画布上 `drawImageRect`，
/// 填充抗锯齿开启。采样由局部（变换前）尺寸决定（`ComputeInterpolationQuality`）：
/// 原尺寸绘制得到 `kInterpolationNone`，随后被提升为 `kInterpolationLow`，即双线性。
/// 缩放的图片先按设备上的缩放栅格化到局部尺寸，再双线性映射，与无变换时的缩放路径一致。
fn transformed_image(
    surface: &mut Pixmap,
    dpr: f64,
    r: &Bounds,
    image: &Image,
    xf: Transform,
) -> Result<(), String> {
    let (w, h) = (r.width * dpr, r.height * dpr);
    if w.is_nan() || h.is_nan() || w <= 0. || h <= 0. {
        return Ok(());
    }
    let scale = column_scale(xf).max(f64::EPSILON);
    // CSS 尺寸恰为 PNG 固有尺寸时直接采样原图（Blink 判定用 float epsilon）。
    let integral = |v: f64| (v - v.round()).abs() < f64::from(f32::EPSILON);
    let natural = (integral(r.width) && integral(r.height))
        .then(|| image.native_png(r.width.round() as u32, r.height.round() as u32))
        .flatten();
    let owned;
    let bitmap = match natural {
        Some(bitmap) => bitmap,
        None => {
            let iw = ((w * scale).round() as u32).max(1);
            let ih = ((h * scale).round() as u32).max(1);
            owned = match image.native_png(iw, ih) {
                Some(bitmap) => bitmap.clone(),
                None => image.rasterize(iw, ih)?,
            };
            &owned
        }
    };
    let (x, y) = ((r.x * dpr) as f32, (r.y * dpr) as f32);
    let pattern = Transform::from_row(
        (w / f64::from(bitmap.width())) as f32,
        0.,
        0.,
        (h / f64::from(bitmap.height())) as f32,
        x,
        y,
    );
    let brush = Paint {
        shader: Pattern::new(
            bitmap.as_ref(),
            SpreadMode::Pad,
            FilterQuality::Bilinear,
            1.,
            pattern,
        ),
        anti_alias: true,
        ..Default::default()
    };
    if let Some(dest) = Rect::from_xywh(x, y, w as f32, h as f32) {
        surface.fill_rect(dest, &brush, xf, None);
    }
    Ok(())
}

fn bounds(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
}

/// 仅跳过完全透明的图元，不跨越变换、裁剪或分组边界。
pub(crate) fn next_cover(
    commands: &[Command],
    rect: &Bounds,
) -> Option<(usize, Option<[f64; 4]>, [u8; 4])> {
    let (index, cmd) = commands.iter().enumerate().find(|(_, cmd)| {
        !matches!(
            cmd,
            Command::GlyphRun {
                color: [_, _, _, 0],
                ..
            } | Command::Box {
                color: [_, _, _, 0],
                ..
            }
        )
    })?;
    let Command::Box {
        rect: cover,
        widths,
        color,
        radii,
    } = cmd
    else {
        return None;
    };
    (rect == cover && color[3] == 255 && *radii == [[0.; 2]; 4]).then_some((index, *widths, *color))
}

/// 同尺寸 PNG 无需插值；按预乘 RGBA8 做 source-over，保留低透明度阴影的整数覆盖率。
fn image_at(surface: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    let sx = x.saturating_neg().max(0) as usize;
    let sy = y.saturating_neg().max(0) as usize;
    let dx = x.max(0) as usize;
    let dy = y.max(0) as usize;
    let sw = src.width() as usize;
    let dw = surface.width() as usize;
    let width = sw.saturating_sub(sx).min(dw.saturating_sub(dx));
    let height = (src.height() as usize)
        .saturating_sub(sy)
        .min((surface.height() as usize).saturating_sub(dy));
    if width == 0 || height == 0 {
        return;
    }
    let data = surface.data_mut();
    for row in 0..height {
        let i = ((sy + row) * sw + sx) * 4;
        let j = ((dy + row) * dw + dx) * 4;
        let source = &src.data()[i..i + 4 * width];
        let target = &mut data[j..j + 4 * width];
        for (s, d) in source.chunks_exact(4).zip(target.chunks_exact_mut(4)) {
            match s[3] {
                0 => {}
                255 => d.copy_from_slice(s),
                alpha => {
                    let inverse = 256 - u16::from(alpha);
                    for c in 0..4 {
                        d[c] = s[c] + ((u16::from(d[c]) * inverse) >> 8) as u8;
                    }
                }
            }
        }
    }
}

pub(crate) fn draw(frame: &Frame, fonts: &FontRegistry) -> Result<Pixmap, String> {
    if frame.schema != SCHEMA {
        return Err("未知绘制协议".into());
    }
    let faces = frame
        .fonts
        .iter()
        .map(|key| {
            fonts
                .get(&key.family)
                .filter(|font| key.verify(font))
                .ok_or_else(|| format!("字体摘要或索引不符 {}", key.family))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let target = transform_raster::Target {
        images: &frame.images,
        faces: &faces,
        viewport: frame.viewport,
        dpr: frame.dpr,
    };
    render(&frame.commands, &target, Some(Color::WHITE))
}

/// 栈上的一层：`push` 建立的设备空间图层，或矢量绘制的 `push_transform` 进入前的空间。
enum Entry<'a> {
    Layer(Pixmap, f64, Option<&'a Clip>),
    Transform(Space),
}

/// 在一张画布上执行一段命令。顶层帧用白底；合成层分组在透明画布上按局部坐标绘制。
pub(crate) fn render(
    commands: &[Command],
    target: &transform_raster::Target<'_>,
    background: Option<Color>,
) -> Result<Pixmap, String> {
    let dpr = target.dpr;
    let w = (target.viewport[0] * dpr).round() as u32;
    let h = (target.viewport[1] * dpr).round() as u32;
    let pixels = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || pixels > 64 * 1024 * 1024 {
        return Err(format!("不可分配的画布尺寸 {w}×{h}"));
    }
    let blank = || Pixmap::new(w, h).ok_or("创建画布失败");
    let mut surface = blank()?;
    if let Some(color) = background {
        surface.fill(color);
    }
    let mut stack: Vec<Entry> = Vec::new();
    let mut space = Space::IDENTITY;
    let faces = target.faces;
    let mut consumed = None;
    let mut skip_to = 0;
    for (index, raw) in commands.iter().enumerate() {
        if consumed == Some(index) || index < skip_to {
            continue;
        }
        // 轴对齐的正缩放与平移直接改写命令坐标；旋转、斜切把矩阵交给光栅器。
        let mode = space.mode(dpr);
        let mapped;
        let (item, xf) = match mode {
            Mode::Identity => (raw, Transform::identity()),
            Mode::AxisAligned(axis) => {
                mapped = transform_raster::map_axis(raw, axis);
                (&mapped, Transform::identity())
            }
            Mode::General(xf) => (raw, xf),
        };
        match item {
            Command::PushTransform { .. } => {
                // 矩阵取未改写的原始命令，它作用在当前空间的局部坐标上。
                let Command::PushTransform { matrix, layer } = raw else {
                    unreachable!("映射保持命令种类");
                };
                // 没有合成层的仿射分组：矩阵并入当前空间，组内命令按变换后的几何直接绘制。
                if transform_raster::draws_in_place(matrix, *layer) {
                    if let Some(next) = space.then(matrix) {
                        if !next.invertible() {
                            skip_to = transform_raster::group_end(commands, index)? + 1;
                            continue;
                        }
                        stack.push(Entry::Transform(space));
                        space = next;
                        continue;
                    }
                }
                // 合成层或射影矩阵：局部栅格化后按屏幕矩阵采样合成。
                // 当前空间乘分组矩阵得到局部 CSS px 到设备像素的映射。
                let end = transform_raster::group_end(commands, index)?;
                let device = projective_mul(
                    &[dpr, 0., 0., 0., dpr, 0., 0., 0., 1.],
                    &projective_mul(&space.0, matrix),
                );
                transform_raster::composite_group(
                    &mut surface,
                    &commands[index + 1..end],
                    &device,
                    dpr,
                    &mut |local, viewport, scale| {
                        render(
                            local,
                            &transform_raster::Target {
                                images: target.images,
                                faces,
                                viewport,
                                dpr: scale,
                            },
                            None,
                        )
                    },
                )?;
                skip_to = end + 1;
            }
            Command::Push { .. } => {
                let Command::Push { opacity, clip } = raw else {
                    unreachable!("映射保持命令种类");
                };
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push(Entry::Layer(
                    std::mem::replace(&mut surface, blank()?),
                    *opacity,
                    clip.as_ref(),
                ));
            }
            Command::Pop => match stack.pop().ok_or("图层栈下溢")? {
                Entry::Transform(previous) => space = previous,
                Entry::Layer(mut parent, opacity, clip) => {
                    // 裁剪在 `push` 时的局部坐标里；`pop` 时空间已回到同一层。
                    let (clip, clip_xf) = match (clip, space.mode(dpr)) {
                        (None, _) => (None, Transform::identity()),
                        (Some(c), Mode::Identity) => {
                            (Some((bounds(&c.rect), c.radii)), Transform::identity())
                        }
                        (Some(c), Mode::AxisAligned([sx, sy, tx, ty])) => {
                            let [x, y, w, h] = bounds(&c.rect);
                            (
                                Some((
                                    [x * sx + tx, y * sy + ty, w * sx, h * sy],
                                    c.radii.map(|[u, v]| [u * sx, v * sy]),
                                )),
                                Transform::identity(),
                            )
                        }
                        (Some(c), Mode::General(xf)) => (Some((bounds(&c.rect), c.radii)), xf),
                    };
                    layers::composite(&mut parent, &surface, dpr, opacity, clip, clip_xf);
                    surface = parent;
                }
            },
            Command::Box {
                rect: r,
                radii,
                widths,
                color,
            } => {
                if color[3] == 0 {
                    continue;
                }
                if widths.is_none() && *radii == [[0.; 2]; 4] {
                    // 相邻不透明矩形完全覆盖时，底色不应从半像素边缘透出。
                    // 同盒的底色和不透明边框只算一次像素面积，防止外沿二次混色。
                    // 映射不改变「同一矩形」的判定，所以在原始命令上查找。
                    let Command::Box { rect: raw_rect, .. } = raw else {
                        unreachable!("映射保持命令种类");
                    };
                    if let Some((next, stroke, ink)) = next_cover(&commands[index + 1..], raw_rect)
                    {
                        if stroke.is_none() {
                            continue;
                        }
                        let stroke = match mode {
                            Mode::AxisAligned([sx, sy, _, _]) => {
                                stroke.map(|[t, r, b, l]| [t * sy, r * sx, b * sy, l * sx])
                            }
                            _ => stroke,
                        };
                        if color[3] == 255
                            && xf.is_identity()
                            && layers::fractional_rect(
                                &mut surface,
                                dpr,
                                bounds(r),
                                stroke,
                                ink,
                                Some(*color),
                            )
                        {
                            consumed = Some(index + 1 + next);
                            continue;
                        }
                    }
                    rect(&mut surface, dpr, bounds(r), *color, xf)
                } else {
                    layers::round_rect(&mut surface, dpr, bounds(r), *radii, *widths, *color, xf)
                }
            }
            Command::Image { rect: r, resource } => {
                if !xf.is_identity() {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    transformed_image(&mut surface, dpr, r, &Image::from_data_url(src)?, xf)?;
                    continue;
                }
                let (x, y) = ((r.x * dpr).round() as i32, (r.y * dpr).round() as i32);
                let (iw, ih) = (
                    ((r.x + r.width) * dpr - f64::from(x)).round() as u32,
                    ((r.y + r.height) * dpr - f64::from(y)).round() as u32,
                );
                if iw > 0 && ih > 0 {
                    let src = target.images.get(*resource).ok_or("图片索引越界")?;
                    let image = Image::from_data_url(src)?;
                    if let Some(bitmap) = image.native_png(iw, ih) {
                        image_at(&mut surface, bitmap, x, y);
                        continue;
                    }
                    let image = image.rasterize(iw, ih)?;
                    surface.draw_pixmap(
                        x,
                        y,
                        image.as_ref(),
                        &Default::default(),
                        Transform::identity(),
                        None,
                    );
                }
            }
            Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
            } => {
                let face = faces
                    .get(*font)
                    .and_then(|f| f.rustybuzz_face(*font_weight))
                    .ok_or("未注册的字体")?;
                let upem = f64::from(face.units_per_em());
                let scale = (*font_size * dpr / upem) as f32;
                let brush = paint(*color);
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                let outline_xf = Transform::from_row(a, b, -c, -d, 0., 0.);
                // 带旋转、斜切的矩阵下，字形按 Skia 的规则栅格化：不做 hinting
                // （`SkScalerContext_FreeType` 对非轴对齐矩阵关闭 hinting；本绘制端本来就用
                // 未 hinting 的轮廓），设备原点两个轴都量化到四分之一像素相位；
                // 字形过大改画路径时不量化。
                let general = match mode {
                    Mode::General(xf) => {
                        let full = xf.pre_concat(outline_xf);
                        let em = |p: f32, q: f32| {
                            let (p, q) = (f64::from(p), f64::from(q));
                            (p * p + q * q).sqrt() * upem
                        };
                        let as_path = em(full.sx, full.ky) > transform_raster::GLYPH_PATH_THRESHOLD
                            || em(full.kx, full.sy) > transform_raster::GLYPH_PATH_THRESHOLD;
                        Some((full, as_path))
                    }
                    _ => None,
                };
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    let Some(path) = outline.0.finish() else {
                        continue;
                    };
                    let transform = match general {
                        Some((full, as_path)) => {
                            let [x, y] = space.device_point(dpr, glyph.x, glyph.y);
                            let [x, y] = if as_path {
                                [x, y]
                            } else {
                                [
                                    transform_raster::glyph_phase(x),
                                    transform_raster::glyph_phase(y),
                                ]
                            };
                            Transform::from_row(
                                full.sx, full.ky, full.kx, full.sy, x as f32, y as f32,
                            )
                        }
                        None => Transform::from_row(
                            a,
                            b,
                            -c,
                            -d,
                            (glyph.x * dpr) as f32,
                            (glyph.y * dpr) as f32,
                        ),
                    };
                    surface.fill_path(&path, &brush, FillRule::Winding, transform, None);
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err("图层栈不平衡".into());
    }
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(commands: Vec<Command>) -> Pixmap {
        let frame = Frame {
            schema: SCHEMA.into(),
            viewport: [12., 12.],
            dpr: 1.5,
            fonts: Vec::new(),
            images: Vec::new(),
            commands,
        };
        draw(&frame, &FontRegistry::new()).unwrap()
    }

    fn shape(x: f64, width: f64, color: [u8; 4], widths: Option<[f64; 4]>) -> Command {
        Command::Box {
            rect: Bounds {
                x,
                y: 1.,
                width,
                height: 7.,
            },
            radii: [[0.; 2]; 4],
            widths,
            color,
        }
    }

    #[test]
    fn opaque_cover_removes_hidden_edge_but_respects_layer_boundaries() {
        let base = shape(1., 7., [255, 0, 0, 255], None);
        let front = shape(1., 7., [0, 128, 0, 255], None);
        let single = sample(vec![front.clone()]);
        let covered = sample(vec![
            base.clone(),
            shape(0., 3., [0; 4], None),
            front.clone(),
        ]);
        assert_eq!(single.data(), covered.data());
        let translucent = sample(vec![
            base,
            Command::Push {
                opacity: 0.5,
                clip: None,
            },
            front,
            Command::Pop,
        ]);
        assert_ne!(single.data(), translucent.data());
    }

    #[test]
    fn opaque_frame_and_fill_share_their_outer_coverage() {
        let paint = [0, 128, 0, 255];
        let canvas = shape(2., 6., paint, None);
        let border = shape(2., 6., [255; 4], Some([0., 0., 0., 1.]));
        let inset = shape(3., 5., paint, None);
        assert_eq!(
            sample(vec![canvas, border]).data(),
            sample(vec![inset]).data()
        );
    }

    #[test]
    fn png_at_native_size_clips_negative_offsets_and_uses_premultiplied_color() {
        let mut source = Pixmap::new(2, 1).unwrap();
        source
            .data_mut()
            .copy_from_slice(&[255, 0, 0, 255, 0, 0, 1, 8]);
        let mut target = Pixmap::new(2, 1).unwrap();
        target.fill(Color::from_rgba8(18, 18, 18, 255));
        image_at(&mut target, &source, -1, 0);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
        image_at(&mut target, &source, i32::MIN, i32::MAX);
        assert_eq!(target.data(), &[17, 17, 18, 255, 18, 18, 18, 255]);
    }
}
