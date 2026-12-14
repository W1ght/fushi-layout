//! 仅供对照使用的 CPU 绘制端。使用布局时持有的字体实例，不查询系统字体或再次整形。
use crate::bleed::{self, Bleed, BorderPart};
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

/// cc `PaintOpBuffer::PlaybackFoldingIterator::FindNextOp`：`SaveLayerAlphaOp` 之后紧跟恰好一个
/// 绘制 op（`DrawRecordOp` 递归展开后只含一个 op）再接 `RestoreOp`，且该 op
/// `SupportsFoldingAlpha`（SrcOver、无颜色 / 图像滤镜、无 looper，不是 `DrawTextBlob`）时，
/// 不建图层，把图层 alpha 折进这次绘制（`ScopedRasterFlags`）。
///
/// 显示列表里：无裁剪的 `push`（Blink 的 effect 节点 → `SaveLayerAlphaOp`）后只有一条
/// `box`、随即 `pop`，且这条 `box` 在 Blink 里录成一个绘制 op（`layers::is_single_draw_op`）。
/// 文字（`glyph_run` → `DrawTextBlob`）不折叠；图片（`DrawImageRectOp`）折叠与否在整数位置的
/// 精灵路径上结果相同，沿用图层。返回 (图层透明度, 盒命令)。
fn foldable_box(commands: &[Command], i: usize, dpr: f64) -> Option<(f64, &Command)> {
    let Command::Push {
        opacity,
        clip: None,
    } = commands.get(i)?
    else {
        return None;
    };
    let item = commands.get(i + 1)?;
    let Command::Box {
        rect,
        radii,
        widths,
        color,
    } = item
    else {
        return None;
    };
    if !matches!(commands.get(i + 2)?, Command::Pop) {
        return None;
    }
    layers::is_single_draw_op(dpr, bounds(rect), *radii, *widths, *color).then_some((*opacity, item))
}

/// 背景 `box` 之后同一外框的边框命令：同色边框是一条 `box`；分色边框是若干组
/// `push`（条带裁剪、透明度 1）/ `box` / `pop`。返回边框各部分与这组命令的结束下标。
type BorderGroup = (Vec<BorderPart>, Vec<(Option<([f64; 4], [[f64; 2]; 4])>, [f64; 4], [u8; 4])>, usize);

