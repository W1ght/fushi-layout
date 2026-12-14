//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::layers;
use fl_engine::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{
        drop_shadow,
        effect::{self, Edge},
        BlendMode, Clip, Command, DropShadow, FillRule, FilterOp, Frame, PathVerb, SCHEMA,
    },
    images::Image,
};
use rustybuzz::ttf_parser::{GlyphId, OutlineBuilder};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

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

fn rect(surface: &mut Pixmap, dpr: f64, [x, y, w, h]: [f64; 4], color: [u8; 4]) {
    if layers::fractional_rect(surface, dpr, [x, y, w, h], None, color, None) {
        return;
    }
    let px = |v: f64| (v * dpr) as f32;
    if let Some(r) = Rect::from_ltrb(px(x), px(y), px(x + w), px(y + h)) {
        surface.fill_rect(r, &paint(color), Transform::identity(), None);
    }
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

/// 图层出栈时的合成方式。
enum Layer<'a> {
    /// 整体透明度与可选的圆角矩形裁剪。
    Group(f64, Option<&'a Clip>),
    /// 抗锯齿路径蒙版裁剪（fl-display/2 `push_path`）。
    Path(FillRule, &'a [PathVerb]),
    /// 文字投影（fl-display/2 `push_shadow`）。
    Shadow(&'a [DropShadow]),
    /// 滤镜、透明度与混合模式（fl-display/2 `push_effect`）。
    Effect(f64, BlendMode, &'a [FilterOp]),
}

/// tiny-skia 是 Skia 光栅流水线的移植，混合公式与 SkBlendMode 一一对应。
fn blend_mode(mode: BlendMode) -> tiny_skia::BlendMode {
    use tiny_skia::BlendMode as B;
    match mode {
        BlendMode::Normal => B::SourceOver,
        BlendMode::Multiply => B::Multiply,
        BlendMode::Screen => B::Screen,
        BlendMode::Overlay => B::Overlay,
        BlendMode::Darken => B::Darken,
        BlendMode::Lighten => B::Lighten,
        BlendMode::ColorDodge => B::ColorDodge,
        BlendMode::ColorBurn => B::ColorBurn,
        BlendMode::HardLight => B::HardLight,
        BlendMode::SoftLight => B::SoftLight,
        BlendMode::Difference => B::Difference,
        BlendMode::Exclusion => B::Exclusion,
        BlendMode::Hue => B::Hue,
        BlendMode::Saturation => B::Saturation,
        BlendMode::Color => B::Color,
        BlendMode::Luminosity => B::Luminosity,
        // Compositing 2 的 plus-lighter 即 Skia kPlus（逐分量相加并钳制）。
        BlendMode::PlusLighter => B::Plus,
    }
}

/// `push_effect` 入栈：新图层底部先画经背景滤镜处理、按边框盒圆角裁剪的父层像素。
fn backdrop_layer(
    parent: &Pixmap,
    mut layer: Pixmap,
    frame: &Frame,
    backdrop: &[FilterOp],
    clip: Option<&Clip>,
) -> Pixmap {
    let Some(clip) = clip.filter(|_| !backdrop.is_empty()) else {
        return layer;
    };
    let (w, h) = (parent.width() as usize, parent.height() as usize);
    let region = effect::device_region(&clip.rect, frame.dpr, w, h);
    let mut pixels = parent.data().to_vec();
    effect::apply(
        &mut pixels,
        w,
        h,
        frame.dpr,
        backdrop,
        &frame.images,
        region,
        Edge::Mirror,
    );
    let Some(size) = tiny_skia::IntSize::from_wh(w as u32, h as u32) else {
        return layer;
    };
    if let Some(filtered) = Pixmap::from_vec(pixels, size) {
        layers::composite(
            &mut layer,
            &filtered,
            frame.dpr,
            1.,
            Some((bounds(&clip.rect), clip.radii)),
        );
    }
    layer
}

/// `push_effect` 出栈：整层运行滤镜链，乘透明度后按混合模式合成到父层。
fn composite_effect(
    parent: &mut Pixmap,
    child: Pixmap,
    frame: &Frame,
    opacity: f64,
    blend: BlendMode,
    filter: &[FilterOp],
) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let size = child.size();
    let child = if filter.is_empty() {
        child
    } else {
        let mut pixels = child.take();
        effect::apply(
            &mut pixels,
            w,
            h,
            frame.dpr,
            filter,
            &frame.images,
            [0, 0, w, h],
            Edge::Decal,
        );
        match Pixmap::from_vec(pixels, size) {
            Some(p) => p,
            None => return,
        }
    };
    if blend == BlendMode::Normal {
        layers::composite(parent, &child, frame.dpr, opacity, None);
    } else if opacity.is_finite() && opacity > 0. {
        let paint = tiny_skia::PixmapPaint {
            opacity: opacity.clamp(0., 1.) as f32,
            blend_mode: blend_mode(blend),
            quality: tiny_skia::FilterQuality::Nearest,
        };
        parent.draw_pixmap(0, 0, child.as_ref(), &paint, Transform::identity(), None);
    }
}

/// 投影合成交给两个绘制端共用的整数实现，结果按预乘 source-over 覆盖到父层。
fn composite_shadow(parent: &mut Pixmap, child: &Pixmap, dpr: f64, shadows: &[DropShadow]) {
    let (w, h) = (child.width() as usize, child.height() as usize);
    let Some(out) = drop_shadow::compose(child.data(), w, h, dpr, shadows) else {
        return;
    };
    let Some(size) = tiny_skia::IntSize::from_wh(out.width as u32, out.height as u32) else {
        return;
    };
    if let Some(image) = Pixmap::from_vec(out.pixels, size) {
        image_at(parent, &image, out.x as i32, out.y as i32);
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
    let mut stack: Vec<(Pixmap, Layer)> = Vec::new();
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
    let mut consumed = None;
    for (index, item) in frame.commands.iter().enumerate() {
        if consumed == Some(index) {
            continue;
        }
        match item {
            Command::Push { opacity, clip } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Group(*opacity, clip.as_ref()),
                ));
            }
            Command::PushShadow { shadows } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Shadow(shadows),
                ));
            }
            Command::PushEffect {
                opacity,
                blend,
                filter,
                backdrop,
                clip,
            } => {
                if pixels * (stack.len() as u64 + 3) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                let layer = backdrop_layer(&surface, blank()?, frame, backdrop, clip.as_ref());
                stack.push((
                    std::mem::replace(&mut surface, layer),
                    Layer::Effect(*opacity, *blend, filter),
                ));
            }
            Command::PushPath { fill_rule, path } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Path(*fill_rule, path),
                ));
            }
            Command::Pop => {
                let (mut parent, layer) = stack.pop().ok_or("图层栈下溢")?;
                match layer {
                    Layer::Group(opacity, clip) => layers::composite(
                        &mut parent,
                        &surface,
                        dpr,
                        opacity,
                        clip.map(|c| (bounds(&c.rect), c.radii)),
                    ),
                    Layer::Path(rule, path) => {
                        layers::composite_path(&mut parent, &surface, dpr, rule, path)
                    }
                    Layer::Shadow(shadows) => composite_shadow(&mut parent, &surface, dpr, shadows),
                    Layer::Effect(opacity, blend, filter) => {
                        let child = std::mem::replace(&mut surface, blank()?);
                        composite_effect(&mut parent, child, frame, opacity, blend, filter);
                    }
                }
                surface = parent;
            }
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
                    if let Some((next, stroke, ink)) = next_cover(&frame.commands[index + 1..], r) {
                        if stroke.is_none() {
                            continue;
                        }
                        if color[3] == 255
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
                    rect(&mut surface, dpr, bounds(r), *color)
                } else {
                    layers::round_rect(&mut surface, dpr, bounds(r), *radii, *widths, *color)
                }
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
                let scale = (*font_size * dpr / f64::from(face.units_per_em())) as f32;
                let brush = paint(*color);
                let [a, b, c, d] = linear.map(|k| k as f32 * scale);
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    if let Some(path) = outline.0.finish() {
                        let transform = Transform::from_row(
                            a,
                            b,
                            -c,
                            -d,
                            (glyph.x * dpr) as f32,
                            (glyph.y * dpr) as f32,
                        );
                        surface.fill_path(&path, &brush, FillRule::Winding, transform, None);
                    }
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
