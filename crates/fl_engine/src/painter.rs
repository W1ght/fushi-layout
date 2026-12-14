//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::{aaa, glyph_mask, layers};
use fl_engine::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{Clip, Command, Frame, SCHEMA},
    images::Image,
};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use tiny_skia::{Color, Pixmap, Transform};

/// 字形轮廓直接构造成 AAA 光栅器的路径（`SkPathBuilder` 语义）。
#[derive(Default)]
struct Outline(aaa::Path);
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

fn bounds(r: &Bounds) -> [f64; 4] {
    [r.x, r.y, r.width, r.height]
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
    let dpr = frame.dpr;
    let w = (frame.viewport[0] * dpr).round() as u32;
    let h = (frame.viewport[1] * dpr).round() as u32;
    let pixels = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || pixels > 64 * 1024 * 1024 {
        return Err(format!("不可分配的画布尺寸 {w}×{h}"));
    }
    let blank = || Pixmap::new(w, h).ok_or("创建画布失败");
    let mut surface = blank()?;
    surface.fill(Color::WHITE);
    let mut stack: Vec<(Pixmap, f64, Option<&Clip>)> = Vec::new();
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
    let mut text = glyph_mask::Cache::default();
    for item in &frame.commands {
        match item {
            Command::Push { opacity, clip } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    *opacity,
                    clip.as_ref(),
                ));
            }
            Command::Pop => {
                let (mut parent, opacity, clip) = stack.pop().ok_or("图层栈下溢")?;
                layers::composite(
                    &mut parent,
                    &surface,
                    dpr,
                    opacity,
                    clip.map(|c| (bounds(&c.rect), c.radii)),
                );
                surface = parent;
            }
            Command::Box {
                rect: r,
                radii,
                widths,
                color,
            } => {
                // Blink 的背景（BoxPainterBase）与边框（BoxBorderPainter）是两次独立绘制，
                // 各自经 Skia 扫描器与下层做 source-over，不合并成一次覆盖。
                layers::round_rect(&mut surface, dpr, bounds(r), *radii, *widths, *color);
            }
            Command::Image { rect: r, resource } => {
                let (x, y) = ((r.x * dpr).round() as i32, (r.y * dpr).round() as i32);
                let (iw, ih) = (
                    ((r.x + r.width) * dpr - f64::from(x)).round() as u32,
                    ((r.y + r.height) * dpr - f64::from(y)).round() as u32,
                );
                if iw > 0 && ih > 0 {
                    let src = frame.images.get(*resource).ok_or("图片索引越界")?;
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
                if color[3] == 0 {
                    continue;
                }
                // 参考端 Chrome Linux 经 Skia 的 Fontations 后端出字形蒙版；能覆盖的字体与变换都按同一管线绘制。
                let run = glyph_mask::Run {
                    font: faces[*font],
                    font_index: *font,
                    font_weight: *font_weight,
                    font_size: *font_size,
                    dpr,
                    linear: *linear,
                    glyphs,
                    color: *color,
                    opaque_target: stack.is_empty(),
                };
                if glyph_mask::draw(&mut surface, &mut text, &run)? {
                    continue;
                }
                let scale = (*font_size * dpr / f64::from(face.units_per_em())) as f32;
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    let path = outline.0;
                    let transform = Transform::from_row(
                        a,
                        b,
                        -c,
                        -d,
                        (glyph.x * dpr) as f32,
                        (glyph.y * dpr) as f32,
                    );
                    aaa::fill_path_rgba(
                        &mut surface,
                        &path,
                        aaa::FillType::WINDING,
                        transform,
                        *color,
                    );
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

    /// 依次画每个盒子：白底上逐条 `layers::round_rect`。
    fn sequential(shapes: &[Command]) -> Pixmap {
        let mut canvas = Pixmap::new(18, 18).unwrap();
        canvas.fill(Color::WHITE);
        for shape in shapes {
            let Command::Box {
                rect,
                radii,
                widths,
                color,
            } = shape
            else {
                unreachable!()
            };
            layers::round_rect(&mut canvas, 1.5, bounds(rect), *radii, *widths, *color);
        }
        canvas
    }

    #[test]
    fn covered_background_still_composites_its_own_edge() {
        // 与 Chrome 一致：下层不透明矩形的半像素边沿先混入画布，上层再与之 source-over。
        let base = shape(1., 7., [255, 0, 0, 255], None);
        let front = shape(1., 7., [0, 128, 0, 255], None);
        let both = vec![base.clone(), shape(0., 3., [0; 4], None), front.clone()];
        assert_eq!(
            sample(both).data(),
            sequential(&[base.clone(), front.clone()]).data()
        );
        assert_ne!(
            sample(vec![base.clone(), front.clone()]).data(),
            sample(vec![front.clone()]).data()
        );
        let translucent = sample(vec![
            base,
            Command::Push {
                opacity: 0.5,
                clip: None,
            },
            front.clone(),
            Command::Pop,
        ]);
        assert_ne!(sample(vec![front]).data(), translucent.data());
    }

    #[test]
    fn background_and_border_are_separate_draws() {
        let paint = [0, 128, 0, 255];
        let canvas = shape(2., 6., paint, None);
        let border = shape(2., 6., [255; 4], Some([0., 0., 0., 1.]));
        assert_eq!(
            sample(vec![canvas.clone(), border.clone()]).data(),
            sequential(&[canvas, border]).data()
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
