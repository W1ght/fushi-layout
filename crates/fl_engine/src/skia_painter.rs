//! Windows 原生 CPU 对照端。沿用布局给出的字形编号、原点和字体，不再分词或整形。
//! Skia 的 Windows 字形预混使用 Chromium 的 sRGB 和对比度配置。
//! https://chromium.googlesource.com/chromium/src/+/main/skia/BUILD.gn
use fl_engine::{
    display_list::PositionedGlyph,
    fonts::FontRegistry,
    fragments::Rect as Bounds,
    frame::{
        drop_shadow,
        effect::{self, Edge},
        BlendMode, BoxBleed, Clip, Command, DropShadow, FillRule, FilterOp, Frame, Linear,
        PathVerb, Radii, ACCEPTED_SCHEMAS,
    },
    images::Image,
    style::inset_radii,
};
use skia_safe::{
    font::Edging, images, surfaces, AlphaType, Canvas, Color, ColorType, Data, Font, FontHinting,
    FontMgr, ImageInfo, Matrix, Paint, PixelGeometry, Point, RRect, Rect, SurfaceProps, Typeface,
};
use std::collections::BTreeMap;
use tiny_skia::Pixmap;

/// 仅跳过完全透明的图元，不跨越变换、裁剪或分组边界。（由 CPU 绘制端迁来，只有本绘制端使用。）
fn next_cover(commands: &[Command], rect: &Bounds) -> Option<(usize, Option<[f64; 4]>, [u8; 4])> {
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
        source: None,
        ..
    } = cmd
    else {
        return None;
    };
    (rect == cover && color[3] == 255 && *radii == [[0.; 2]; 4]).then_some((index, *widths, *color))
}

/// fl-display/2 `push.fold`：cc `PlaybackFoldingIterator` 不建图层，把图层 alpha 折进这条盒的绘制
/// （`ScopedRasterFlags`：`setAlphaf(getAlphaf() · opacity)`，取整同 `layers::fold_color`）。
/// 透明度低于 `kMinimumVisibleOpacity` 时整组不画（`PaintLayerPainter::PaintedOutputInvisible`）。
/// 结构不符的 `fold`（手写的帧）按普通图层处理。
fn fold_commands(commands: &[Command]) -> Vec<Command> {
    let mut out = Vec::with_capacity(commands.len());
    let mut i = 0;
    while i < commands.len() {
        if let (
            Command::Push {
                opacity,
                clip: None,
                fold: true,
                ..
            },
            Some(Command::Box {
                rect,
                radii,
                widths,
                color,
                transformed,
                ..
            }),
            Some(Command::Pop),
        ) = (&commands[i], commands.get(i + 1), commands.get(i + 2))
        {
            if opacity.is_finite() && (*opacity as f32) >= 0.0004_f32 {
                out.push(Command::Box {
                    rect: *rect,
                    radii: *radii,
                    widths: *widths,
                    color: crate::layers::fold_color(*color, Some(*opacity as f32)),
                    bleed: None,
                    transformed: *transformed,
                    source: None,
                });
            }
            i += 3;
            continue;
        }
        out.push(commands[i].clone());
        i += 1;
    }
    out
}

thread_local! {
    /// 当前命令的光栅流水线源色（fl-display/2 `source`），由 [`RasterPipelineSource`] 设置。
    static RP_SOURCE: std::cell::Cell<Option<[f32; 4]>> = const { std::cell::Cell::new(None) };
}

fn ink([r, g, b, a]: [u8; 4]) -> Paint {
    let mut p = Paint::default();
    match RP_SOURCE.with(std::cell::Cell::get) {
        // 交给 Skia 浮点色，由 Skia 自己 premul() 并选低 / 高精度流水线，与 Chrome 相同。
        Some([sr, sg, sb, sa]) => {
            p.set_color4f(skia_safe::Color4f::new(sr, sg, sb, sa), None);
        }
        None => {
            p.set_color(Color::from_argb(a, r, g, b));
        }
    }
    p
}

/// 按圆角矩形裁剪（`push` 取交、`push_outside` 取差）。不带仿射时圆角矩形按设备像素比直接映射；
/// 带仿射时圆角矩形在局部 CSS 坐标，按「设备像素比 × 仿射」映射。裁剪随保存栈保留，矩阵在裁剪后
/// 还原（与 skia_arcs::clip 相同）。差集裁剪的空洞为空时不裁剪。
fn clip_round_rect(canvas: &Canvas, c: &Clip, dpr: f64, op: skia_safe::ClipOp) {
    match c.transform {
        None => {
            let hole = shape(c.rect, c.radii, dpr);
            if op == skia_safe::ClipOp::Intersect || !hole.is_empty() {
                canvas.clip_rrect(hole, op, true);
            }
        }
        Some([a, b, cc, d, e, f]) => {
            let px = |v: f64| (v * dpr) as f32;
            let rrect = shape(c.rect, c.radii, 1.);
            if op == skia_safe::ClipOp::Difference && rrect.is_empty() {
                return;
            }
            let matrix = canvas.local_to_device_as_3x3();
            canvas.concat(&Matrix::new_all(
                px(a),
                px(cc),
                px(e),
                px(b),
                px(d),
                px(f),
                0.,
                0.,
                1.,
            ));
            canvas.clip_rrect(rrect, op, true);
            canvas.set_matrix(&skia_safe::M44::from(matrix));
        }
    }
}

/// 带 `source` 的命令按 Chrome 走 Skia 光栅流水线绘制。本端画布没有色彩空间，
/// `SkBlitter::UseLegacyBlitter` 不会因颜色越界而放弃旧式绘制器，所以压入一个不透明白色的
/// 着色器裁剪：`SkBlitter::Choose` 见到裁剪着色器一律用光栅流水线。白色裁剪的覆盖率为
/// 255 / 1.0，低精度 `div255(x*255)` 与高精度 `x*1.0` 都原样返回，不改变结果；源色已由引擎
/// 预先 `clamp_01`（`paint_color::skia_source`），抵消了裁剪着色器让常量折叠失效的影响。
struct RasterPipelineSource<'a> {
    canvas: &'a Canvas,
    count: usize,
}

impl<'a> RasterPipelineSource<'a> {
    fn enter(canvas: &'a Canvas, command: &Command) -> Option<Self> {
        let (Command::Box {
            source: Some(source),
            ..
        }
        | Command::GlyphRun {
            source: Some(source),
            ..
        }
        | Command::Stroke {
            source: Some(source),
            ..
        }
        | Command::GlyphStroke {
            source: Some(source),
            ..
        }) = command
        else {
            return None;
        };
        let count = canvas.save();
        canvas.clip_shader(
            skia_safe::shaders::color(Color::WHITE),
            skia_safe::ClipOp::Intersect,
        );
        RP_SOURCE.with(|cell| cell.set(Some(*source)));
        Some(Self { canvas, count })
    }
}

impl Drop for RasterPipelineSource<'_> {
    fn drop(&mut self) {
        RP_SOURCE.with(|cell| cell.set(None));
        self.canvas.restore_to_count(self.count);
    }
}

fn shape(r: Bounds, radii: Radii, dpr: f64) -> RRect {
    let px = |n: f64| (n * dpr) as f32;
    let mut result = RRect::default();
    if r.width > 0. && r.height > 0. {
        let rect = Rect::new(px(r.x), px(r.y), px(r.x + r.width), px(r.y + r.height));
        let corners = radii.map(|[x, y]| Point::new(px(x), px(y)));
        result.set_rect_radii(rect, &corners);
    }
    result
}

#[path = "skia_border.rs"]
mod skia_border;
#[path = "skia_controls.rs"]
mod skia_controls;

/// 原生控件的填充和居中描边共用路径。普通 CSS 边框与背景共用的是外缘，
/// 不符合此关系，仍由 draw_box 分别画内外轮廓。
/// https://github.com/chromium/chromium/blob/main/ui/native_theme/native_theme_base.cc#L810-L850
fn draw_centered_stroke(canvas: &Canvas, dpr: f64, pair: &[Command]) -> Result<bool, String> {
    let [Command::Box {
        rect: middle,
        radii: corners,
        widths: None,
        color: fill,
        source: None,
        ..
    }, Command::Box {
        rect: outer,
        radii,
        widths: Some(widths),
        color: edge,
        source: None,
        ..
    }, ..] = pair
    else {
        return Ok(false);
    };
    let w = widths[0];
    if w <= 0. || *widths != [w; 4] || outer.width <= w || outer.height <= w {
        return Ok(false);
    }
    let half = w * 0.5;
    let center = Bounds {
        x: outer.x + half,
        y: outer.y + half,
        width: outer.width - w,
        height: outer.height - w,
    };
    if center != *middle
        || corners.iter().flatten().any(|&r| r <= 0.)
        || inset_radii(*radii, [half; 4]) != *corners
    {
        return Ok(false);
    }
    // 原生控件仅在其整像素绘制区域内出墨。这里的硬裁剪必须同时覆盖填充和描边；
    // 对裁剪边缘再做一次抗锯齿会在非整数 DPR 下引入一圈多余的覆盖率。
    let bounds = Rect::new(
        (outer.x * dpr) as f32,
        (outer.y * dpr) as f32,
        ((outer.x + outer.width) * dpr) as f32,
        ((outer.y + outer.height) * dpr) as f32,
    );
    skia_controls::paint(canvas, bounds, |canvas| {
        let save = canvas.save();
        canvas.scale((dpr as f32, dpr as f32));
        let rect = Rect::from_xywh(
            outer.x as f32,
            outer.y as f32,
            outer.width as f32,
            outer.height as f32,
        );
        canvas.clip_rect(rect, None, false);
        let outline = shape(center, *corners, 1.);
        let mut brush = ink(*fill);
        brush.set_anti_alias(true);
        canvas.draw_rrect(outline, &brush);
        let mut stroke = ink(*edge);
        stroke
            .set_style(skia_safe::paint::Style::Stroke)
            .set_stroke_width(w as f32)
            .set_anti_alias(true);
        canvas.draw_rrect(outline, &stroke);
        canvas.restore_to_count(save);
    })?;
    Ok(true)
}

