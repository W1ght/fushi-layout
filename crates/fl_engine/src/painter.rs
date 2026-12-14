//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::{aaa, glyph_mask, layers, transform_raster};
use fl_engine::{
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{drop_shadow, Clip, Command, DropShadow, FillRule, Frame, Linear, PathVerb, SCHEMA},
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

/// 纯色矩形：`SkCanvas::drawRect` → `skcpu::Draw::drawRect` → `SkScan::AntiFillRect`。
fn rect(surface: &mut Pixmap, dpr: f64, [x, y, w, h]: [f64; 4], color: [u8; 4]) {
    let px = |v: f64| (v * dpr) as f32;
    aaa::fill_rect(surface, [px(x), px(y), px(x + w), px(y + h)], color);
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
    /// 路径蒙版裁剪（fl-display/2 `push_path`），第三项为是否抗锯齿。
    Path(FillRule, &'a [PathVerb], bool),
    /// 圆角矩形之外的裁剪（fl-display/2 `push_outside`）。
    Outside(&'a Clip),
    /// 文字投影（fl-display/2 `push_shadow`）。
    Shadow(&'a [DropShadow]),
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

/// 在一张画布上执行一段命令。顶层帧用白底；`push_transform` 分组在透明画布上按局部坐标绘制。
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
    let mut stack: Vec<(Pixmap, Layer)> = Vec::new();
    let faces = target.faces;
    let mut consumed = None;
    let mut skip_to = 0;
    let mut text = glyph_mask::Cache::new(glyph_mask::Platform::Linux);
    for (index, item) in commands.iter().enumerate() {
        if consumed == Some(index) || index < skip_to {
            continue;
        }
        match item {
            Command::PushTransform { matrix } => {
                // 整组在局部坐标单独栅格化，再按射影矩阵重采样到当前画布。
                let end = transform_raster::group_end(commands, index)?;
                transform_raster::composite_group(
                    &mut surface,
                    &commands[index + 1..end],
                    matrix,
                    target,
                )?;
                skip_to = end + 1;
            }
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
            Command::PushPath {
                fill_rule,
                path,
                antialias,
            } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Path(*fill_rule, path, *antialias),
                ));
            }
            Command::PushOutside { clip } => {
                if pixels * (stack.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                stack.push((
                    std::mem::replace(&mut surface, blank()?),
                    Layer::Outside(clip),
                ));
            }
            Command::Stroke {
                rect: r,
                radii,
                width,
                color,
                dash,
                round_cap,
            } => layers::stroke_round_rect(
                &mut surface,
                dpr,
                bounds(r),
                *radii,
                *width,
                *color,
                *dash,
                *round_cap,
            ),
            Command::Pop => {
                let (mut parent, layer) = stack.pop().ok_or("图层栈下溢")?;
                match layer {
                    Layer::Group(opacity, clip) => layers::composite(
                        &mut parent,
                        &surface,
                        dpr,
                        opacity,
                        clip.map(|c| (bounds(&c.rect), c.radii)),
                        clip.and_then(|c| c.transform),
                    ),
                    Layer::Path(rule, path, antialias) => {
                        layers::composite_path(&mut parent, &surface, dpr, rule, path, antialias)
                    }
                    Layer::Outside(clip) => layers::composite_outside(
                        &mut parent,
                        &surface,
                        dpr,
                        bounds(&clip.rect),
                        clip.radii,
                    ),
                    Layer::Shadow(shadows) => composite_shadow(&mut parent, &surface, dpr, shadows),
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
                    if let Some((next, stroke, ink)) = next_cover(&commands[index + 1..], r) {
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
                let rounding = glyph_position_rounding(*linear, *font_size * dpr);
                for glyph in glyphs {
                    let gid = GlyphId(glyph.glyph_id);
                    if gid.0 >= face.number_of_glyphs() {
                        return Err("字形编号越界".into());
                    }
                    let mut outline = Outline::default();
                    face.outline_glyph(gid, &mut outline);
                    let path = outline.0;
                    let (x, y) = rounding.apply(glyph.x * dpr, glyph.y * dpr);
                    let transform = Transform::from_row(a, b, -c, -d, x, y);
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

/// Skia 字形缓存按轴对齐方式决定的字形原点取整（`SkGlyphPositionRoundingSpec`）。
#[derive(Clone, Copy, Debug, PartialEq)]
enum GlyphRounding {
    /// 字形 x 轴映射到设备 x 轴：x 量化到 1/4 设备像素相位，y 取整到设备像素。
    AxisX,
    /// 字形 x 轴映射到设备 y 轴（侧转）：y 量化到 1/4 相位，x 取整。
    AxisY,
    /// 任意变换或按路径绘制的大字形：原点不取整。
    Exact,
}

impl GlyphRounding {
    fn apply(self, x: f64, y: f64) -> (f32, f32) {
        // 在 f64 中先取整，再收窄到 f32，避免远离原点时 f32 尾数把临界点推到下一相位。
        let pixel = |v: f64| (v + 0.5).floor() as f32;
        match self {
            Self::AxisX => (subpixel_phase(x), pixel(y)),
            Self::AxisY => (pixel(x), subpixel_phase(y)),
            Self::Exact => (x as f32, y as f32),
        }
    }
}

/// Skia 以 2 位亚像素缓存字形：加 1/8 后向下截到 1/4 设备像素（`kSubpixelRounding`）。
fn subpixel_phase(v: f64) -> f32 {
    ((4. * v + 0.5).floor() * 0.25) as f32
}

/// 参考端 Chromium 经 Skia 光栅化文字：字形先按缓存相位落位，同一相位的字形覆盖率相同，
/// 所以排版上相差不到 1/8 设备像素的两段文字画出的像素完全一致。规则取自
/// `SkScalerContext::computeAxisAlignmentForHText`（只看字形 x 轴的像），
/// 超过 `SkStrikeCommon::kSkSideTooBigForAtlas`（256 设备像素）的字形按路径绘制、原点不取整。
fn glyph_position_rounding(linear: Linear, device_size: f64) -> GlyphRounding {
    let [a, b, c, d] = linear;
    let extent = a.abs().max(b.abs()).max(c.abs()).max(d.abs()) * device_size;
    if extent > 256. {
        GlyphRounding::Exact
    } else if b == 0. && a != 0. {
        GlyphRounding::AxisX
    } else if a == 0. && b != 0. {
        GlyphRounding::AxisY
    } else {
        GlyphRounding::Exact
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_origins_follow_skia_cache_rounding() {
        // 横排：x 取 1/4 相位（1/8 处向正方向进位），y 取整到设备像素。
        let r = glyph_position_rounding([1., 0., 0., 1.], 32.);
        assert_eq!(r, GlyphRounding::AxisX);
        assert_eq!(r.apply(64.124, 10.49), (64.0, 10.0));
        assert_eq!(r.apply(64.125, 10.5), (64.25, 11.0));
        // 侧转：两轴互换。
        let r = glyph_position_rounding([0., 1., -1., 0.], 32.);
        assert_eq!(r, GlyphRounding::AxisY);
        assert_eq!(r.apply(10.5, 64.3), (11.0, 64.25));
        // 斜向变换与超过缓存上限的字形保持原位。
        let r = glyph_position_rounding([0.8, 0.6, -0.6, 0.8], 32.);
        assert_eq!(r.apply(1.3, 2.7), (1.3, 2.7));
        assert_eq!(
            glyph_position_rounding([1., 0., 0., 1.], 300.),
            GlyphRounding::Exact
        );
    }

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