fn border_group(commands: &[Command], i: usize, rect: &Bounds, radii: &[[f64; 2]; 4]) -> Option<BorderGroup> {
    let same = |r: &Bounds, rr: &[[f64; 2]; 4]| r == rect && rr == radii;
    if let Some(Command::Box {
        rect: r,
        radii: rr,
        widths: Some(w),
        color,
    }) = commands.get(i)
    {
        if same(r, rr) {
            let part = BorderPart {
                widths: *w,
                color: *color,
                side: None,
            };
            return Some((vec![part], vec![(None, *w, *color)], i + 1));
        }
        return None;
    }
    let mut parts = Vec::new();
    let mut draws = Vec::new();
    let mut j = i;
    while let (
        Some(Command::Push {
            opacity,
            clip: Some(band),
        }),
        Some(Command::Box {
            rect: r,
            radii: rr,
            widths: Some(w),
            color,
        }),
        Some(Command::Pop),
    ) = (commands.get(j), commands.get(j + 1), commands.get(j + 2))
    {
        if *opacity != 1. || !same(r, rr) {
            break;
        }
        let side = bleed::band_side(bounds(rect), *w, bounds(&band.rect))?;
        parts.push(BorderPart {
            widths: *w,
            color: *color,
            side: Some(side),
        });
        draws.push((Some((bounds(&band.rect), band.radii)), *w, *color));
        j += 3;
    }
    (!parts.is_empty()).then_some((parts, draws, j))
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
    let commands = &frame.commands;
    let mut index = 0;
    while index < commands.len() {
        let item = &commands[index];
        index += 1;
        if let Some((opacity, folded)) = foldable_box(commands, index - 1, dpr) {
            index += 2;
            // PaintLayerPainter::PaintedOutputInvisible：透明度低于 0.0004 时整棵子树不画。
            if !opacity.is_finite() || (opacity as f32) < 0.0004_f32 {
                continue;
            }
            if let Command::Box {
                rect: r,
                radii,
                widths,
                color,
            } = folded
            {
                let opts = layers::BoxPaint {
                    fold_alpha: Some(opacity as f32),
                    bleed: Bleed::None,
                };
                layers::round_rect_with(&mut surface, dpr, bounds(r), *radii, *widths, *color, opts);
            }
            continue;
        }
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
                // 圆角背景紧跟同一外框的边框时，按 ComputeBleedAvoidance 选渗色规避方式。
                let group = match widths {
                    None if radii.iter().any(|c| c[0] != 0. || c[1] != 0.) => {
                        border_group(commands, index, r, radii)
                    }
                    _ => None,
                };
                if let Some((parts, draws, end)) = group {
                    match bleed::compute(*color, *radii, &parts) {
                        Bleed::ShrinkBackground => {
                            layers::shrunk_background(
                                &mut surface,
                                dpr,
                                bounds(r),
                                *radii,
                                parts[0].widths,
                                *color,
                                None,
                            );
                            continue;
                        }
                        Bleed::ClipLayer => {
                            layers::box_decoration_clip_layer(
                                &mut surface,
                                dpr,
                                bounds(r),
                                *radii,
                                *color,
                                &draws,
                            );
                            index = end;
                            continue;
                        }
                        Bleed::None => {}
                    }
                }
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
        // 位置取 1.25 CSS px：不在 CSS 整数网格上（frame 没吸附，等同变换后的盒），绘制端不吸附，
        // 乘 DPR 1.5 后边沿落在像素中间。
        let base = shape(1.25, 7., [255, 0, 0, 255], None);
        let front = shape(1.25, 7., [0, 128, 0, 255], None);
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

    fn rounded(widths: Option<[f64; 4]>, color: [u8; 4]) -> Command {
        Command::Box {
            rect: Bounds {
                x: 1.,
                y: 1.,
                width: 10.,
                height: 10.,
            },
            radii: [[4.; 2]; 4],
            widths,
            color,
        }
    }

    #[test]
    fn single_box_in_an_opacity_layer_is_folded() {
        // SaveLayerAlpha / 一次绘制 / Restore：折叠后等同于直接用 alpha 乘过的颜色画。
        let layer = sample(vec![
            Command::Push {
                opacity: 0.5,
                clip: None,
            },
            rounded(None, [0, 0, 255, 255]),
            Command::Pop,
        ]);
        let direct = sample(vec![rounded(None, [0, 0, 255, 128])]);
        assert_eq!(layer.data(), direct.data());
        // 空图层（Push 紧跟 Pop）什么也不画。
        let empty = sample(vec![
            Command::Push {
                opacity: 0.5,
                clip: None,
            },
            Command::Pop,
        ]);
        assert!(empty.pixels().iter().all(|p| p.alpha() == 0));
    }

    #[test]
    fn opaque_rounded_border_shrinks_the_background() {
        // 背景 + 不透明同色圆角边框 → ShrinkBackground：外沿抗锯齿像素里不再混入背景色。
        let bg = rounded(None, [255, 0, 0, 255]);
        let border = rounded(Some([2.; 4]), [0, 0, 0, 255]);
        let out = sample(vec![bg.clone(), border.clone()]);
        let plain = sequential(&[bg, border]);
        assert_ne!(out.data(), plain.data());
        // 外框圆角弧上的抗锯齿像素只有黑色边框（红色分量为 0）。
        assert!(out.pixels().iter().all(|p| p.alpha() == 255 || p.red() == 0));
    }

    #[test]
    fn translucent_rounded_border_uses_a_clip_layer() {
        // 半透明边框 → ClipLayer：外框之外不留背景；边框带里背景与边框都有。
        let bg = rounded(None, [255, 0, 0, 255]);
        let border = rounded(Some([2.; 4]), [0, 0, 255, 128]);
        let out = sample(vec![bg, border]);
        // 外框左上角（1.5, 1.5 设备像素）外侧没有颜色。
        assert_eq!(out.pixel(1, 1).unwrap().alpha(), 0);
        // 边框带（设备 y ≈ 2）中段：红背景 + 半透明蓝。
        let band = out.pixel(9, 2).unwrap();
        assert!(band.red() > 0 && band.blue() > 0);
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