fn draw_box(
    canvas: &Canvas,
    dpr: f64,
    rect: Bounds,
    radii: Radii,
    widths: Option<[f64; 4]>,
    color: [u8; 4],
) {
    if color[3] == 0 || rect.width <= 0. || rect.height <= 0. {
        return;
    }
    let outer = shape(rect, radii, dpr);
    let mut paint = ink(color);
    paint.set_anti_alias(true);
    if let Some([t, r, b, l]) = widths {
        // 没有闭合的直角实线框按边依次绘制。相同不透明颜色的相邻边在转角处交叠，
        // 两次设备像素覆盖与对整块 L 形路径一次填色不同。透明框仍统一合成。
        if radii == [[0.; 2]; 4] && [t, r, b, l].contains(&0.) && color[3] == 255 {
            let Bounds {
                x,
                y,
                width: w,
                height: h,
            } = rect;
            for (x, y, width, height) in [
                (x, y, w, t),
                (x, y + h - b, w, b),
                (x, y, l, h),
                (x + w - r, y, r, h),
            ] {
                if width > 0. && height > 0. {
                    let edge = Rect::new(
                        (x * dpr) as f32,
                        (y * dpr) as f32,
                        ((x + width) * dpr) as f32,
                        ((y + height) * dpr) as f32,
                    );
                    canvas.draw_rect(edge, &paint);
                }
            }
            return;
        }
        let inner = Bounds {
            x: rect.x + l,
            y: rect.y + t,
            width: rect.width - l - r,
            height: rect.height - t - b,
        };
        if inner.width > 0. && inner.height > 0. {
            // 直角等宽边框沿半宽处描边。两重曲线相减在分数设备像素的
            // 内边缘会采用不同的覆盖率舍入，尤其是 1.5 倍设备缩放。
            if radii == [[0.; 2]; 4] && [t, r, b, l] == [t; 4] && t > 0. {
                let half = t / 2.;
                let mid = Rect::new(
                    ((rect.x + half) * dpr) as f32,
                    ((rect.y + half) * dpr) as f32,
                    ((rect.x + rect.width - half) * dpr) as f32,
                    ((rect.y + rect.height - half) * dpr) as f32,
                );
                paint
                    .set_style(skia_safe::paint::Style::Stroke)
                    .set_stroke_width((t * dpr) as f32);
                canvas.draw_rect(mid, &paint);
                return;
            }
            // Blink GraphicsContext::FillDRRect 对圆弧半径未受约束、四边等宽的
            // 简单圆角同样使用中线描边。宽度为一个设备像素时会进入 Skia 的细线栅格器。
            // https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/platform/graphics/graphics_context.cc
            if [t, r, b, l] == [t; 4]
                && t > 0.
                && radii
                    .iter()
                    .all(|&[rx, ry]| rx == ry && (rx == 0. || rx >= t))
            {
                let half = t * 0.5;
                let center = Bounds {
                    x: rect.x + half,
                    y: rect.y + half,
                    width: rect.width - t,
                    height: rect.height - t,
                };
                let outline = shape(center, inset_radii(radii, [half; 4]), dpr);
                paint
                    .set_style(skia_safe::paint::Style::Stroke)
                    .set_stroke_width((t * dpr) as f32);
                canvas.draw_rrect(outline, &paint);
                return;
            }
            canvas.draw_drrect(
                outer,
                shape(inner, inset_radii(radii, [t, r, b, l]), dpr),
                &paint,
            );
            return;
        }
    }
    canvas.draw_rrect(outer, &paint);
}

#[path = "skia_image.rs"]
mod skia_image;
#[path = "skia_svg.rs"]
mod skia_svg;

fn draw_image(
    canvas: &Canvas,
    dpr: f64,
    rect: Bounds,
    src: &str,
    patterns: &mut skia_svg::PatternCache,
) -> Result<(), String> {
    let x = (rect.x * dpr).round();
    let y = (rect.y * dpr).round();
    let w = ((rect.x + rect.width) * dpr - x).round() as u32;
    let h = ((rect.y + rect.height) * dpr - y).round() as u32;
    if w == 0 || h == 0 {
        return Ok(());
    }
    // 与默认路径共用带外部引用限制和解码预算的图像加载器。
    let source = Image::from_data_url(src)?;
    if let Some(tree) = source.vector_tree([w, h], [rect.width, rect.height])? {
        if patterns.draw(canvas, &tree, rect, dpr).is_some()
            || skia_svg::draw(canvas, &tree, rect, dpr)?
        {
            return Ok(());
        }
    }
    // Skia 的原生 N32 位图可走整数预乘 source-over。传递 RGBA8888 需要在合成时
    // 换序并重新量化，会使低透明度阴影在深色背景上的首级覆盖率丢失。
    let dims = (w as i32, h as i32);
    let (pixels, info) = if let Some(bitmap) = source.native_png(w, h) {
        let mut pixels = bitmap.clone();
        if ColorType::N32 == ColorType::BGRA8888 {
            for p in pixels.data_mut().chunks_exact_mut(4) {
                p.swap(0, 2);
            }
        }
        (pixels, ImageInfo::new_n32(dims, AlphaType::Premul, None))
    } else {
        (
            source.rasterize(w, h)?,
            ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None),
        )
    };
    let image =
        images::raster_from_data(&info, Data::new_copy(pixels.data()), info.min_row_bytes())
            .ok_or("Skia 无法创建图像")?;
    canvas.draw_image(image, (x as f32, y as f32), None);
    Ok(())
}

#[path = "windows_face.rs"]
mod windows_face;
use windows_face::{instanced, weighted};

#[path = "skia_glyphs.rs"]
mod skia_glyphs;

/// 仅校准直立竖排。Blink 的竖排原点（无 VORG 时）取 `SkFontGetBoundsForGlyph` 的顶边：
/// CSS 字号下 `SkGlyph` 的整数边界。布局只能按设计轮廓 yMax 估计（`ceil(yMax · 字号 / upem)`），
/// 这里换成 DirectWrite 的实际顶边。与 `glyph_mask` 的 Fontations 字体同一公式：
/// 差值是字形局部 y 向的 CSS px，经字形变换的线性部分 `(c, d)` 映射到视口，再乘 DPR。
/// vmtx 边距已计入布局，这里不再添加。
#[allow(clippy::too_many_arguments)]
fn align_vertical_ink(
    face: &Typeface,
    source: &fl_engine::fonts::LoadedFont,
    weight: u16,
    size: f64,
    ids: &[u16],
    positions: &mut [Point],
    dpr: f64,
    linear: Linear,
) {
    let Some(design) = source.rustybuzz_face(weight) else {
        return;
    };
    let tables = design.tables();
    if tables.glyf.is_none() || tables.vmtx.is_none() || tables.vorg.is_some() {
        return;
    }
    let size = (size as f32 * 100.).floor() / 100.;
    let mut measurement = Font::new(face.clone(), size);
    measurement
        .set_subpixel(true)
        .set_hinting(FontHinting::Normal)
        .set_edging(Edging::SubpixelAntiAlias);
    let mut bounds = vec![Rect::default(); ids.len()];
    measurement.get_bounds(ids, &mut bounds, None);
    let scale = f64::from(size) / f64::from(design.units_per_em());
    for ((&id, point), ink) in ids.iter().zip(positions).zip(bounds) {
        if ink.is_empty() {
            continue;
        }
        if let Some(bbox) = design.glyph_bounding_box(rustybuzz::ttf_parser::GlyphId(id)) {
            let estimated = (f64::from(bbox.y_max) * scale).ceil();
            let [sx, sy] =
                crate::glyph_mask::shift_in_viewport(linear, -f64::from(ink.top) - estimated);
            point.x += (sx * dpr) as f32;
            point.y += (sy * dpr) as f32;
        }
    }
}

fn device_phase(x: f64) -> f32 {
    ((4. * x + 0.5).floor() * 0.25) as f32
}

/// Skia `SkStrikeSpec::ShouldDrawAsPath` 的尺寸条件：文字矩阵（字号 × 字体缩放、斜切 × 画布变换）
/// 任一列向量的长度超过 256 设备像素时，位图设备（`SkGlyphRunListPainterCPU::drawForBitmapDevice`）
/// 不建字形遮罩缓存，而是取 `SkStrikeSpec::MakePath` 的轮廓，在原始位置上按抗锯齿填充。
/// 轮廓分支既不量化到四分之一像素相位，也不把纵向基线取整。
///
/// 这里只用于未变换（`linear` 为单位阵）或侧转 90°（`[0, 1, -1, 0]`）的字形，
/// 两种情况下文字矩阵的两列长度都等于设备字号；画布本身在绘制字形时没有其他变换。
fn skia_draws_glyphs_as_paths(device_size: f32) -> bool {
    const MEMORY_LIMIT: f32 = 256.;
    device_size * device_size > MEMORY_LIMIT * MEMORY_LIMIT
}

#[allow(clippy::too_many_arguments)]
fn draw_glyphs(
    canvas: &Canvas,
    dpr: f64,
    face: &Typeface,
    size: f64,
    linear: Linear,
    glyphs: &[PositionedGlyph],
    color: [u8; 4],
    source: &fl_engine::fonts::LoadedFont,
    weight: u16,
    embolden: bool,
) -> Result<(), String> {
    if glyphs.is_empty() || color[3] == 0 || size == 0. {
        return Ok(());
    }
    // 横排绘制与整形使用同一份缓存字号，保留 CSS 尺寸和设备像素之间的换算次序。
    let horizontal = linear[1] == 0. && glyphs.iter().all(|g| g.y_advance == 0.);
    let size = if horizontal {
        fl_engine::fonts::cached_font_size(size)
    } else {
        size
    };
    let device_size = (size * dpr) as f32;
    let mut font = Font::new(face.clone(), device_size);
    font.set_subpixel(true)
        .set_hinting(FontHinting::Normal)
        .set_edging(Edging::SubpixelAntiAlias);
    // 正常水平轴使用 Skia 的四分之一像素字形缓存相位。在 f64 中先取相位，
    // 避免把视口绝对坐标先转 f32 后，接近 1/8 像素的笔尖被进位到下一相位。
    // 变换文字在应用矩阵后才能确定设备像素位置，留给 Skia 处理；`push_transform`
    // 分组里画布矩阵不是单位矩阵，局部坐标上的相位没有意义，同样交给 Skia
    // （旋转、斜切时两个轴都取四分之一相位并关闭 hinting）。
    // 设备字号超过 256px 时 Skia 改按轮廓在精确位置填充（见
    // [`skia_draws_glyphs_as_paths`]），此时没有缓存相位，预先量化会让字形整体错开
    // 最多 1/8 设备像素；Chrome 同样走轮廓分支，字形落在未量化的笔尖上。
    let untransformed = canvas.local_to_device_as_3x3().is_identity();
    let as_paths = skia_draws_glyphs_as_paths(device_size);
    let phase = untransformed && horizontal && linear == [1., 0., 0., 1.] && !as_paths;
    let count = face.count_glyphs();
    let mut ids = Vec::with_capacity(glyphs.len());
    let mut positions = Vec::with_capacity(glyphs.len());
    for glyph in glyphs {
        if usize::from(glyph.glyph_id) >= count {
            return Err("字形编号越界".into());
        }
        ids.push(glyph.glyph_id);
        let x = glyph.x * dpr;
        let x = if phase { device_phase(x) } else { x as f32 };
        let y = glyph.y * dpr;
        // 侧转文字的字形局部 x 轴对应视口 y 轴，也要在转 f32 之前确定缓存相位。
        let y = if untransformed && linear == [0., 1., -1., 0.] && !as_paths {
            device_phase(y)
        } else {
            y as f32
        };
        positions.push(Point::new(x, y));
    }
    let [a, b, c, d] = linear.map(|k| k as f32);
    // 竖排直立 run 经 TTB 整形，水平前进量为零。侧转的拉丁文字仍是横排整形。
    // 竖排原点在布局（CSS 字号、变换之前）确定，变换只作用于结果，所以任何变换下都要校准。
    if glyphs.iter().all(|g| g.x_advance == 0.) && glyphs.iter().any(|g| g.y_advance < 0.) {
        align_vertical_ink(
            face,
            source,
            weight,
            size,
            &ids,
            &mut positions,
            dpr,
            linear,
        );
    }
    let save = canvas.save();
    let compressed = b == 0. && c == 0. && d == 1. && a > 0. && a < 1.;
    // 合成粗体：Blink 的 SkFont 字号是 CSS px，DPR 由画布矩阵施加，Skia 按 SkFont 字号
    // 插值伪粗体的描边宽度。字号里已乘 DPR 时描边会按设备字号插值，因此改在 CSS 坐标里画。
    font.set_embolden(embolden);
    if embolden && !compressed {
        font.set_size(size as f32);
        for p in &mut positions {
            p.x /= dpr as f32;
            p.y /= dpr as f32;
        }
        canvas.scale((dpr as f32, dpr as f32));
    }
    if compressed {
        // 横向压缩在 CSS 坐标中进行，再整体映射到设备像素。把 DPR 提前
        // 乘进字号会改变 DirectWrite 对纵中横缩放字形的栅格化。
        font.set_size(size as f32);
        let scale_x = a * dpr as f32;
        for p in &mut positions {
            p.x /= scale_x;
            p.y /= dpr as f32;
        }
        canvas.scale((scale_x, dpr as f32));
    } else if b == 0. && d == 1. && a > 0. {
        font.set_scale_x(a).set_skew_x(c);
    } else {
        // 字形原点已经包含偏移和变换。逆映射后再施加画布变换，只让字形本身缩放、旋转。
        let transform = Matrix::new_all(a, c, 0., b, d, 0., 0., 0., 1.);
        let Some(inverse) = transform.invert() else {
            canvas.restore_to_count(save);
            return Ok(());
        };
        inverse.map_points_inplace(&mut positions);
        canvas.concat(&transform);
    }
    canvas.draw_glyphs_at(&ids, positions.as_slice(), (0., 0.), &font, &ink(color));
    canvas.restore_to_count(save);
    Ok(())
}

/// 图层栈条目。`Save` 记录当前画布上的保存点；`Shadow` 表示随后的命令画进独立的
/// 透明表面，出栈时再按投影合成到下一层画布。
/// 投影已按进入时的画布矩阵映射（偏移经线性部分，模糊按行列式平方根，同通用绘制端）。
enum Saved {
    Save(usize),
    Shadow(Vec<DropShadow>),
    /// fl-display/2 `push_effect`：独立透明表面，出栈时滤镜后按透明度与混合模式合成。
    /// 滤镜同投影，已按进入时的画布矩阵映射。
    Effect(f64, BlendMode, Vec<FilterOp>),
}

/// 直接使用 Skia 的混合模式，与 Chromium 合成效果层时相同。
fn sk_blend(mode: BlendMode) -> skia_safe::BlendMode {
    use skia_safe::BlendMode as B;
    match mode {
        BlendMode::Normal => B::SrcOver,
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
        BlendMode::PlusLighter => B::Plus,
    }
}

/// 画布矩阵（「CSS px × DPR → 设备像素」）换成 CSS px 之间的绘制空间。
fn canvas_space(canvas: &Canvas, dpr: f64) -> crate::transform_raster::Space {
    let m = canvas.local_to_device_as_3x3();
    let k = |i: usize| f64::from(m[i]);
    crate::transform_raster::Space([k(0), k(1), k(2) / dpr, k(3), k(4), k(5) / dpr, 0., 0., 1.])
}

/// 把画布读回为预乘 RGBA8，供两端共用的滤镜运算使用。
fn read_rgba(canvas: &Canvas, dims: (i32, i32)) -> Result<Vec<u8>, String> {
    let rgba = ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None);
    let mut pixels = vec![0u8; dims.0 as usize * dims.1 as usize * 4];
    if !canvas.read_pixels(&rgba, &mut pixels, rgba.min_row_bytes(), (0, 0)) {
        return Err("无法读回效果图层".into());
    }
    Ok(pixels)
}

fn rgba_image(pixels: &[u8], dims: (i32, i32)) -> Result<skia_safe::Image, String> {
    let info = ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None);
    images::raster_from_data(&info, Data::new_copy(pixels), info.min_row_bytes())
        .ok_or_else(|| "Skia 无法创建效果图像".to_owned())
}

/// `push_effect` 入栈：读取父层像素，运行背景滤镜，按边框盒圆角裁剪画入新表面底部。
fn backdrop_layer(
    parent: &Canvas,
    layer: &mut skia_safe::Surface,
    dims: (i32, i32),
    frame: &Frame,
    backdrop: &[FilterOp],
    clip: Option<&Clip>,
) -> Result<(), String> {
    let Some(clip) = clip.filter(|_| !backdrop.is_empty()) else {
        return Ok(());
    };
    let (w, h) = (dims.0 as usize, dims.1 as usize);
    let mut pixels = read_rgba(parent, dims)?;
    // 裁剪在局部坐标里：作用范围取经画布矩阵映射后的外包矩形，滤镜参数同样映射。
    let space = canvas_space(parent, frame.dpr);
    let region = effect::device_region(
        &space.map_bounds(&clip.rect, clip.transform),
        frame.dpr,
        w,
        h,
    );
    effect::apply(
        &mut pixels,
        w,
        h,
        frame.dpr,
        &space.map_filters(backdrop),
        &frame.images,
        region,
        Edge::Mirror,
    );
    let image = rgba_image(&pixels, dims)?;
    let canvas = layer.canvas();
    let save = canvas.save();
    // 图层表面沿用父画布矩阵：圆角裁剪按局部坐标施加，像素按设备坐标贴回。
    match clip.transform {
        None => {
            canvas.clip_rrect(shape(clip.rect, clip.radii, frame.dpr), None, true);
        }
        Some([a, b, cc, d, e, f]) => {
            let px = |v: f64| (v * frame.dpr) as f32;
            canvas.concat(&Matrix::new_all(
                px(a),
                px(cc),
                px(e),
                px(b),
                px(d),
                px(f),
                0.,
                0.,
                1.,
            ));
            canvas.clip_rrect(shape(clip.rect, clip.radii, 1.), None, true);
        }
    }
    canvas.reset_matrix();
    canvas.draw_image(image, (0., 0.), None);
    canvas.restore_to_count(save);
    Ok(())
}

/// `push_effect` 出栈：读回图层运行滤镜链，再以 Skia 原生的透明度与混合模式画到父层。
fn composite_effect(
    parent: &Canvas,
    layer: &mut skia_safe::Surface,
    dims: (i32, i32),
    frame: &Frame,
    (opacity, blend, filter): (f64, BlendMode, &[FilterOp]),
) -> Result<(), String> {
    if !opacity.is_finite() || opacity <= 0. {
        return Ok(());
    }
    let (w, h) = (dims.0 as usize, dims.1 as usize);
    let mut pixels = read_rgba(layer.canvas(), dims)?;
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
    let image = rgba_image(&pixels, dims)?;
    let mut paint = Paint::default();
    paint.set_alpha_f(opacity.clamp(0., 1.) as f32);
    paint.set_blend_mode(sk_blend(blend));
    // 图层像素已在设备坐标：暂时撤掉父层的分组矩阵，父层裁剪仍然生效。
    let save = parent.save();
    parent.reset_matrix();
    parent.draw_image(image, (0., 0.), Some(&paint));
    parent.restore_to_count(save);
    Ok(())
}

/// fl-display/2 `push_path`：视口 CSS px 路径映射到设备像素。
fn clip_path(rule: FillRule, verbs: &[PathVerb], dpr: f64) -> skia_safe::Path {
    let px = |[x, y]: [f64; 2]| Point::new((x * dpr) as f32, (y * dpr) as f32);
    let mut path = skia_safe::PathBuilder::new();
    path.set_fill_type(match rule {
        FillRule::Nonzero => skia_safe::PathFillType::Winding,
        FillRule::Evenodd => skia_safe::PathFillType::EvenOdd,
    });
    for verb in verbs {
        match *verb {
            PathVerb::Move { to } => {
                path.move_to(px(to));
            }
            PathVerb::Line { to } => {
                path.line_to(px(to));
            }
            PathVerb::Quad { ctrl, to } => {
                path.quad_to(px(ctrl), px(to));
            }
            PathVerb::Cubic { ctrl: [a, b], to } => {
                path.cubic_to(px(a), px(b), px(to));
            }
            PathVerb::Close => {
                path.close();
            }
        }
    }
    path.detach()
}

/// fl-display/2 `stroke`：路径与 Blink `Path::AddRoundedRect` 相同，即
/// `addRRect(rrect, kCW, 0)`，虚线效果从起点按相位 0 展开。
#[allow(clippy::too_many_arguments)]
fn stroke_round_rect(
    canvas: &Canvas,
    dpr: f64,
    rect: Bounds,
    radii: Radii,
    width: f64,
    color: [u8; 4],
    dash: Option<[f64; 2]>,
    round_cap: bool,
) {
    let outline = shape(rect, radii, dpr);
    if color[3] == 0 || outline.is_empty() || !width.is_finite() || width <= 0. {
        return;
    }
    let mut builder = skia_safe::PathBuilder::new();
    builder.add_rrect(outline, skia_safe::PathDirection::CW, 0);
    let path = builder.detach();
    let mut paint = ink(color);
    paint
        .set_anti_alias(true)
        .set_style(skia_safe::paint::Style::Stroke)
        .set_stroke_width((width * dpr) as f32)
        .set_stroke_cap(if round_cap {
            skia_safe::paint::Cap::Round
        } else {
            skia_safe::paint::Cap::Butt
        });
    if let Some([on, off]) = dash {
        let intervals = [(on * dpr) as f32, (off * dpr) as f32];
        let Some(effect) = skia_safe::PathEffect::dash(&intervals, 0.) else {
            return;
        };
        paint.set_path_effect(effect);
    }
    canvas.draw_path(&path, &paint);
}

/// 读回投影图层，用两端共用的整数实现合成后画到父画布。
/// 图层表面没有 LCD 像素排列，与 Chromium 透明滤镜层里的文字一样走灰阶抗锯齿。
fn composite_shadow(
    parent: &Canvas,
    layer: &mut skia_safe::Surface,
    dims: (i32, i32),
    dpr: f64,
    shadows: &[DropShadow],
) -> Result<(), String> {
    let (w, h) = (dims.0 as usize, dims.1 as usize);
    let rgba = ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None);
    let mut pixels = vec![0u8; w * h * 4];
    if !layer
        .canvas()
        .read_pixels(&rgba, &mut pixels, rgba.min_row_bytes(), (0, 0))
    {
        return Err("无法读回投影图层".into());
    }
    let Some(out) = drop_shadow::compose(&pixels, w, h, dpr, shadows) else {
        return Ok(());
    };
    let info = ImageInfo::new(
        (out.width as i32, out.height as i32),
        ColorType::RGBA8888,
        AlphaType::Premul,
        None,
    );
    let image = images::raster_from_data(&info, Data::new_copy(&out.pixels), info.min_row_bytes())
        .ok_or("Skia 无法创建投影图像")?;
    // 合成结果已在设备像素：暂时撤掉父层的分组矩阵，父层裁剪仍然生效。
    parent.save();
    parent.reset_matrix();
    parent.draw_image(image, (out.x as f32, out.y as f32), None);
    parent.restore();
    Ok(())
}

/// `-webkit-text-stroke`：Blink 以描边画笔绘制同一组字形（Skia 走字形路径），
/// 笔宽为 CSS px 乘以 DPR，斜接上限 4，平头端点。
#[allow(clippy::too_many_arguments)]
fn draw_glyph_stroke(
    canvas: &Canvas,
    dpr: f64,
    face: &Typeface,
    size: f64,
    linear: Linear,
    glyphs: &[PositionedGlyph],
    color: [u8; 4],
    width: f64,
) -> Result<(), String> {
    use skia_safe::paint;
    if glyphs.is_empty() || color[3] == 0 || size == 0. || width <= 0. {
        return Ok(());
    }
    let mut font = Font::new(face.clone(), (size * dpr) as f32);
    font.set_subpixel(true)
        .set_hinting(FontHinting::Normal)
        .set_edging(Edging::AntiAlias);
    let count = face.count_glyphs();
    let mut ids = Vec::with_capacity(glyphs.len());
    let mut positions = Vec::with_capacity(glyphs.len());
    for glyph in glyphs {
        if usize::from(glyph.glyph_id) >= count {
            return Err("字形编号越界".into());
        }
        ids.push(glyph.glyph_id);
        positions.push(Point::new((glyph.x * dpr) as f32, (glyph.y * dpr) as f32));
    }
    let mut brush = ink(color);
    brush
        .set_anti_alias(true)
        .set_style(paint::Style::Stroke)
        .set_stroke_width((width * dpr) as f32)
        .set_stroke_miter(4.)
        .set_stroke_cap(paint::Cap::Butt)
        .set_stroke_join(paint::Join::Miter);
    let save = canvas.save();
    if linear != [1., 0., 0., 1.] {
        // 与填充相同：字形原点已含变换，逆映射后由画布变换只作用于轮廓。
        let [a, b, c, d] = linear.map(|k| k as f32);
        let transform = Matrix::new_all(a, c, 0., b, d, 0., 0., 0., 1.);
        let Some(inverse) = transform.invert() else {
            canvas.restore_to_count(save);
            return Ok(());
        };
        inverse.map_points_inplace(&mut positions);
        canvas.concat(&transform);
    }
    canvas.draw_glyphs_at(&ids, positions.as_slice(), (0., 0.), &font, &brush);
    canvas.restore_to_count(save);
    Ok(())
}

/// 帧字体条目对应的 Skia 字体实例，按 (字体, 字重) 缓存。fl-display/2：条目带实例坐标时
/// 按坐标实例化（忽略字重），否则按字重设 wght。
fn instance_face<'m>(
    instances: &'m mut BTreeMap<(usize, u16), Typeface>,
    faces: &[Typeface],
    key: &fl_engine::frame::FontKey,
    font: usize,
    weight: u16,
) -> Result<&'m Typeface, String> {
    use std::collections::btree_map::Entry;
    Ok(match instances.entry((font, weight)) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => {
            let base = faces.get(font).ok_or("字体索引越界")?;
            e.insert(if key.variations.is_empty() {
                weighted(base, key.face_index, weight)?
            } else {
                let coords: Vec<([u8; 4], f32)> = key
                    .variations
                    .iter()
                    .filter_map(|v| Some((v.tag_bytes()?, v.value)))
                    .collect();
                instanced(base, key.face_index, &coords)?
            })
        }
    })
}

pub(crate) fn draw(frame: &Frame, fonts: &FontRegistry) -> Result<Pixmap, String> {
    render(frame, fonts, true)
}

/// 合成层分组：与通用绘制端共用 cc 的栅格比例、双线性采样与边缘抗锯齿
/// （`transform_raster::composite_group`），层内容由本绘制端在透明画布上栅格化，
/// 结果按设备坐标叠到画布上，仍受当前裁剪与图层约束。
fn composite_layer(
    canvas: &Canvas,
    frame: &Frame,
    fonts: &FontRegistry,
    group: &[Command],
    matrix: &[f64; 9],
    dims: (i32, i32),
) -> Result<(), String> {
    let dpr = frame.dpr;
    // 画布矩阵把「CSS px × DPR」映射到设备像素，行主序与 `Projective` 一致。
    let ctm = canvas.local_to_device_as_3x3();
    let ctm: [f64; 9] = std::array::from_fn(|i| f64::from(ctm[i]));
    let device = fl_engine::transform3d::projective_mul(
        &ctm,
        &fl_engine::transform3d::projective_mul(&[dpr, 0., 0., 0., dpr, 0., 0., 0., 1.], matrix),
    );
    let mut layer = Pixmap::new(dims.0 as u32, dims.1 as u32).ok_or("无法分配合成层")?;
    crate::transform_raster::composite_group(
        &mut layer,
        group,
        &device,
        dpr,
        &mut |local, viewport, scale| {
            let sub = Frame {
                schema: frame.schema.clone(),
                viewport,
                dpr: scale,
                fonts: frame.fonts.clone(),
                images: frame.images.clone(),
                commands: local.to_vec(),
            };
            render(&sub, fonts, false)
        },
    )?;
    let info = ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None);
    let row_bytes = info.min_row_bytes();
    let image = images::raster_from_data(&info, Data::new_copy(layer.data()), row_bytes)
        .ok_or("无法创建合成层图像")?;
    let save = canvas.save();
    canvas.reset_matrix();
    canvas.draw_image(&image, (0., 0.), None);
    canvas.restore_to_count(save);
    Ok(())
}

/// `opaque` 为假时在透明画布上绘制合成层内容：cc 不给非不透明、带变换的层开 LCD 文字，
/// 所以像素排列设为未知，字形退回灰阶抗锯齿。
fn render(frame: &Frame, fonts: &FontRegistry, opaque: bool) -> Result<Pixmap, String> {
    if !ACCEPTED_SCHEMAS.contains(&frame.schema.as_str()) {
        return Err("未知绘制协议".into());
    }
    // 与通用 CPU 端同一入口校验：clip_layer 的命令数不越过命令表末尾。
    crate::painter::validate_commands(&frame.commands)?;
    let dpr = frame.dpr;
    let [w, h] = frame.viewport.map(|v| (v * dpr).round() as u32);
    let pixels = u64::from(w) * u64::from(h);
    if w == 0 || h == 0 || pixels > 64 * 1024 * 1024 {
        return Err(format!("不可分配的画布尺寸 {w}×{h}"));
    }
    let dims = (w as i32, h as i32);
    let alpha = if opaque {
        AlphaType::Opaque
    } else {
        AlphaType::Premul
    };
    let info = ImageInfo::new_n32(dims, alpha, None);
    let folded;
    let commands = if frame
        .commands
        .iter()
        .any(|c| matches!(c, Command::Push { fold: true, .. }))
    {
        folded = fold_commands(&frame.commands);
        folded.as_slice()
    } else {
        frame.commands.as_slice()
    };
    let geometry = if opaque {
        PixelGeometry::RGBH
    } else {
        PixelGeometry::Unknown
    };
    let props = SurfaceProps::new_with_text_properties(Default::default(), geometry, 1., 0.);
    let mut surface = surfaces::raster(&info, None, Some(&props)).ok_or("Skia 无法创建画布")?;
    surface.canvas().clear(if opaque {
        Color::WHITE
    } else {
        Color::TRANSPARENT
    });
    // 投影图层各自的透明表面，按入栈顺序排列。
    let mut layers: Vec<skia_safe::Surface> = Vec::new();
    let manager = FontMgr::new();
    let faces = frame
        .fonts
        .iter()
        .map(|key| {
            let file = fonts
                .get(&key.family)
                .filter(|f| key.verify(f))
                .ok_or_else(|| format!("字体摘要或索引不符 {}", key.family))?;
            let data = Data::new_copy(file.data.as_slice());
            manager
                .new_from_data(data, key.face_index)
                .ok_or_else(|| format!("Skia 无法读取字体 {}", key.family))
        })
        .collect::<Result<Vec<_>, String>>()?;
    // Blink 在 Windows 上把 CBDT、COLRv1、sbix、CFF2、avar2 网页字体交给 Fontations，其余走 DirectWrite。
    let fontations = frame
        .fonts
        .iter()
        .map(|key| {
            fonts
                .get(&key.family)
                .is_some_and(|f| skia_glyphs::fontations_routed(f.data.as_slice()))
        })
        .collect::<Vec<_>>();
    let mut text = crate::glyph_mask::Cache::new(crate::glyph_mask::Platform::Windows);
    let mut patterns = skia_svg::PatternCache::default();
    let mut instances = BTreeMap::new();
    let mut saves: Vec<Saved> = Vec::new();
    // 与 `saves` 平行：该层是否开了透明图层（含投影图层的独立表面）。Skia 在透明图层里不出 LCD 文字。
    let mut layered: Vec<bool> = Vec::new();
    let mut consumed = None;
    let mut next_index = 0;
    // `bleed.clip_layer` 打开的图层：(结束下标, 保存计数, 外框, 半径)。
    let mut clip_layer: Option<(usize, usize, Bounds, Radii)> = None;
    for (index, command) in commands.iter().enumerate() {
        if let Some((end, count, ..)) = clip_layer {
            if index >= end {
                match layers.last_mut() {
                    Some(layer) => layer.canvas(),
                    None => surface.canvas(),
                }
                .restore_to_count(count);
                clip_layer = None;
            }
        }
        if index < next_index || consumed == Some(index) {
            continue;
        }
        let canvas = match layers.last_mut() {
            Some(layer) => layer.canvas(),
            None => surface.canvas(),
        };
        match command {
            Command::Push { opacity, clip, .. } => {
                if skia_border::draw(canvas, dpr, &commands[index..])? {
                    next_index = index + 12;
                    continue;
                }
                if pixels * (saves.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                saves.push(Saved::Save(canvas.save()));
                if let Some(c) = clip {
                    clip_round_rect(canvas, c, dpr, skia_safe::ClipOp::Intersect);
                }
                let layer = *opacity < 1. || clip.is_none();
                if layer {
                    canvas.save_layer_alpha_f(None, opacity.clamp(0., 1.) as f32);
                }
                layered.push(layer);
            }
            Command::PushShadow { shadows } => {
                if pixels * (saves.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                let transparent = ImageInfo::new_n32(dims, AlphaType::Premul, None);
                let mut layer =
                    surfaces::raster(&transparent, None, None).ok_or("Skia 无法创建投影图层")?;
                // `push_transform` 分组内的投影层沿用当前画布矩阵，层内内容与分组外一样变换。
                layer.canvas().set_matrix(&canvas.local_to_device());
                let m = canvas.local_to_device_as_3x3();
                let space = crate::transform_raster::Space([
                    f64::from(m[0]),
                    f64::from(m[1]),
                    0.,
                    f64::from(m[3]),
                    f64::from(m[4]),
                    0.,
                    0.,
                    0.,
                    1.,
                ]);
                saves.push(Saved::Shadow(space.map_shadows(shadows)));
                layered.push(true);
                layers.push(layer);
            }
            Command::PushTransform { matrix: m, layer } => {
                // 有合成层或射影矩阵：先局部栅格化，再按 cc 的方式采样合成。
                if !crate::transform_raster::draws_in_place(m, *layer) {
                    let end = crate::transform_raster::group_end(commands, index)?;
                    composite_layer(canvas, frame, fonts, &commands[index + 1..end], m, dims)?;
                    next_index = end + 1;
                    continue;
                }
                // 命令坐标是 CSS px、绘制时乘 DPR，所以设备矩阵为 S(dpr)·M·S(1/dpr)。
                // 没有合成层的仿射分组与 Blink 一样把矩阵并入画布，在变换下直接绘制。
                saves.push(Saved::Save(canvas.save()));
                layered.push(false);
                let d = dpr as f32;
                let k = |v: f64| v as f32;
                canvas.concat(&Matrix::new_all(
                    k(m[0]),
                    k(m[1]),
                    k(m[2]) * d,
                    k(m[3]),
                    k(m[4]),
                    k(m[5]) * d,
                    k(m[6]) / d,
                    k(m[7]) / d,
                    k(m[8]),
                ));
            }
            Command::PushEffect {
                opacity,
                blend,
                filter,
                backdrop,
                clip,
            } => {
                if pixels * (saves.len() as u64 + 3) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                let transparent = ImageInfo::new_n32(dims, AlphaType::Premul, None);
                let mut layer =
                    surfaces::raster(&transparent, None, None).ok_or("Skia 无法创建效果图层")?;
                // `push_transform` 分组内的效果层沿用当前画布矩阵（同投影图层）。
                layer.canvas().set_matrix(&canvas.local_to_device());
                backdrop_layer(canvas, &mut layer, dims, frame, backdrop, clip.as_ref())?;
                let filter = canvas_space(canvas, dpr).map_filters(filter);
                saves.push(Saved::Effect(*opacity, *blend, filter));
                layered.push(true);
                layers.push(layer);
            }
            Command::PushPath {
                fill_rule,
                path,
                antialias,
            } => {
                if pixels * (saves.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                saves.push(Saved::Save(canvas.save()));
                layered.push(false);
                canvas.clip_path(&clip_path(*fill_rule, path, dpr), None, *antialias);
            }
            Command::PushOutside { clip } => {
                if pixels * (saves.len() as u64 + 2) > 128 * 1024 * 1024 {
                    return Err("图层内存预算不足".into());
                }
                saves.push(Saved::Save(canvas.save()));
                layered.push(false);
                clip_round_rect(canvas, clip, dpr, skia_safe::ClipOp::Difference);
            }
            Command::Stroke {
                rect,
                radii,
                width,
                color,
                dash,
                round_cap,
                ..
            } => {
                let _raster_pipeline = RasterPipelineSource::enter(canvas, command);
                stroke_round_rect(
                    canvas, dpr, *rect, *radii, *width, *color, *dash, *round_cap,
                );
            }
            Command::Pop => {
                layered.pop();
                match saves.pop().ok_or("图层栈下溢")? {
                    Saved::Save(count) => {
                        canvas.restore_to_count(count);
                    }
                    Saved::Shadow(shadows) => {
                        let mut layer = layers.pop().ok_or("图层栈下溢")?;
                        let parent = match layers.last_mut() {
                            Some(layer) => layer.canvas(),
                            None => surface.canvas(),
                        };
                        composite_shadow(parent, &mut layer, dims, dpr, &shadows)?;
                    }
                    Saved::Effect(opacity, blend, filter) => {
                        let mut layer = layers.pop().ok_or("图层栈下溢")?;
                        let parent = match layers.last_mut() {
                            Some(layer) => layer.canvas(),
                            None => surface.canvas(),
                        };
                        composite_effect(
                            parent,
                            &mut layer,
                            dims,
                            frame,
                            (opacity, blend, &filter),
                        )?;
                    }
                }
            }
            Command::Box {
                rect,
                radii,
                widths,
                color,
                bleed,
                source,
                ..
            } => {
                // 带 source 的盒在本分支内走光栅流水线（离开作用域时恢复画布状态）。
                let raster_pipeline = RasterPipelineSource::enter(canvas, command);
                // `bleed.clip_layer` 图层里的同色实线边框（快速路径）：外框已按 AA 裁剪，
                // `DrawBleedAdjustedDRRect` 改画内框的反向填充，外沿只经图层裁剪抗锯齿一次。
                // 其余边框（缺边的复杂路径、分色条带）照常绘制，外框裁剪再作用一次（已知差异）。
                if let (Some((_, _, outer, corners)), Some(w)) = (clip_layer, widths) {
                    if outer == *rect && corners == *radii && w.iter().all(|v| *v > 0.) {
                        if color[3] != 0 {
                            let [t, r, b, l] = *w;
                            let inner = Bounds {
                                x: rect.x + l,
                                y: rect.y + t,
                                width: rect.width - l - r,
                                height: rect.height - t - b,
                            };
                            let mut path = skia_safe::Path::rrect(
                                shape(inner, inset_radii(*radii, *w), dpr),
                                None,
                            );
                            path.set_fill_type(skia_safe::PathFillType::InverseWinding);
                            let mut paint = ink(*color);
                            paint.set_anti_alias(true);
                            canvas.draw_path(&path, &paint);
                        }
                        continue;
                    }
                }
                // `kBackgroundBleedClipLayer`（frame 端按 ComputeBleedAvoidance 给出）：外框 AA 裁剪后
                // 开透明图层，背景按直角矩形填充（`is_rounded_fill` 为假），其后 `commands` 条命令
                // 画在图层里，到结束下标时按同一裁剪回写。
                if let (None, Some(BoxBleed::ClipLayer { commands: n }), None) =
                    (widths, bleed, clip_layer)
                {
                    // 图层跨越其后的命令，先退出光栅流水线状态再开图层，图层里的背景重新进入。
                    drop(raster_pipeline);
                    let count = canvas.save();
                    canvas.clip_rrect(
                        shape(*rect, *radii, dpr),
                        skia_safe::ClipOp::Intersect,
                        true,
                    );
                    canvas.save_layer(&skia_safe::canvas::SaveLayerRec::default());
                    let _raster_pipeline = RasterPipelineSource::enter(canvas, command);
                    draw_box(canvas, dpr, *rect, [[0.; 2]; 4], None, *color);
                    // 帧入口已校验 n 不越过命令表末尾，结束下标不会溢出。
                    clip_layer = Some((index + 1 + n, count, *rect, *radii));
                    continue;
                }
                // `kBackgroundBleedShrinkBackground`（frame 端给出内缩宽度与比例）：背景按
                // `UsedWidth · fraction` 内缩，先填满圆角再描边会在外弧叠加两次抗锯齿覆盖，漏出
                // 错误的背景色。紧随其后的同一外框、四边齐全的边框在同一分块里画。
                // https://chromium.googlesource.com/chromium/src/+/158.0.8127.88/third_party/blink/renderer/core/paint/box_painter_base.cc
                if let (
                    None,
                    Some(BoxBleed::ShrinkBackground {
                        widths: used,
                        fraction,
                    }),
                ) = (widths, bleed)
                {
                    // 内缩后的圆角矩形不可渲染：`RoundedInnerRectClipper` 逐角 AA 裁剪后按直角矩形
                    // 填充（同 `layers::shrunk_background`），边框由其后的命令照常绘制。
                    let outer = [rect.x, rect.y, rect.width, rect.height];
                    let (sb, sr) = crate::bleed::shrink_background(outer, *radii, *used, *fraction);
                    if sr.iter().any(|c| c[0] != 0. || c[1] != 0.)
                        && !crate::layers::renderable(sb, sr)
                    {
                        let as_bounds = |[x, y, width, height]: [f64; 4]| Bounds {
                            x,
                            y,
                            width,
                            height,
                        };
                        let save = canvas.save();
                        for (cb, cr) in crate::bleed::rounded_inner_rect_clips(outer, sb, sr) {
                            canvas.clip_rrect(
                                shape(as_bounds(cb), cr, dpr),
                                skia_safe::ClipOp::Intersect,
                                true,
                            );
                        }
                        draw_box(canvas, dpr, as_bounds(sb), [[0.; 2]; 4], None, *color);
                        canvas.restore_to_count(save);
                        continue;
                    }
                    let stroke = match commands.get(index + 1) {
                        Some(Command::Box {
                            rect: outer,
                            radii: corners,
                            widths: Some(stroke),
                            color: edge,
                            source: None,
                            ..
                        }) if outer == rect && corners == radii && source.is_none() => {
                            Some((*stroke, *edge))
                        }
                        _ => None,
                    };
                    // 缺边的圆角需要独立裁剪侧边斜接，交给后续边框命令绘制。
                    let complete = stroke.filter(|(w, _)| w.iter().all(|v| *v > 0.));
                    let fraction = *fraction as f32;
                    let middle = used.map(|v| f64::from(v as f32 * fraction));
                    let [t, r, b, l] = middle;
                    let inside = Bounds {
                        x: rect.x + l,
                        y: rect.y + t,
                        width: rect.width - l - r,
                        height: rect.height - t - b,
                    };
                    let limits = Rect::new(
                        (rect.x * dpr) as f32,
                        (rect.y * dpr) as f32,
                        ((rect.x + rect.width) * dpr) as f32,
                        ((rect.y + rect.height) * dpr) as f32,
                    );
                    skia_controls::paint(canvas, limits, |target| {
                        let save = target.save();
                        target.scale((dpr as f32, dpr as f32));
                        skia_border::fill(target, inside, inset_radii(*radii, middle), *color);
                        if let Some((stroke, edge)) = complete {
                            draw_box(target, 1., *rect, *radii, Some(stroke), edge);
                        }
                        target.restore_to_count(save);
                    })?;
                    if complete.is_some() {
                        consumed = Some(index + 1);
                    }
                    continue;
                }
                // 同一外框不透明填充后紧接另一不透明填充或边框，不能在两次
                // source-over 之间透出被完全覆盖的颜色。边框环和内沿各自保持独立的几何。
                if widths.is_none() && *radii == [[0.; 2]; 4] {
                    if let Some((offset, stroke, ink)) = next_cover(&commands[index + 1..], rect) {
                        let Some([t, r, b, l]) = stroke else {
                            continue;
                        };
                        // 直角等宽描边的外沿和内沿都与其下的背景进行 source-over。
                        // 先画边框再填内侧会在非整数 DPR 下把画布颜色混入内沿。
                        if color[3] == 255 && [t, r, b, l] != [t; 4] {
                            consumed = Some(index + 1 + offset);
                            let inside = Bounds {
                                x: rect.x + l,
                                y: rect.y + t,
                                width: rect.width - l - r,
                                height: rect.height - t - b,
                            };
                            draw_box(canvas, dpr, *rect, *radii, stroke, ink);
                            draw_box(canvas, dpr, inside, *radii, None, *color);
                            continue;
                        }
                    }
                }
                if draw_centered_stroke(canvas, dpr, &commands[index..])? {
                    consumed = Some(index + 1);
                } else if *radii != [[0.; 2]; 4] {
                    if let Some(sides) = widths {
                        if sides.contains(&0.)
                            && color[3] == 255
                            && rect.width > sides[1] + sides[3]
                            && rect.height > sides[0] + sides[2]
                        {
                            skia_border::partial(canvas, dpr, *rect, *radii, *sides, *color)?;
                            continue;
                        }
                    }
                    // 纯色圆角填充（含实心圆）和描边使用同一分块局部原点，再作曲线细分。
                    // 曲线抗锯齿的采样核横跨边缘，覆盖率可落到几何外沿的相邻像素。
                    // 与整幅画布直接绘制一致，分块暂存区也要读回这圈采样余量。
                    let limits = Rect::new(
                        (rect.x * dpr) as f32 - 1.,
                        (rect.y * dpr) as f32 - 1.,
                        ((rect.x + rect.width) * dpr) as f32 + 1.,
                        ((rect.y + rect.height) * dpr) as f32 + 1.,
                    );
                    skia_controls::paint(canvas, limits, |target| {
                        let save = target.save();
                        target.scale((dpr as f32, dpr as f32));
                        if widths.is_none() {
                            skia_border::fill(target, *rect, *radii, *color);
                        } else {
                            draw_box(target, 1., *rect, *radii, *widths, *color);
                        }
                        target.restore_to_count(save);
                    })?;
                } else {
                    draw_box(canvas, dpr, *rect, *radii, *widths, *color)
                }
            }
            Command::Image { resource, rect } => draw_image(
                canvas,
                dpr,
                *rect,
                frame.images.get(*resource).ok_or("图片索引越界")?,
                &mut patterns,
            )?,
            Command::ImageRect {
                resource,
                rect,
                source,
                interpolation,
            } => skia_image::draw_rect(
                canvas,
                dpr,
                frame.images.get(*resource).ok_or("图片索引越界")?,
                *rect,
                *source,
                *interpolation,
            )?,
            Command::ImagePattern {
                resource,
                area,
                tile,
                gap,
                source,
                interpolation,
            } => skia_image::draw_pattern(
                canvas,
                dpr,
                frame.images.get(*resource).ok_or("图片索引越界")?,
                *area,
                *tile,
                *gap,
                *source,
                *interpolation,
            )?,
            Command::GlyphRun {
                font,
                font_size,
                font_weight,
                color,
                glyphs,
                linear,
                source: rp_source,
            } => {
                // 带 source 的字形在本分支内走光栅流水线（离开作用域时恢复画布状态）。
                let _raster_pipeline = RasterPipelineSource::enter(canvas, command);
                let key = frame.fonts.get(*font).ok_or("字体索引越界")?;
                let source = fonts.get(&frame.fonts[*font].family).ok_or("字体缺失")?;
                // 字形蒙版管线没画的字形（整段不支持，或过大改画路径的轮廓字形）交给 Skia。
                let mut rest: &[PositionedGlyph] = glyphs;
                let paths;
                // glyph_mask 以设备像素整数平移贴蒙版，不经画布矩阵；变换分组里交给 Skia 绘制字形。
                // 字形蒙版管线不做合成粗体（setEmbolden），加粗的字形交给 Skia。
                // 字形蒙版管线按 8 位颜色贴图，带光栅流水线源色的字形交给 Skia。
                if fontations.get(*font).copied().unwrap_or(false)
                    && rp_source.is_none()
                    && color[3] != 0
                    && !key.synthetic_bold
                    && canvas.local_to_device_as_3x3().is_identity()
                {
                    let run = crate::glyph_mask::Run {
                        font: source,
                        font_index: *font,
                        font_weight: *font_weight,
                        font_size: *font_size,
                        dpr,
                        linear: *linear,
                        glyphs,
                        color: *color,
                        opaque_target: opaque && !layered.contains(&true),
                    };
                    let mut sink = skia_glyphs::SkiaSink { canvas };
                    match crate::glyph_mask::draw_into(&mut sink, &mut text, &run)? {
                        crate::glyph_mask::Outcome::Drawn => continue,
                        crate::glyph_mask::Outcome::Unsupported => {}
                        crate::glyph_mask::Outcome::Paths(outlines) => {
                            paths = outlines;
                            rest = &paths;
                        }
                    }
                }
                let face = instance_face(&mut instances, &faces, key, *font, *font_weight)?;
                let embolden = key.synthetic_bold;
                draw_glyphs(
                    canvas,
                    dpr,
                    face,
                    *font_size,
                    *linear,
                    rest,
                    *color,
                    source,
                    *font_weight,
                    embolden,
                )?;
            }
            Command::GlyphStroke {
                font,
                font_size,
                font_weight,
                color,
                width,
                glyphs,
                linear,
                ..
            } => {
                let _raster_pipeline = RasterPipelineSource::enter(canvas, command);
                // 与 glyph_run 共用实例缓存：同一 (字体, 字重) 必须得到同一实例。
                let key = frame.fonts.get(*font).ok_or("字体索引越界")?;
                let face = instance_face(&mut instances, &faces, key, *font, *font_weight)?;
                draw_glyph_stroke(
                    canvas, dpr, face, *font_size, *linear, glyphs, *color, *width,
                )?;
            }
        }
    }
    if let Some((_, count, ..)) = clip_layer {
        match layers.last_mut() {
            Some(layer) => layer.canvas(),
            None => surface.canvas(),
        }
        .restore_to_count(count);
    }
    if !saves.is_empty() {
        return Err("图层栈不平衡".into());
    }
    let mut output = Pixmap::new(w, h).ok_or("无法分配绘制帧")?;
    let rgba = ImageInfo::new(dims, ColorType::RGBA8888, AlphaType::Premul, None);
    if !surface
        .canvas()
        .read_pixels(&rgba, output.data_mut(), rgba.min_row_bytes(), (0, 0))
    {
        return Err("无法读回 Skia 像素".into());
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fl_engine::frame::SCHEMA;
    use fl_engine::{dom::DomTree, pipeline, style::MatrixInjection, RenderOptions};
    use std::path::Path;

    fn sample(commands: Vec<Command>) -> Frame {
        Frame {
            schema: SCHEMA.into(),
            viewport: [20., 20.],
            dpr: 1.5,
            fonts: vec![],
            images: vec![],
            commands,
        }
    }

    fn fill(rect: Bounds, color: [u8; 4], widths: Option<[f64; 4]>) -> Command {
        Command::Box {
            rect,
            radii: [[0.; 2]; 4],
            widths,
            color,
            bleed: None,
            transformed: false,
            source: None,
        }
    }

    #[test]
    fn clip_layer_count_past_the_end_is_rejected_at_frame_entry() {
        let rect = Bounds {
            x: 1.,
            y: 1.,
            width: 8.,
            height: 8.,
        };
        for n in [2, usize::MAX] {
            let mut bg = fill(rect, [255, 0, 0, 255], None);
            if let Command::Box { bleed, .. } = &mut bg {
                *bleed = Some(BoxBleed::ClipLayer { commands: n });
            }
            let border = fill(rect, [0, 0, 255, 128], Some([2.; 4]));
            assert!(draw(&sample(vec![bg, border]), &FontRegistry::new()).is_err());
        }
    }

    #[test]
    fn rounded_fill_crossing_tile_preserves_sampling_fringe() {
        // 该区域下沿跨过首块。用整张首块独立光栅化，核对分块复制时边界外的抗锯齿像素。
        let rect = Bounds {
            x: 36.,
            y: 117.,
            width: 19.,
            height: 19.,
        };
        let radii = [[3.57; 2]; 4];
        let color = [201, 59, 43, 255];
        let mut frame = sample(vec![Command::Box {
            rect,
            radii,
            widths: None,
            color,
            bleed: None,
            transformed: false,
            source: None,
        }]);
        frame.viewport = [100., 150.];
        frame.dpr = 2.;
        let image = draw(&frame, &FontRegistry::new()).unwrap();
        let info = ImageInfo::new_n32((256, 256), AlphaType::Opaque, None);
        let mut target = surfaces::raster(&info, None, None).unwrap();
        let canvas = target.canvas();
        canvas.clear(Color::WHITE);
        canvas.scale((2., 2.));
        skia_border::fill(canvas, rect, radii, color);
        let rgba = ImageInfo::new((200, 300), ColorType::RGBA8888, AlphaType::Premul, None);
        let mut expected = vec![0; rgba.compute_min_byte_size()];
        assert!(canvas.read_pixels(&rgba, &mut expected, rgba.min_row_bytes(), (0, 0)));
        let stride = rgba.min_row_bytes();
        for y in 0..255 {
            let row = y * stride..(y + 1) * stride;
            assert!(
                image.data()[row.clone()] == expected[row],
                "第 {y} 行与整块绘制不一致"
            );
        }
        // 采样核确实越过了矩形左边，不能让全空白的样本误过。
        assert!((234..255).any(|y| image.pixel(71, y).unwrap().red() < 255));
    }

    #[test]
    fn open_opaque_border_paints_each_side_up_to_the_corner() {
        let color = [29, 51, 93, 255];
        let rect = Bounds {
            x: 2.,
            y: 2.,
            width: 9.,
            height: 10.,
        };
        let ring = sample(vec![fill(rect, color, Some([1., 1., 0., 0.]))]);
        let sides = sample(vec![
            fill(Bounds { height: 1., ..rect }, color, None),
            fill(
                Bounds {
                    x: 10.,
                    width: 1.,
                    ..rect
                },
                color,
                None,
            ),
        ]);
        let fonts = FontRegistry::new();
        assert_eq!(
            draw(&ring, &fonts).unwrap().data(),
            draw(&sides, &fonts).unwrap().data()
        );
    }

    #[test]
    fn rounded_open_border_leaves_missing_edge_clear() {
        let mut frame = sample(vec![Command::Box {
            rect: Bounds {
                x: 2.,
                y: 2.,
                width: 16.,
                height: 16.,
            },
            radii: [[0., 0.], [4., 4.], [4., 4.], [0., 0.]],
            widths: Some([2., 2., 2., 0.]),
            color: [0, 0, 0, 255],
            bleed: None,
            transformed: false,
            source: None,
        }]);
        for dpr in [1., 1.5, 2., 3.] {
            frame.dpr = dpr;
            let img = draw(&frame, &FontRegistry::new()).unwrap();
            let red = |x: f64, y: f64| img.pixel((x * dpr) as u32, (y * dpr) as u32).unwrap().red();
            assert_eq!(red(2., 10.), 255);
            assert_eq!(red(10., 10.), 255);
            assert_eq!(red(10., 3.), 0);
            assert_eq!(red(17., 10.), 0);
            assert_eq!(red(10., 17.), 0);
        }
    }

    #[test]
    fn fractional_stroke_and_fill_composite_over_the_backdrop_once() {
        let viewport = Bounds {
            x: 0.,
            y: 0.,
            width: 20.,
            height: 20.,
        };
        let part = Bounds {
            x: 3.,
            y: 2.,
            width: 10.,
            height: 14.,
        };
        let frame = sample(vec![
            fill(viewport, [18, 18, 18, 255], None),
            Command::Push {
                opacity: 1.,
                clip: None,
                fold: false,
                transformed: false,
            },
            fill(part, [107, 107, 107, 255], None),
            fill(part, [255; 4], Some([2.; 4])),
            Command::Pop,
        ]);
        let image = draw(&frame, &FontRegistry::new()).unwrap();
        // 两侧外沿分别落在 4.5 和 19.5 个设备像素，中间依次为边框、填充、边框。
        let row = [3, 4, 5, 11, 18, 19, 20].map(|x| image.pixel(x, 12).unwrap().red());
        assert_eq!(row, [18, 158, 255, 107, 255, 158, 18]);
    }

    #[test]
    fn phase_is_quantized_before_device_coordinate_narrowing() {
        // 保留远离画布原点处的 16.16 尾数；等距临界点向正方向取整。
        for n in [-4096., -123., 0., 256., 3840.] {
            let boundary = n + 0.125;
            assert_eq!(device_phase(boundary - 1. / 65536.), n as f32);
            assert_eq!(device_phase(boundary), n as f32 + 0.25);
            assert_eq!(device_phase(boundary + 1. / 65536.), n as f32 + 0.25);
        }
    }

    #[test]
    fn path_threshold_follows_skia_strike_spec() {
        assert!(!skia_draws_glyphs_as_paths(256.));
        assert!(skia_draws_glyphs_as_paths(256.0001));
        assert!(skia_draws_glyphs_as_paths(300.));
    }

    /// 遮罩缓存分支把笔尖量化到 1/4 设备像素，0.1 设备像素的平移不改变输出；
    /// 设备字号超过 256px 的轮廓分支按精确位置填充，同样的平移必须改变竖边的覆盖率。
    #[test]
    fn glyphs_above_atlas_size_keep_unquantized_pen() {
        for (css_size, as_paths) in [(120., false), (140., true)] {
            let (fonts, frame) = document(&format!(
                "<!doctype html><style>@font-face{{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}}body{{font-family:Probe;font-size:{css_size}px}}</style>X"
            ));
            let base = draw(&frame, &fonts).unwrap();
            let mut shifted = frame.clone();
            let mut found = false;
            for cmd in &mut shifted.commands {
                if let Command::GlyphRun { glyphs, .. } = cmd {
                    for g in glyphs.iter_mut() {
                        // 2× DPR 下 0.05 CSS px = 0.1 设备像素，仍落在同一个四分之一像素相位内。
                        g.x += 0.05;
                    }
                    found = true;
                }
            }
            assert!(found);
            let moved = draw(&shifted, &fonts).unwrap();
            assert_eq!(base.data() != moved.data(), as_paths, "{css_size}px");
        }
    }

    #[test]
    fn horizontal_cache_quantization_precedes_device_scaling() {
        let (fonts, mut frame) = document("<!doctype html><style>@font-face{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}body{font-family:Probe;font-size:20.125px}</style>WW");
        let expected = draw(&frame, &fonts).unwrap();
        let mut found = false;
        for cmd in &mut frame.commands {
            if let Command::GlyphRun { font_size, .. } = cmd {
                assert!((*font_size - 20.125).abs() < 0.0001);
                *font_size = 20.12;
                found = true;
            }
        }
        assert!(found);
        assert_eq!(expected.data(), draw(&frame, &fonts).unwrap().data());
    }

    #[test]
    fn fractional_edges_have_one_coverage() {
        let rect = Bounds {
            x: 2.,
            y: 1.,
            width: 8.,
            height: 10.,
        };
        let inside = Bounds {
            y: 3.,
            height: 8.,
            ..rect
        };
        let front = fill(inside, [0, 128, 0, 255], None);
        let single = sample(vec![front.clone()]);
        let overlap = sample(vec![fill(inside, [255, 0, 0, 255], None), front]);
        let bordered = sample(vec![
            fill(rect, [0, 128, 0, 255], None),
            fill(rect, [255; 4], Some([2., 0., 0., 0.])),
        ]);
        let registry = FontRegistry::new();
        let expected = draw(&single, &registry).unwrap();
        assert_eq!(expected.data(), draw(&overlap, &registry).unwrap().data());
        assert_eq!(expected.data(), draw(&bordered, &registry).unwrap().data());
    }

    #[test]
    fn shadow_resources_follow_the_selected_painter_and_leave_portable_frames_unchanged() {
        let html="<!doctype html><style>body{margin:24px;background:#121212}div{width:104px;height:90px;box-shadow:0 1px 3px rgba(0,0,0,.25);border-radius:10px}</style><div></div>";
        let opts = RenderOptions {
            case_id: "shadow.html".into(),
            viewport_width: 160.,
            viewport_height: 140.,
            device_pixel_ratio: 3.,
            font_size_px: 16.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let run = |name: &str| {
            let (build, paint) = crate::select_painter(name).unwrap();
            let (_, fonts, frame) = build(
                DomTree::parse_document(html),
                Path::new("."),
                &opts,
                &pipeline::Axes::default(),
                None,
            )
            .unwrap();
            let output = paint(&frame, &fonts).unwrap();
            (frame, output)
        };
        let before = run("tiny-skia");
        let (native, image) = run("windows-skia");
        let after = run("tiny-skia");
        assert_eq!(before.0, after.0);
        assert_eq!(before.1.data(), after.1.data());
        assert!(native
            .images
            .iter()
            .any(|v| v.starts_with("data:image/png;base64,")));
        // 对照 Chrome 158：从阴影外沿跨到左边框，最淡的覆盖也应降低背景亮度。
        let red: Vec<_> = (60..72)
            .map(|x| image.pixel(x, 180).unwrap().red())
            .collect();
        assert_eq!(red, [18, 18, 18, 17, 17, 17, 17, 17, 17, 16, 16, 15]);
    }

    #[test]
    fn straight_multicolor_border_miters_like_blink() {
        let render = |css: &str| {
            let html = format!(
                "<!doctype html><style>body{{margin:0;background:#fff}}div{{width:40px;height:30px;margin:5px;{css}}}</style><div></div>"
            );
            let opts = RenderOptions {
                case_id: "border.html".into(),
                viewport_width: 80.,
                viewport_height: 60.,
                device_pixel_ratio: 1.,
                font_size_px: 16.,
                line_height: "normal".into(),
                matrix_injection: MatrixInjection::Layer,
                hyphen_data_dir: None,
                resource_root: Some(std::path::PathBuf::from(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../.."
                ))),
            };
            let (build, paint) = crate::select_painter("windows-skia").unwrap();
            let (_, fonts, frame) = build(
                DomTree::parse_document(&html),
                Path::new("."),
                &opts,
                &pipeline::Axes::default(),
                None,
            )
            .unwrap();
            paint(&frame, &fonts).unwrap()
        };
        let rgb = |img: &Pixmap, x: u32, y: u32| {
            let p = img.pixel(x, y).unwrap();
            [p.red(), p.green(), p.blue()]
        };
        // 对照 Chrome（headless shell 160）：不等宽异色边的斜接像素只混合一次，覆盖率同 Skia 栅格化边多边形。
        let mixed = render(
            "border-style:solid;border-width:2px 5px 7px 3px;border-color:#c00 #0a0 #00c #000",
        );
        assert_eq!(rgb(&mixed, 5, 5), [67, 0, 0]);
        assert_eq!(rgb(&mixed, 7, 6), [137, 0, 0]);
        assert_eq!(rgb(&mixed, 48, 6), [165, 32, 0]);
        assert_eq!(rgb(&mixed, 52, 5), [41, 136, 0]);
        assert_eq!(rgb(&mixed, 48, 37), [0, 112, 70]);
        // 同色角不斜接：右上角整片保持边框色，不因两次混合偏一个色阶。
        let two_tone =
            render("border-style:solid;border-width:6px;border-color:#336 #336 #eee #eee");
        for (x, y) in [(56, 5), (53, 8), (51, 10)] {
            assert_eq!(rgb(&two_tone, x, y), [51, 51, 102]);
        }
    }

    #[test]
    fn native_png_composites_low_coverage_without_swapping_channels() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let rect = Bounds {
            x: 0.,
            y: 0.,
            width: 20.,
            height: 20.,
        };
        let mut bitmap = Pixmap::new(30, 30).unwrap();
        let samples = [
            [0, 0, 0, 0],
            [0, 0, 0, 1],
            [0, 0, 1, 8],
            [3, 1, 0, 14],
            [15, 0, 0, 31],
            [0, 79, 0, 113],
            [207, 7, 122, 255],
        ];
        for (dst, src) in bitmap
            .data_mut()
            .chunks_exact_mut(4)
            .zip(samples.iter().cycle())
        {
            dst.copy_from_slice(src);
        }
        let url = format!(
            "data:image/png;base64,{}",
            STANDARD.encode(bitmap.encode_png().unwrap())
        );
        let src = Image::from_data_url(&url).unwrap();
        // 两种解码路径送进 Skia 的通道数据相同，差异发生在 source-over。
        assert_eq!(
            src.native_png(30, 30).unwrap().data(),
            src.rasterize(30, 30).unwrap().data()
        );
        for background in [[18, 18, 18, 255], [244, 236, 216, 255], [255; 4]] {
            let mut f = sample(vec![
                fill(rect, background, None),
                Command::Image { resource: 0, rect },
            ]);
            f.images.push(url.clone());
            let output = draw(&f, &FontRegistry::new()).unwrap();
            for (pixel, premul) in output.data().chunks_exact(4).zip(samples) {
                for c in 0..3 {
                    let under = (u16::from(background[c]) * (256 - u16::from(premul[3]))) >> 8;
                    assert_eq!(
                        pixel[c],
                        premul[c] + under as u8,
                        "底色 {background:?}，预乘像素 {premul:?}，通道 {c}"
                    );
                }
                assert_eq!(pixel[3], 255);
            }
        }
    }

    #[test]
    fn layer_clip_and_image_apply_to_the_group() {
        let rect = Bounds {
            x: 0.,
            y: 0.,
            width: 20.,
            height: 20.,
        };
        let clip = Clip {
            rect: Bounds {
                x: 3.,
                y: 3.,
                width: 14.,
                height: 14.,
            },
            radii: [[6.; 2]; 4],
            transform: None,
        };
        let mut frame = sample(vec![
            Command::Push {
                opacity: 0.5,
                clip: Some(clip),
                fold: false,
                transformed: false,
            },
            fill(rect, [0, 0, 255, 255], None),
            Command::Image { resource: 0, rect },
            Command::Pop,
        ]);
        let registry = FontRegistry::new();
        assert!(draw(&frame, &registry).is_err());
        frame.images.push("data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 20 20'%3E%3Crect width='20' height='20' fill='red'/%3E%3C/svg%3E".into());
        let output = draw(&frame, &registry).unwrap();
        let pixel = |x, y| output.pixel(x, y).unwrap();
        assert_eq!(pixel(5, 5).green(), 255);
        assert_eq!(pixel(15, 15).red(), 255);
        assert!((126..=128).contains(&pixel(15, 15).blue()));
        assert_eq!(pixel(15, 15).green(), pixel(15, 15).blue());
        frame.commands.pop();
        assert!(draw(&frame, &registry).is_err());
        assert!(draw(&sample(vec![Command::Pop]), &registry).is_err());
    }

    fn document(html: &str) -> (FontRegistry, Frame) {
        let options = RenderOptions {
            case_id: "probe.html".into(),
            viewport_width: 160.,
            viewport_height: 100.,
            device_pixel_ratio: 2.,
            font_size_px: 20.,
            line_height: "normal".into(),
            matrix_injection: MatrixInjection::Layer,
            hyphen_data_dir: None,
            resource_root: Some(std::path::PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../.."
            ))),
        };
        let (_, fonts, frame) = pipeline::render_frame(
            DomTree::parse(html),
            Path::new(env!("CARGO_MANIFEST_DIR")),
            &options,
            &pipeline::Axes::default(),
        )
        .unwrap();
        (fonts, frame)
    }

    #[test]
    fn glyph_origins_and_transforms_are_independent() {
        let (fonts,mut frame)=document("<!doctype html><style>@font-face{font-family:Probe;src:url(tests/corpus/assets/ahem.woff)}body{font-family:Probe}</style>X");
        let upright = draw(&frame, &fonts).unwrap();
        let mut rotated = frame.clone();
        for cmd in &mut rotated.commands {
            if let Command::GlyphRun { linear, .. } = cmd {
                *linear = [0., 1., -1., 0.];
            }
        }
        let sideways = draw(&rotated, &fonts).unwrap();
        assert_ne!(upright.data(), sideways.data());
        let ink_count = |img: &Pixmap| img.pixels().iter().filter(|p| p.red() < 32).count();
        assert!(ink_count(&upright) > 0);
        assert_eq!(ink_count(&upright), ink_count(&sideways));
        frame.fonts[0].sha256.clear();
        assert!(draw(&frame, &fonts).is_err());
    }

    #[test]
    #[ignore = "需要锁定的 Noto Sans JP 字体"]
    fn upright_ink_uses_css_size_bounds_before_device_scaling() {
        // 两种轮廓在 16px 下分别覆盖和未覆盖轮廓上界所在的最后一行像素。
        // 直接使用默认 glyf 边界或把变体轮廓一律向外取整，都会错开其中之一。
        for (text, first_ink_row) in [("田", 5), ("。", 2)] {
            let (fonts, frame) = document(&format!(
                r#"<!doctype html><html lang="ja"><style>
                @font-face{{font-family:Probe;src:url(../../conformance/fonts/files/NotoSansJP.ttf);font-weight:100 900}}
                body{{writing-mode:vertical-rl;margin:0;font-family:Probe;font-size:16px;line-height:2}}
                </style><body>{text}</body>"#
            ));
            let image = draw(&frame, &fonts).unwrap();
            let row = image
                .pixels()
                .chunks_exact(image.width() as usize)
                .position(|pixels| pixels.iter().any(|pixel| pixel.red() < 255));
            assert_eq!(row, Some(first_ink_row), "{text}");
        }
    }

    #[test]
    #[ignore = "需要锁定的 Noto Serif 可变字体"]
    fn variable_weight_changes_ink_with_same_glyphs() {
        let (fonts,mut frame)=document("<!doctype html><style>@font-face{font-family:Probe;src:url(../../conformance/fonts/files/NotoSerif.ttf)}body{font-family:Probe}</style>Wmm");
        let normal = draw(&frame, &fonts).unwrap();
        for cmd in &mut frame.commands {
            if let Command::GlyphRun { font_weight, .. } = cmd {
                *font_weight = 800;
            }
        }
        let bold = draw(&frame, &fonts).unwrap();
        let ink_sum = |img: &Pixmap| {
            img.pixels()
                .iter()
                .map(|p| 255 - u64::from(p.green()))
                .sum::<u64>()
        };
        assert!(ink_sum(&bold) > ink_sum(&normal));
    }
}
